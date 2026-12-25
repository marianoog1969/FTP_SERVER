//! FTP y FTPS: RFC 959, 2228 y 4217 (cifrado), 2428 (IPv6), 2640 (UTF-8), 3659 (MLSD) y MFMT.

use std::{
    collections::VecDeque,
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    time::timeout,
};

use crate::{
    hub::{Direction, Level, Session, TransferGuard},
    server::{is_local, Refusal, Shared, LOGIN_TIMEOUT, STALL_TIMEOUT},
    users::User,
    vfs::{absolute, mode, modified, FsError, Item, Vfs, Write},
};

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}
type BoxStream = Box<dyn Stream>;

const MAX_LINE: usize = 8 << 10;
/// Lo que se espera a que el cliente abra la conexión de datos.
const DATA_TIMEOUT: Duration = Duration::from_secs(30);
const BUFFER: usize = 128 << 10;

/// Conexión de órdenes. `next` se puede cancelar sin perder nada de lo recibido.
struct Control {
    /// Solo falta mientras se cifra la conexión.
    stream: Option<BoxStream>,
    buffer: Vec<u8>,
    /// Órdenes que han llegado durante una transferencia.
    waiting: VecDeque<String>,
}

impl Control {
    fn stream(&mut self) -> io::Result<&mut BoxStream> {
        self.stream.as_mut().ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    async fn read_line(&mut self) -> io::Result<String> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                return Ok(decode(&line));
            }
            if self.buffer.len() > MAX_LINE {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut chunk = [0u8; 1024];
            let read = self.stream()?.read(&mut chunk).await?;
            if read == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    async fn next(&mut self) -> io::Result<String> {
        match self.waiting.pop_front() {
            Some(line) => Ok(line),
            None => self.read_line().await,
        }
    }

    async fn reply(&mut self, code: u16, text: impl AsRef<str>) -> io::Result<()> {
        // Un nombre de archivo no puede partir la respuesta en dos.
        let text = text.as_ref().replace(['\r', '\n'], "_");
        self.send(format!("{code} {text}\r\n")).await
    }

    async fn send(&mut self, text: String) -> io::Result<()> {
        let stream = self.stream()?;
        let write = async {
            stream.write_all(text.as_bytes()).await?;
            stream.flush().await
        };
        timeout(STALL_TIMEOUT, write).await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }
}

/// Quita el fin de línea y las señales de Telnet que algunos clientes mandan antes de ABOR.
/// Si no es UTF-8, es de un cliente antiguo que usa Latin-1.
fn decode(line: &[u8]) -> String {
    let mut clean = Vec::with_capacity(line.len());
    let mut bytes = line.iter().copied().peekable();
    while let Some(b) = bytes.next() {
        match (b, bytes.peek()) {
            (0xFF, Some(0xF0..=0xFE)) => drop(bytes.next()),
            _ => clean.push(b),
        }
    }
    while matches!(clean.last(), Some(b'\r' | b'\n')) {
        clean.pop();
    }
    String::from_utf8(clean).unwrap_or_else(|e| e.as_bytes().iter().map(|b| *b as char).collect())
}

enum DataSource {
    None,
    Passive(TcpListener),
    Active(SocketAddr),
}

struct Account {
    #[allow(dead_code)] // Mantiene viva la cuenta con la que se entró.
    user: Arc<User>,
    vfs: Arc<Vfs>,
}

struct Connection {
    control: Control,
    shared: Arc<Shared>,
    session: Arc<Session>,
    local: IpAddr,
    encrypted: bool,
    /// Los datos también van cifrados.
    protect: bool,
    name: String,
    account: Option<Account>,
    cwd: String,
    data: DataSource,
    /// Desde dónde empieza la próxima transferencia.
    restart: u64,
    renaming: Option<String>,
}

pub async fn serve(stream: TcpStream, session: Arc<Session>, shared: Arc<Shared>, implicit: bool) {
    let Ok(local) = stream.local_addr() else { return };
    let mut stream: BoxStream = Box::new(stream);
    if implicit {
        match timeout(LOGIN_TIMEOUT, shared.tls.accept(stream)).await {
            Ok(Ok(secured)) => stream = Box::new(secured),
            Ok(Err(e)) => return session.log(Level::Bad, format!("no se ha podido cifrar la conexión: {e}")),
            Err(_) => return,
        }
    }
    let mut connection = Connection {
        control: Control { stream: Some(stream), buffer: Vec::new(), waiting: VecDeque::new() },
        shared,
        session,
        local: local.ip().to_canonical(),
        encrypted: implicit,
        protect: implicit,
        name: String::new(),
        account: None,
        cwd: "/".into(),
        data: DataSource::None,
        restart: 0,
        renaming: None,
    };
    let _ = connection.run().await;
    if let Some(mut stream) = connection.control.stream.take() {
        let _ = timeout(Duration::from_secs(2), stream.shutdown()).await;
    }
}

/// Para seguir atendiendo o para despedirse.
type Flow = io::Result<bool>;
const CONTINUE: Flow = Ok(true);

impl Connection {
    async fn run(&mut self) -> io::Result<()> {
        self.control.reply(220, "Servidor FTP listo").await?;
        let opened = tokio::time::Instant::now();
        loop {
            let limit = match self.account {
                Some(_) => Duration::from_secs(self.shared.settings.idle_minutes * 60),
                None => LOGIN_TIMEOUT.saturating_sub(opened.elapsed()),
            };
            let line = match timeout(limit, self.control.next()).await {
                Ok(line) => line?,
                Err(_) => {
                    return self.control.reply(421, "Demasiado tiempo sin actividad: se cierra la conexion").await
                }
            };
            self.session.touch();
            let (command, argument) = match line.split_once(' ') {
                Some((command, argument)) => (command, argument),
                None => (line.as_str(), ""),
            };
            if !self.run_command(&command.to_ascii_uppercase(), argument).await? {
                return Ok(());
            }
        }
    }

    async fn ok(&mut self, code: u16, text: impl AsRef<str>) -> Flow {
        self.control.reply(code, text).await?;
        CONTINUE
    }

    async fn run_command(&mut self, command: &str, argument: &str) -> Flow {
        match command {
            "USER" => return self.user(argument).await,
            "PASS" => return self.pass(argument).await,
            "AUTH" => return self.auth(argument).await,
            "PBSZ" if self.encrypted => return self.ok(200, "PBSZ=0").await,
            "PROT" if self.encrypted => {
                return match argument.to_ascii_uppercase().as_str() {
                    "P" => {
                        self.protect = true;
                        self.ok(200, "Los datos iran cifrados").await
                    }
                    "C" if self.shared.settings.require_tls => self.ok(534, "Los datos tienen que ir cifrados").await,
                    "C" => {
                        self.protect = false;
                        self.ok(200, "Los datos iran sin cifrar").await
                    }
                    _ => self.ok(536, "Solo se admiten P y C").await,
                }
            }
            "PBSZ" | "PROT" => return self.ok(503, "Primero hay que cifrar con AUTH TLS").await,
            "QUIT" => {
                self.control.reply(221, "Hasta luego").await?;
                return Ok(false);
            }
            "NOOP" => return self.ok(200, "Bien").await,
            "SYST" => return self.ok(215, "UNIX Type: L8").await,
            "FEAT" => {
                let features = "211-Extensiones:\r\n AUTH TLS\r\n EPRT\r\n EPSV\r\n MDTM\r\n MFMT\r\n \
                                MLST type*;size*;modify*;perm*;UNIX.mode*;\r\n PBSZ\r\n PROT\r\n REST STREAM\r\n SIZE\r\n TVFS\r\n \
                                UTF8\r\n211 Fin\r\n";
                self.control.send(features.into()).await?;
                return CONTINUE;
            }
            "OPTS" => {
                let option = argument.to_ascii_uppercase();
                return match () {
                    _ if option.starts_with("UTF8") => self.ok(200, "UTF-8 siempre activo").await,
                    _ if option.starts_with("MLST") => self.ok(200, "MLST OPTS type;size;modify;perm;UNIX.mode;").await,
                    _ => self.ok(501, "Opcion desconocida").await,
                };
            }
            "HELP" => return self.ok(214, "Servidor FTP. FEAT da la lista de extensiones").await,
            "CLNT" => return self.ok(200, "Bien").await,
            _ => {}
        }

        let Some(vfs) = self.account.as_ref().map(|a| a.vfs.clone()) else {
            return self.ok(530, "Primero hay que identificarse").await;
        };
        // El punto de partida solo vale para la orden siguiente.
        let restart = if matches!(command, "PASV" | "EPSV" | "PORT" | "EPRT" | "TYPE") {
            self.restart
        } else {
            std::mem::take(&mut self.restart)
        };
        let renaming = self.renaming.take();
        let path = absolute(&self.cwd, argument);

        match command {
            "PWD" | "XPWD" => {
                let quoted = self.cwd.replace('"', "\"\"");
                self.ok(257, format!("\"{quoted}\" es la carpeta actual")).await
            }
            "CWD" | "XCWD" => self.enter(vfs, path).await,
            "CDUP" | "XCUP" => self.enter(vfs, absolute(&self.cwd, "..")).await,
            "TYPE" => match argument.to_ascii_uppercase().split(' ').next() {
                // El texto se manda tal cual también en modo ASCII: cambiar los finales de línea estropea archivos.
                Some("I" | "L" | "A") => self.ok(200, format!("Tipo {argument}")).await,
                _ => self.ok(504, "Solo se admiten los tipos I y A").await,
            },
            "MODE" if argument.eq_ignore_ascii_case("S") => self.ok(200, "Modo S").await,
            "STRU" if argument.eq_ignore_ascii_case("F") => self.ok(200, "Estructura F").await,
            "MODE" | "STRU" => self.ok(504, "No se admite").await,
            "ALLO" => self.ok(202, "No hace falta").await,
            "ABOR" => self.ok(226, "No hay nada que cancelar").await,
            "STAT" if argument.is_empty() => self.ok(211, "Todo en orden").await,
            "PASV" | "EPSV" => self.passive(command, argument).await,
            "PORT" | "EPRT" => self.active(command, argument).await,
            "REST" => match argument.trim().parse() {
                Ok(offset) => {
                    self.restart = offset;
                    self.ok(350, format!("La siguiente transferencia empieza en {offset}")).await
                }
                Err(_) => self.ok(501, "Hace falta un numero").await,
            },
            "LIST" | "NLST" | "MLSD" => self.list(vfs, command, argument).await,
            "MLST" => {
                let target = path.clone();
                match blocking(move || vfs.item(&target).map(|item| (item, vfs.rights))).await {
                    Ok((item, rights)) => {
                        let line = mlsd_line(&Item { name: path, ..item }, rights);
                        self.control.send(format!("250-Datos:\r\n {line}250 Fin\r\n")).await?;
                        CONTINUE
                    }
                    Err(e) => self.refuse(e).await,
                }
            }
            "SIZE" => match blocking(move || vfs.stat(&path)).await {
                Ok(meta) if meta.is_file() => self.ok(213, meta.len().to_string()).await,
                Ok(_) => self.ok(550, "No es un archivo").await,
                Err(e) => self.refuse(e).await,
            },
            "MDTM" => match blocking(move || vfs.stat(&path)).await {
                Ok(meta) => self.ok(213, stamp(modified(&meta))).await,
                Err(e) => self.refuse(e).await,
            },
            "MFMT" => {
                let Some((time, name)) = argument.split_once(' ') else {
                    return self.ok(501, "MFMT AAAAMMDDhhmmss nombre").await;
                };
                let Some(millis) = parse_stamp(time) else {
                    return self.ok(501, "La fecha tiene que ser AAAAMMDDhhmmss").await;
                };
                let (path, reply) = (absolute(&self.cwd, name), format!("Modify={time}; {name}"));
                let result = blocking(move || vfs.set_modified(&path, millis)).await;
                self.done(result, 213, &reply).await
            }
            "RETR" => self.send_file(vfs, path, restart).await,
            "STOR" if restart > 0 => self.receive_file(vfs, path, Write::From(restart)).await,
            "STOR" => self.receive_file(vfs, path, Write::Replace).await,
            "APPE" => self.receive_file(vfs, path, Write::Append).await,
            "DELE" => {
                let target = path.clone();
                let result = blocking(move || vfs.remove_file(&target)).await;
                self.record(&result, format!("ha borrado {path}"));
                self.done(result, 250, "Borrado").await
            }
            "RMD" | "XRMD" => {
                let target = path.clone();
                let result = blocking(move || vfs.remove_dir(&target)).await;
                self.record(&result, format!("ha borrado la carpeta {path}"));
                self.done(result, 250, "Carpeta borrada").await
            }
            "MKD" | "XMKD" => {
                let target = path.clone();
                let result = blocking(move || vfs.make_dir(&target)).await;
                self.record(&result, format!("ha creado la carpeta {path}"));
                let quoted = path.replace('"', "\"\"");
                self.done(result, 257, &format!("\"{quoted}\" creada")).await
            }
            "RNFR" => {
                let target = path.clone();
                match blocking(move || vfs.check_rename(&target)).await {
                    Ok(()) => {
                        self.renaming = Some(path);
                        self.ok(350, "Falta el nombre nuevo, con RNTO").await
                    }
                    Err(e) => self.refuse(e).await,
                }
            }
            "RNTO" => {
                let Some(from) = renaming else { return self.ok(503, "Primero hace falta RNFR").await };
                let (a, b) = (from.clone(), path.clone());
                let result = blocking(move || vfs.rename(&a, &b, true)).await;
                self.record(&result, format!("ha cambiado {from} por {path}"));
                self.done(result, 250, "Nombre cambiado").await
            }
            _ => self.ok(502, "Orden no disponible").await,
        }
    }

    fn record(&self, result: &Result<(), FsError>, text: String) {
        if result.is_ok() {
            self.session.log(Level::Info, text);
        }
    }

    async fn refuse(&mut self, error: FsError) -> Flow {
        let code = match error {
            FsError::BadName => 553,
            FsError::Full => 552,
            FsError::BadOffset => 554,
            _ => 550,
        };
        self.ok(code, error.to_string()).await
    }

    async fn done(&mut self, result: Result<(), FsError>, code: u16, text: &str) -> Flow {
        match result {
            Ok(()) => self.ok(code, text).await,
            Err(e) => self.refuse(e).await,
        }
    }

    async fn auth(&mut self, argument: &str) -> Flow {
        if self.encrypted {
            return self.ok(503, "La conexion ya esta cifrada").await;
        }
        if !matches!(argument.to_ascii_uppercase().as_str(), "TLS" | "TLS-C" | "SSL") {
            return self.ok(504, "Solo se admite AUTH TLS").await;
        }
        self.control.reply(234, "Adelante con TLS").await?;
        // Lo que se haya colado antes de cifrar no puede pasar por algo dicho ya en privado.
        if !self.control.buffer.is_empty() || !self.control.waiting.is_empty() {
            return Ok(false);
        }
        let Some(plain) = self.control.stream.take() else { return Ok(false) };
        match timeout(LOGIN_TIMEOUT, self.shared.tls.accept(plain)).await {
            Ok(Ok(secured)) => {
                self.control.stream = Some(Box::new(secured));
                self.encrypted = true;
                self.protect = false;
                self.account = None;
                self.name.clear();
                self.session.set_protocol("FTPS");
                CONTINUE
            }
            Ok(Err(e)) => {
                self.session.log(Level::Bad, format!("no se ha podido cifrar la conexión: {e}"));
                Ok(false)
            }
            Err(_) => Ok(false),
        }
    }

    async fn user(&mut self, name: &str) -> Flow {
        if self.account.is_some() {
            return self.ok(530, "Ya has entrado").await;
        }
        if self.shared.settings.require_tls && !self.encrypted {
            self.session.log(Level::Bad, "ha intentado entrar sin cifrar, y los ajustes no lo permiten");
            return self.ok(530, "Este servidor solo admite conexiones cifradas: usa FTPS explicito (AUTH TLS)").await;
        }
        self.name = name.trim().to_owned();
        self.ok(331, "Falta la contrasena").await
    }

    async fn pass(&mut self, password: &str) -> Flow {
        if self.account.is_some() {
            return self.ok(230, "Ya has entrado").await;
        }
        if self.name.is_empty() {
            return self.ok(503, "Primero hace falta USER").await;
        }
        let name = std::mem::take(&mut self.name);
        match self.shared.check_password(&self.session, &name, password).await {
            Ok((user, vfs)) => {
                self.account = Some(Account { user, vfs: Arc::new(vfs) });
                self.ok(230, "Bienvenido").await
            }
            Err(Refusal::Folder) => {
                self.ok(530, "La carpeta de este usuario no esta disponible. Avisa a quien administra el servidor").await
            }
            Err(Refusal::Wrong) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                self.ok(530, "Usuario o contrasena incorrectos").await
            }
        }
    }

    async fn enter(&mut self, vfs: Arc<Vfs>, path: String) -> Flow {
        let target = path.clone();
        match blocking(move || vfs.stat(&target)).await {
            Ok(meta) if meta.is_dir() => {
                self.cwd = path;
                self.ok(250, "Carpeta cambiada").await
            }
            Ok(_) => self.ok(550, "No es una carpeta").await,
            Err(e) => self.refuse(e).await,
        }
    }

    async fn passive(&mut self, command: &str, argument: &str) -> Flow {
        self.data = DataSource::None;
        if command == "EPSV" && argument.eq_ignore_ascii_case("ALL") {
            return self.ok(200, "Bien").await;
        }
        let IpAddr::V4(address) = self.local else {
            if command == "PASV" {
                return self.ok(425, "Con IPv6 hace falta EPSV").await;
            }
            return self.open_passive(None).await;
        };
        // Quien llega de fuera necesita la dirección pública; dentro de la red, la de este equipo.
        let outside = !is_local(self.session.ip);
        let shown = match self.shared.settings.public_ip {
            Some(IpAddr::V4(public)) if outside => public,
            _ => address,
        };
        self.open_passive((command == "PASV").then_some(shown)).await
    }

    /// Con dirección contesta a PASV y sin ella a EPSV.
    async fn open_passive(&mut self, address: Option<std::net::Ipv4Addr>) -> Flow {
        let listener = match self.shared.passive(self.local).await {
            Ok(listener) => listener,
            Err(e) => {
                self.session.log(Level::Bad, format!("no se ha podido abrir un puerto de datos: {e}"));
                return self.ok(425, "No hay puertos de datos libres").await;
            }
        };
        let port = listener.local_addr()?.port();
        self.data = DataSource::Passive(listener);
        match address {
            Some(ip) => {
                let [a, b, c, d] = ip.octets();
                self.ok(227, format!("Modo pasivo ({a},{b},{c},{d},{},{})", port >> 8, port & 255)).await
            }
            None => self.ok(229, format!("Modo pasivo (|||{port}|)")).await,
        }
    }

    async fn active(&mut self, command: &str, argument: &str) -> Flow {
        self.data = DataSource::None;
        let address = if command == "PORT" { parse_port(argument) } else { parse_eprt(argument) };
        match address {
            None => self.ok(501, "Direccion no valida").await,
            // Solo hacia quien lo pide: si no, serviría para atacar a otros equipos.
            Some(address) if address.ip().to_canonical() != self.session.ip || address.port() < 1024 => {
                self.ok(504, "Solo se admite tu propia direccion. Prueba el modo pasivo").await
            }
            Some(address) => {
                self.data = DataSource::Active(address);
                self.ok(200, "Modo activo").await
            }
        }
    }

    /// Comprueba que se pueden mandar datos y avisa de que empiezan.
    async fn begin(&mut self, what: &str) -> io::Result<Option<DataSource>> {
        if self.shared.settings.require_tls && !self.protect {
            self.control.reply(521, "Los datos tienen que ir cifrados: falta PROT P").await?;
            return Ok(None);
        }
        match std::mem::replace(&mut self.data, DataSource::None) {
            DataSource::None => {
                self.control.reply(425, "Primero hace falta PASV o PORT").await?;
                Ok(None)
            }
            source => {
                self.control.reply(150, what).await?;
                Ok(Some(source))
            }
        }
    }

    /// Hace una transferencia sin dejar de escuchar las órdenes, por si llega ABOR.
    async fn transfer<T>(&mut self, work: impl std::future::Future<Output = io::Result<T>>) -> io::Result<io::Result<T>> {
        tokio::pin!(work);
        loop {
            if self.control.waiting.len() > 32 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            tokio::select! {
                result = &mut work => return Ok(result),
                line = self.control.read_line() => {
                    let line = line?;
                    if line.trim().eq_ignore_ascii_case("ABOR") {
                        self.control.reply(426, "Transferencia cancelada").await?;
                        return Ok(Err(io::ErrorKind::Interrupted.into()));
                    }
                    self.control.waiting.push_back(line);
                }
            }
        }
    }

    async fn finish(&mut self, result: io::Result<()>, guard: Option<TransferGuard>) -> Flow {
        self.session.touch();
        let error = result.err();
        let reason = error.as_ref().map(explain);
        if let Some(guard) = guard {
            guard.finish(reason.clone());
        }
        match (error, reason) {
            (Some(e), _) if e.kind() == io::ErrorKind::Interrupted => self.ok(226, "Cancelada").await,
            (Some(e), _) if e.kind() == io::ErrorKind::StorageFull => self.ok(452, "No queda espacio en el disco").await,
            (Some(_), Some(reason)) => self.ok(426, format!("Transferencia cortada: {reason}")).await,
            _ => self.ok(226, "Transferencia completa").await,
        }
    }

    async fn list(&mut self, vfs: Arc<Vfs>, command: &str, argument: &str) -> Flow {
        // Muchos clientes añaden opciones de «ls», como -la.
        let mut target = argument.trim_start();
        while command != "MLSD" && target.starts_with('-') {
            target = target.split_once(' ').map_or("", |(_, rest)| rest.trim_start());
        }
        let path = absolute(&self.cwd, target);
        let rights = vfs.rights;
        let items = blocking(move || {
            let item = vfs.item(&path)?;
            if item.meta.is_dir() {
                return vfs.list(&path);
            }
            Ok(vec![item])
        });
        let items = match items.await {
            Ok(items) => items,
            Err(e) => return self.refuse(e).await,
        };
        let text: String = match command {
            "MLSD" => items.iter().map(|i| mlsd_line(i, rights)).collect(),
            "NLST" => items.iter().map(|i| format!("{}\r\n", i.name)).collect(),
            _ => items.iter().map(|i| ls_line(i, rights)).collect(),
        };
        let Some(source) = self.begin("Ahi va la lista").await? else { return CONTINUE };
        let opening = self.opener();
        let work = async move {
            let mut data = opening.open(source).await?;
            stalled(data.write_all(text.as_bytes())).await?;
            close(data).await
        };
        let result = self.transfer(work).await?;
        self.finish(result, None).await
    }

    fn opener(&self) -> Opener {
        Opener { shared: self.shared.clone(), peer: self.session.ip, protect: self.protect, local: self.local }
    }

    async fn send_file(&mut self, vfs: Arc<Vfs>, path: String, offset: u64) -> Flow {
        let target = path.clone();
        let (file, size) = match blocking(move || vfs.read(&target, offset)).await {
            Ok(found) => found,
            Err(e) => return self.refuse(e).await,
        };
        let Some(source) = self.begin(&format!("Ahi van {} bytes", size - offset)).await? else { return CONTINUE };
        let guard = self.session.start(Direction::Download, &path, offset, Some(size));
        let opening = self.opener();
        let work = async {
            let mut data = opening.open(source).await?;
            let mut file = tokio::fs::File::from_std(file);
            let mut buffer = vec![0u8; BUFFER];
            loop {
                let read = file.read(&mut buffer).await?;
                if read == 0 {
                    break;
                }
                stalled(data.write_all(&buffer[..read])).await?;
                guard.add(read as u64);
            }
            close(data).await
        };
        let result = self.transfer(work).await?;
        self.finish(result, Some(guard)).await
    }

    async fn receive_file(&mut self, vfs: Arc<Vfs>, path: String, how: Write) -> Flow {
        // Antes de tocar el archivo: si falta la conexión de datos, no se vacía para nada.
        if matches!(self.data, DataSource::None) {
            return self.ok(425, "Primero hace falta PASV o PORT").await;
        }
        if self.shared.settings.require_tls && !self.protect {
            return self.ok(521, "Los datos tienen que ir cifrados: falta PROT P").await;
        }
        let target = path.clone();
        let opened = blocking(move || {
            let mut file = vfs.write(&target, how, true, false)?;
            let offset = io::Seek::stream_position(&mut file)?;
            Ok((file, offset))
        });
        let (file, offset) = match opened.await {
            Ok(opened) => opened,
            Err(e) => return self.refuse(e).await,
        };
        let Some(source) = self.begin("Adelante").await? else { return CONTINUE };
        let guard = self.session.start(Direction::Upload, &path, offset, None);
        let opening = self.opener();
        let work = async {
            let mut data = opening.open(source).await?;
            let mut file = tokio::fs::File::from_std(file);
            let mut buffer = vec![0u8; BUFFER];
            loop {
                let read = match stalled(data.read(&mut buffer)).await {
                    Ok(read) => read,
                    // Bastantes clientes cierran TLS sin despedirse.
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
                    Err(e) => return Err(e),
                };
                if read == 0 {
                    break;
                }
                file.write_all(&buffer[..read]).await?;
                guard.add(read as u64);
            }
            file.flush().await?;
            let _ = timeout(Duration::from_secs(5), data.shutdown()).await;
            Ok(())
        };
        let result = self.transfer(work).await?;
        self.finish(result, Some(guard)).await
    }
}

/// Lo que hace falta para abrir la conexión de datos sin tener ocupada la de órdenes.
struct Opener {
    shared: Arc<Shared>,
    peer: IpAddr,
    local: IpAddr,
    protect: bool,
}

impl Opener {
    async fn open(&self, source: DataSource) -> io::Result<BoxStream> {
        let connect = async {
            let stream = match source {
                DataSource::Passive(listener) => loop {
                    let (stream, from) = listener.accept().await?;
                    // Otro equipo no puede colarse en la transferencia.
                    if from.ip().to_canonical() == self.peer {
                        break stream;
                    }
                },
                DataSource::Active(address) => {
                    let socket = if address.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
                    socket.bind(SocketAddr::new(self.local, 0))?;
                    socket.connect(address).await?
                }
                DataSource::None => return Err(io::ErrorKind::NotConnected.into()),
            };
            let _ = stream.set_nodelay(true);
            Ok(if self.protect { Box::new(self.shared.tls.accept(stream).await?) as BoxStream } else { Box::new(stream) })
        };
        timeout(DATA_TIMEOUT, connect)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no se ha abierto la conexión de datos"))?
    }
}

async fn stalled<T>(work: impl std::future::Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(STALL_TIMEOUT, work)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "la transferencia no avanza"))?
}

/// Se despide y espera aparte a que cierre el cliente. Si se cerrara con algo suyo sin leer, el
/// sistema cortaría en seco y podría perderse el final de lo enviado.
async fn close(mut data: BoxStream) -> io::Result<()> {
    stalled(data.shutdown()).await?;
    tokio::spawn(async move {
        let mut rest = [0u8; 256];
        let drain = async { while matches!(data.read(&mut rest).await, Ok(1..)) {} };
        let _ = timeout(Duration::from_secs(5), drain).await;
    });
    Ok(())
}

fn explain(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::Interrupted => "la ha cancelado el cliente".into(),
        io::ErrorKind::StorageFull => "no queda espacio en el disco".into(),
        io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionAborted => {
            "el cliente ha cortado la conexión".into()
        }
        _ => e.to_string(),
    }
}

/// Lo que toca el disco va aparte, para no parar a los demás.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, FsError> + Send + 'static) -> Result<T, FsError> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| Err(FsError::Other(io::Error::other(e))))
}

fn time(millis: i64) -> jiff::Timestamp {
    jiff::Timestamp::from_millisecond(millis).unwrap_or_default()
}

fn stamp(millis: i64) -> String {
    time(millis).strftime("%Y%m%d%H%M%S").to_string()
}

/// `AAAAMMDDhhmmss`, con o sin decimales, en hora universal.
fn parse_stamp(text: &str) -> Option<i64> {
    let digits = text.split('.').next()?;
    if digits.len() != 14 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let time = jiff::civil::DateTime::strptime("%Y%m%d%H%M%S", digits).ok()?;
    Some(jiff::tz::TimeZone::UTC.to_timestamp(time).ok()?.as_millisecond())
}

fn mlsd_line(item: &Item, rights: crate::users::Rights) -> String {
    let dir = item.meta.is_dir();
    let mut perm = String::new();
    let mut add = |on: bool, letters: &str| perm.push_str(if on { letters } else { "" });
    if dir {
        add(true, "el");
        add(rights.upload, "cm");
        add(rights.delete, "dfp");
    } else {
        add(rights.download, "r");
        add(rights.upload, "aw");
        add(rights.delete, "df");
    }
    let kind = match () {
        _ if item.link.is_some() => "OS.unix=slink",
        _ if dir => "dir",
        _ => "file",
    };
    let size = if dir { String::new() } else { format!("size={};", item.meta.len()) };
    let (date, mode) = (stamp(modified(&item.meta)), mode(&item.meta, rights));
    format!("type={kind};{size}modify={date};perm={perm};UNIX.mode=0{mode:o}; {}\r\n", item.name)
}

/// Como «ls -l», para los clientes que no entienden MLSD.
fn ls_line(item: &Item, rights: crate::users::Rights) -> String {
    let time = time(modified(&item.meta)).to_zoned_datetime(jiff::tz::TimeZone::system());
    let age = jiff::Timestamp::now().as_second() - time.timestamp().as_second();
    let recent = (0..180 * 86_400).contains(&age);
    let date = time.strftime(if recent { "%b %e %H:%M" } else { "%b %e  %Y" });
    let mode = match mode(&item.meta, rights) {
        _ if item.link.is_some() => "lrwxrwxrwx",
        0o755 => "drwxr-xr-x",
        0o555 => "dr-xr-xr-x",
        0o644 => "-rw-r--r--",
        _ => "-r--r--r--",
    };
    let target = item.link.as_ref().map(|t| format!(" -> {t}")).unwrap_or_default();
    format!("{mode} 1 ftp ftp {:>12} {date} {}{target}\r\n", item.meta.len(), item.name)
}

fn parse_port(text: &str) -> Option<SocketAddr> {
    let parts: Vec<u8> = text.trim().split(',').map(|n| n.trim().parse().ok()).collect::<Option<_>>()?;
    let [a, b, c, d, high, low] = parts[..] else { return None };
    Some(SocketAddr::from(([a, b, c, d], u16::from_be_bytes([high, low]))))
}

/// `|1|192.0.2.1|5000|` o `|2|2001:db8::1|5000|`
fn parse_eprt(text: &str) -> Option<SocketAddr> {
    let text = text.trim();
    let mut parts = text.split(text.chars().next()?).skip(1);
    let (family, ip, port) = (parts.next()?, parts.next()?.parse::<IpAddr>().ok()?, parts.next()?.parse().ok()?);
    (family == if ip.is_ipv4() { "1" } else { "2" }).then(|| SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses_and_dates() {
        assert_eq!(parse_port("192,0,2,1,19,137"), Some("192.0.2.1:5001".parse().unwrap()));
        assert_eq!(parse_port("192,0,2,1,19"), None);
        assert_eq!(parse_port("192,0,2,256,19,1"), None);
        assert_eq!(parse_eprt("|1|192.0.2.1|5001|"), Some("192.0.2.1:5001".parse().unwrap()));
        assert_eq!(parse_eprt("|2|2001:db8::1|5001|"), Some("[2001:db8::1]:5001".parse().unwrap()));
        assert_eq!(parse_eprt("|2|192.0.2.1|5001|"), None);
        assert_eq!(parse_eprt(""), None);
        assert_eq!(parse_stamp("20200913122640"), Some(1_600_000_000_000));
        assert_eq!(parse_stamp("20200913122640.5"), Some(1_600_000_000_000));
        assert_eq!(stamp(1_600_000_000_000), "20200913122640");
        assert_eq!(parse_stamp("20201313122640"), None);
        assert_eq!(parse_stamp("ñññññññ"), None);
    }

    #[test]
    fn cleans_lines() {
        assert_eq!(decode(b"\xFF\xF4\xFF\xF2ABOR\r\n"), "ABOR");
        assert_eq!(decode("CWD ñu\r\n".as_bytes()), "CWD ñu");
        assert_eq!(decode(b"CWD \xF1u\n"), "CWD ñu");
    }
}
