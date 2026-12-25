//! Pone en marcha y detiene el servidor, y reparte las conexiones entre FTP y SFTP.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicU16, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
};

use serde::Serialize;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinHandle,
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::{
    error::{AppError, Result},
    ftp,
    hub::{Hub, Level, Session},
    identity,
    settings::Settings,
    sftp,
    users::{User, Users},
    vfs::Vfs,
};

/// Lo que se espera a que alguien se identifique.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);
/// Lo que se espera a que una transferencia avance.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Lo que comparten todas las conexiones mientras el servidor está en marcha.
pub struct Shared {
    pub hub: Arc<Hub>,
    pub users: Arc<Users>,
    pub settings: Arc<Settings>,
    pub tls: TlsAcceptor,
    pub stop: CancellationToken,
    /// Comprobar una contraseña gasta memoria: pocas a la vez, para que no sirva para saturar el equipo.
    checks: Semaphore,
    next_passive: AtomicU16,
}

/// Por qué no se ha dejado entrar a alguien.
pub enum Refusal {
    Wrong,
    /// La cuenta vale, pero su carpeta no se puede usar.
    Folder,
}

impl Shared {
    pub async fn check_password(&self, session: &Session, name: &str, password: &str) -> std::result::Result<(Arc<User>, Vfs), Refusal> {
        let user = {
            let _turn = self.checks.acquire().await;
            let (users, name, password) = (self.users.clone(), name.to_owned(), password.to_owned());
            // Mientras esperaba su turno pueden haber bloqueado la dirección.
            if self.hub.is_banned(session.ip) {
                return Err(Refusal::Wrong);
            }
            tokio::task::spawn_blocking(move || users.check_password(&name, &password)).await.ok().flatten()
        };
        match user {
            Some(user) => self.admit(session, user).await,
            None => {
                self.hub.failed(session, name, &self.settings);
                Err(Refusal::Wrong)
            }
        }
    }

    /// Deja entrar a quien ya ha demostrado quién es.
    pub async fn admit(&self, session: &Session, user: Arc<User>) -> std::result::Result<(Arc<User>, Vfs), Refusal> {
        self.hub.succeeded(session.ip);
        let (folder, rights) = (user.folder.clone(), user.rights);
        let vfs = match tokio::task::spawn_blocking(move || Vfs::new(&folder, rights)).await {
            Ok(Ok(vfs)) => vfs,
            _ => {
                session.log(Level::Bad, format!("no se puede abrir la carpeta de {}: {}", user.name, user.folder.display()));
                return Err(Refusal::Folder);
            }
        };
        session.enter(user.clone());
        // Si han cambiado la cuenta mientras tanto, nadie más cortaría esta conexión.
        if !self.users.find(&user.name).is_some_and(|now| Arc::ptr_eq(&now, &user)) {
            session.kick.cancel();
        }
        Ok((user, vfs))
    }

    /// Abre un puerto de datos en el intervalo de los ajustes, siguiendo por donde se quedó.
    pub async fn passive(&self, ip: IpAddr) -> io::Result<TcpListener> {
        let (from, to) = (self.settings.passive_from, self.settings.passive_to);
        let count = u32::from(to - from) + 1;
        for _ in 0..count {
            let turn = u32::from(self.next_passive.fetch_add(1, Relaxed)) % count;
            match listen(SocketAddr::new(ip, from + turn as u16), 4) {
                Ok(listener) => return Ok(listener),
                Err(e) if e.kind() == io::ErrorKind::AddrNotAvailable => return Err(e),
                Err(_) => {}
            }
        }
        Err(io::Error::other("no queda ningún puerto de datos libre"))
    }
}

fn listen(address: SocketAddr, backlog: i32) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(address), Type::STREAM, Some(Protocol::TCP))?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    // En Windows permitiría que dos programas compartieran el puerto; en los demás solo evita esperas.
    #[cfg(not(windows))]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(backlog)?;
    TcpListener::from_std(socket.into())
}

/// Escucha en todas las direcciones del equipo. IPv6 es un extra: puede estar desactivado.
fn listen_all(port: u16, what: &str) -> Result<Vec<TcpListener>> {
    let v4 = listen((Ipv4Addr::UNSPECIFIED, port).into(), 128).map_err(|e| {
        AppError::other(match e.kind() {
            io::ErrorKind::AddrInUse => {
                format!("El puerto {port} ({what}) ya lo usa otro programa. Ciérralo o elige otro puerto en Ajustes.")
            }
            io::ErrorKind::PermissionDenied => {
                format!("Windows no deja usar el puerto {port} ({what}). Puede que lo use otro programa: elige otro en Ajustes.")
            }
            _ => format!("No se ha podido abrir el puerto {port} ({what}): {e}"),
        })
    })?;
    Ok([Some(v4), listen((Ipv6Addr::UNSPECIFIED, port).into(), 128).ok()].into_iter().flatten().collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ftp,
    Implicit,
    Sftp,
}

struct Running {
    settings: Arc<Settings>,
    stop: CancellationToken,
    accepting: Vec<JoinHandle<()>>,
    since: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub running: bool,
    pub since: Option<i64>,
    /// Los ajustes han cambiado desde que se puso en marcha.
    pub outdated: bool,
    /// Los ajustes con los que funciona, o con los que funcionará.
    pub settings: Settings,
    pub addresses: Vec<IpAddr>,
    pub certificate: Option<String>,
    pub host_key: Option<String>,
}

pub struct Server {
    data: PathBuf,
    pub hub: Arc<Hub>,
    pub users: Arc<Users>,
    running: tokio::sync::Mutex<Option<Running>>,
    /// Huellas del certificado y de la clave de SFTP.
    prints: Mutex<(Option<String>, Option<String>)>,
}

impl Server {
    pub fn new(data: PathBuf) -> Self {
        Self {
            hub: Hub::new(data.join("registro.log")),
            users: Arc::new(Users::open(data.join("usuarios.json"))),
            data,
            running: Default::default(),
            prints: Mutex::default(),
        }
    }

    pub async fn status(&self, saved: &Settings) -> Status {
        let running = self.running.lock().await;
        let (certificate, host_key) = self.prints.lock().unwrap().clone();
        let current = running.as_ref().map(|r| &r.settings);
        Status {
            running: running.is_some(),
            since: running.as_ref().map(|r| r.since),
            // Cómo se arranca no afecta a lo que ya está en marcha.
            outdated: current.is_some_and(|c| Settings { start_on_open: saved.start_on_open, ..(**c).clone() } != *saved),
            settings: current.map_or_else(|| saved.clone(), |c| (**c).clone()),
            addresses: addresses(),
            certificate,
            host_key,
        }
    }

    pub async fn is_running(&self) -> bool {
        self.running.lock().await.is_some()
    }

    /// Prepara el certificado y las claves, para enseñar sus huellas también con el servidor detenido.
    fn identify(&self, settings: &Settings) -> Result<(Arc<rustls::ServerConfig>, russh::keys::PrivateKey)> {
        let tls = identity::tls(&self.data, settings);
        let key = identity::host_key(&self.data);
        *self.prints.lock().unwrap() =
            (tls.as_ref().ok().map(|t| t.1.clone()), key.as_ref().ok().map(|k| k.1.clone()));
        Ok((tls?.0, key?.0))
    }

    pub fn refresh_identity(&self, settings: &Settings) -> Result<()> {
        self.identify(settings).map(|_| ())
    }

    pub async fn start(&self, settings: Arc<Settings>) -> Result<()> {
        let mut running = self.running.lock().await;
        if running.is_some() {
            return Ok(());
        }
        settings.check()?;
        let (tls, host_key) = self.identify(&settings)?;
        let mut listeners = Vec::new();
        for (on, port, kind, what) in [
            (settings.ftp, settings.ftp_port, Kind::Ftp, "FTP"),
            (settings.implicit, settings.implicit_port, Kind::Implicit, "FTPS implícito"),
            (settings.sftp, settings.sftp_port, Kind::Sftp, "SFTP"),
        ] {
            if on {
                listeners.extend(listen_all(port, what)?.into_iter().map(|l| (l, kind)));
            }
        }
        let stop = CancellationToken::new();
        let shared = Arc::new(Shared {
            hub: self.hub.clone(),
            users: self.users.clone(),
            settings: settings.clone(),
            tls: TlsAcceptor::from(tls),
            stop: stop.clone(),
            checks: Semaphore::new(4),
            next_passive: AtomicU16::new(0),
        });
        let ssh = Arc::new(sftp::config(host_key));
        let accepting =
            listeners.into_iter().map(|(l, kind)| tokio::spawn(accept(l, kind, shared.clone(), ssh.clone()))).collect();
        *running = Some(Running { settings, stop, accepting, since: crate::hub::now() });
        self.hub.log(Level::Good, "Servidor en marcha");
        Ok(())
    }

    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        let Some(before) = running.take() else { return };
        before.stop.cancel();
        // Hasta que no se sueltan los puertos no se puede volver a poner en marcha.
        for task in before.accepting {
            let _ = task.await;
        }
        for _ in 0..40 {
            if self.hub.session_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.hub.log(Level::Info, "Servidor detenido");
    }
}

async fn accept(listener: TcpListener, kind: Kind, shared: Arc<Shared>, ssh: Arc<russh::server::Config>) {
    loop {
        let accepted = tokio::select! {
            _ = shared.stop.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        match accepted {
            Ok((stream, peer)) => {
                tokio::spawn(serve(stream, peer.ip().to_canonical(), kind, shared.clone(), ssh.clone()));
            }
            // Falla una conexión o faltan recursos por un momento: no es motivo para dejar de atender.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

async fn serve(stream: TcpStream, ip: IpAddr, kind: Kind, shared: Arc<Shared>, ssh: Arc<russh::server::Config>) {
    if shared.hub.is_banned(ip) {
        return;
    }
    let protocol = match kind {
        Kind::Ftp => "FTP",
        Kind::Implicit => "FTPS",
        Kind::Sftp => "SFTP",
    };
    let Some(guard) = shared.hub.open(ip, protocol, shared.settings.max_connections, &shared.stop) else { return };
    let _ = stream.set_nodelay(true);
    let session = guard.0.clone();
    let work = async {
        match kind {
            Kind::Sftp => sftp::serve(stream, session.clone(), shared.clone(), ssh).await,
            _ => ftp::serve(stream, session.clone(), shared.clone(), kind == Kind::Implicit).await,
        }
    };
    tokio::select! {
        _ = guard.0.kick.cancelled() => {}
        _ = work => {}
    }
}

/// Direcciones de este equipo en la red, primero las más útiles.
fn addresses() -> Vec<IpAddr> {
    let mut all: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .map(|i| i.ip())
        .filter(|ip| match ip {
            IpAddr::V4(ip) => !ip.is_loopback() && !ip.is_link_local(),
            // Las fe80:: no sirven sin decir por qué tarjeta de red.
            IpAddr::V6(ip) => !ip.is_loopback() && !ip.is_unicast_link_local(),
        })
        .collect();
    all.sort_by_key(|ip| (ip.is_ipv6(), !is_local(*ip)));
    all
}

/// Direcciones de una red privada, a las que no hace falta anunciar la pública.
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}
