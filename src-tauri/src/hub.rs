//! Lo que está pasando en el servidor: conexiones, transferencias, registro y direcciones bloqueadas.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::File,
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{settings::Settings, users::User, vfs::millis};

/// Transferencias terminadas y líneas del registro que se recuerdan con el programa abierto.
const MAX_TRANSFERS: usize = 200;
const MAX_LINES: usize = 500;
/// Al llegar a este tamaño se empieza otro archivo de registro. Se guardan los últimos.
const MAX_LOG: u64 = 5 << 20;
const OLD_LOGS: u32 = 5;

pub fn now() -> i64 {
    millis(SystemTime::now())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Good,
    Bad,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub id: u64,
    pub time: i64,
    pub level: Level,
    pub text: String,
}

pub struct Session {
    pub id: u64,
    pub ip: IpAddr,
    /// «FTP», «FTPS» o «SFTP». Una conexión FTP pasa a FTPS al cifrarse.
    protocol: Mutex<&'static str>,
    since: i64,
    last: AtomicI64,
    user: Mutex<Option<Arc<User>>>,
    /// Al cancelarlo se corta la conexión.
    pub kick: CancellationToken,
    hub: Arc<Hub>,
}

impl Session {
    pub fn touch(&self) {
        self.last.store(now(), Relaxed);
        self.hub.dirty.store(true, Relaxed);
    }

    pub fn idle(&self) -> Duration {
        Duration::from_millis((now() - self.last.load(Relaxed)).max(0) as u64)
    }

    /// Si hay alguna transferencia en marcha en esta conexión.
    pub fn is_busy(&self) -> bool {
        self.hub.transfers.lock().unwrap().iter().any(|t| t.session == self.id && t.is_running())
    }

    pub fn set_protocol(&self, protocol: &'static str) {
        *self.protocol.lock().unwrap() = protocol;
    }

    pub fn protocol(&self) -> &'static str {
        *self.protocol.lock().unwrap()
    }

    pub fn log(&self, level: Level, text: impl AsRef<str>) {
        let user = self.user.lock().unwrap().as_ref().map(|u| format!("{}, ", u.name)).unwrap_or_default();
        self.hub.log(level, format!("{user}{}: {}", self.ip, text.as_ref()));
    }

    /// Apunta quién ha entrado.
    pub fn enter(&self, user: Arc<User>) {
        *self.user.lock().unwrap() = Some(user);
        self.touch();
        self.log(Level::Good, format!("ha entrado por {}", self.protocol()));
    }

    pub fn start(&self, direction: Direction, path: &str, offset: u64, total: Option<u64>) -> TransferGuard {
        let transfer = Arc::new(Transfer {
            id: self.hub.next.fetch_add(1, Relaxed),
            session: self.id,
            user: self.user.lock().unwrap().as_ref().map(|u| u.name.clone()).unwrap_or_default(),
            ip: self.ip,
            protocol: self.protocol(),
            direction,
            path: path.to_owned(),
            total,
            offset,
            done: AtomicU64::new(offset),
            started: now(),
            pace: Mutex::new(Pace { at: Instant::now(), done: offset, speed: 0.0 }),
            end: Mutex::new(None),
        });
        let mut all = self.hub.transfers.lock().unwrap();
        all.push_front(transfer.clone());
        while all.len() > MAX_TRANSFERS {
            let Some(oldest) = all.iter().rposition(|t| !t.is_running()) else { break };
            all.remove(oldest);
        }
        drop(all);
        self.touch();
        TransferGuard { transfer, hub: self.hub.clone() }
    }
}

/// Quita la conexión de la lista al acabar, pase lo que pase.
pub struct SessionGuard(pub Arc<Session>);

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let session = &self.0;
        session.hub.sessions.lock().unwrap().remove(&session.id);
        session.hub.dirty.store(true, Relaxed);
        if session.user.lock().unwrap().is_some() {
            session.log(Level::Info, "se ha desconectado");
        }
    }
}

struct Pace {
    at: Instant,
    done: u64,
    speed: f64,
}

struct Transfer {
    id: u64,
    session: u64,
    user: String,
    ip: IpAddr,
    protocol: &'static str,
    direction: Direction,
    path: String,
    /// En las subidas no se sabe hasta el final.
    total: Option<u64>,
    offset: u64,
    done: AtomicU64,
    started: i64,
    pace: Mutex<Pace>,
    /// Cuándo ha terminado y, si ha fallado, por qué.
    end: Mutex<Option<(i64, Option<String>)>>,
}

impl Transfer {
    fn is_running(&self) -> bool {
        self.end.lock().unwrap().is_none()
    }

    fn view(&self) -> TransferView {
        let done = self.done.load(Relaxed);
        let end = self.end.lock().unwrap().clone();
        let mut pace = self.pace.lock().unwrap();
        let seconds = pace.at.elapsed().as_secs_f64();
        if seconds >= 0.4 {
            let speed = done.saturating_sub(pace.done) as f64 / seconds;
            // Suavizada, para que la cifra se pueda leer.
            pace.speed = if pace.speed == 0.0 { speed } else { pace.speed * 0.7 + speed * 0.3 };
            (pace.at, pace.done) = (Instant::now(), done);
        }
        TransferView {
            id: self.id,
            session: self.session,
            user: self.user.clone(),
            ip: self.ip,
            protocol: self.protocol,
            direction: self.direction,
            path: self.path.clone(),
            total: self.total,
            done,
            copied: done.saturating_sub(self.offset),
            started: self.started,
            speed: if end.is_none() { pace.speed as u64 } else { 0 },
            ended: end.as_ref().map(|e| e.0),
            error: end.and_then(|e| e.1),
        }
    }
}

/// Una transferencia en marcha. Si se suelta sin terminarla, cuenta como cortada.
pub struct TransferGuard {
    transfer: Arc<Transfer>,
    hub: Arc<Hub>,
}

impl TransferGuard {
    pub fn add(&self, bytes: u64) {
        self.transfer.done.fetch_add(bytes, Relaxed);
        let total = match self.transfer.direction {
            Direction::Upload => &self.hub.received,
            Direction::Download => &self.hub.sent,
        };
        total.fetch_add(bytes, Relaxed);
        self.hub.dirty.store(true, Relaxed);
    }

    pub fn done(&self) -> u64 {
        self.transfer.done.load(Relaxed)
    }

    /// `error` dice por qué no se ha podido completar.
    pub fn finish(self, error: Option<String>) {
        self.end(error);
    }

    fn end(&self, error: Option<String>) {
        let t = &self.transfer;
        {
            let mut end = t.end.lock().unwrap();
            if end.is_some() {
                return;
            }
            *end = Some((now(), error.clone()));
        }
        let verb = match t.direction {
            Direction::Upload => "ha subido",
            Direction::Download => "ha bajado",
        };
        let who = format!("{}, {}", t.user, t.ip);
        match error {
            None => self.hub.log(Level::Info, format!("{who}: {verb} {} ({} bytes)", t.path, self.done())),
            Some(why) => self.hub.log(Level::Bad, format!("{who}: no {verb} {} entero: {why}", t.path)),
        }
    }
}

impl Drop for TransferGuard {
    fn drop(&mut self) {
        self.end(Some("se ha cortado la conexión".into()));
    }
}

struct Failures {
    count: u32,
    last: Instant,
    until: Option<Instant>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    id: u64,
    ip: IpAddr,
    protocol: &'static str,
    user: Option<String>,
    since: i64,
    last: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferView {
    pub id: u64,
    pub session: u64,
    pub user: String,
    pub ip: IpAddr,
    pub protocol: &'static str,
    pub direction: Direction,
    pub path: String,
    pub total: Option<u64>,
    pub done: u64,
    /// Lo copiado en esta ocasión, sin contar lo que ya estaba al continuar.
    pub copied: u64,
    pub started: i64,
    pub speed: u64,
    pub ended: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BanView {
    ip: IpAddr,
    /// Segundos que faltan.
    seconds: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub sessions: Vec<SessionView>,
    pub transfers: Vec<TransferView>,
    pub bans: Vec<BanView>,
    /// Bytes desde que se abrió el programa.
    pub received: u64,
    pub sent: u64,
    pub lines: Vec<Line>,
}

pub struct Hub {
    next: AtomicU64,
    sessions: Mutex<BTreeMap<u64, Arc<Session>>>,
    transfers: Mutex<VecDeque<Arc<Transfer>>>,
    lines: Mutex<VecDeque<Line>>,
    file: Mutex<LogFile>,
    failures: Mutex<HashMap<IpAddr, Failures>>,
    received: AtomicU64,
    sent: AtomicU64,
    dirty: AtomicBool,
}

impl Hub {
    pub fn new(log: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            next: AtomicU64::new(1),
            sessions: Mutex::default(),
            transfers: Mutex::default(),
            lines: Mutex::default(),
            file: Mutex::new(LogFile { path: log, open: None }),
            failures: Mutex::default(),
            received: AtomicU64::new(0),
            sent: AtomicU64::new(0),
            dirty: AtomicBool::new(true),
        })
    }

    /// Apunta una línea. Lo que venga de fuera no puede partirla ni falsificar otra.
    pub fn log(&self, level: Level, text: impl AsRef<str>) {
        let text: String =
            text.as_ref().chars().take(1000).map(|c| if c.is_control() { '·' } else { c }).collect();
        let line = Line { id: self.next.fetch_add(1, Relaxed), time: now(), level, text };
        self.file.lock().unwrap().add(&line);
        let mut lines = self.lines.lock().unwrap();
        lines.push_back(line);
        if lines.len() > MAX_LINES {
            lines.pop_front();
        }
        drop(lines);
        self.dirty.store(true, Relaxed);
    }

    /// `None` si ya hay tantas conexiones como se permiten.
    pub fn open(self: &Arc<Self>, ip: IpAddr, protocol: &'static str, max: usize, stop: &CancellationToken) -> Option<SessionGuard> {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.len() >= max {
            drop(sessions);
            self.log(Level::Bad, format!("{ip}: no se le atiende porque ya hay {max} conexiones"));
            return None;
        }
        let session = Arc::new(Session {
            id: self.next.fetch_add(1, Relaxed),
            ip,
            protocol: Mutex::new(protocol),
            since: now(),
            last: AtomicI64::new(now()),
            user: Mutex::default(),
            kick: stop.child_token(),
            hub: self.clone(),
        });
        sessions.insert(session.id, session.clone());
        self.dirty.store(true, Relaxed);
        Some(SessionGuard(session))
    }

    pub fn kick(&self, id: u64) {
        let session = self.sessions.lock().unwrap().get(&id).cloned();
        if let Some(session) = session {
            session.log(Level::Info, "se le desconecta desde el programa");
            session.kick.cancel();
        }
    }

    /// Corta las conexiones de un usuario, al cambiar o borrar su cuenta.
    pub fn kick_user(&self, id: &str) {
        for session in self.sessions.lock().unwrap().values() {
            if session.user.lock().unwrap().as_ref().is_some_and(|u| u.id == id) {
                session.kick.cancel();
            }
        }
    }

    pub fn is_banned(&self, ip: IpAddr) -> bool {
        let failures = self.failures.lock().unwrap();
        failures.get(&ip).and_then(|f| f.until).is_some_and(|until| until > Instant::now())
    }

    /// Apunta un intento fallido y bloquea la dirección si ya van demasiados.
    pub fn failed(&self, session: &Session, name: &str, settings: &Settings) {
        let ip = session.ip;
        session.log(Level::Bad, format!("usuario o contraseña incorrectos («{name}»)"));
        if settings.max_failures == 0 {
            return;
        }
        let window = Duration::from_secs(settings.ban_minutes.max(1) * 60);
        let banned = {
            let mut all = self.failures.lock().unwrap();
            all.retain(|_, f| f.last.elapsed() < window || f.until.is_some_and(|u| u > Instant::now()));
            let entry = all.entry(ip).or_insert(Failures { count: 0, last: Instant::now(), until: None });
            entry.count += 1;
            entry.last = Instant::now();
            let banned = entry.count >= settings.max_failures;
            if banned {
                entry.count = 0;
                entry.until = Some(Instant::now() + window);
            }
            banned
        };
        if banned {
            self.log(Level::Bad, format!("{ip}: bloqueada {} min por fallar la contraseña", window.as_secs() / 60));
            for other in self.sessions.lock().unwrap().values().filter(|s| s.ip == ip) {
                // Quien ya había entrado desde esa dirección puede seguir.
                if other.user.lock().unwrap().is_none() {
                    other.kick.cancel();
                }
            }
        }
    }

    pub fn succeeded(&self, ip: IpAddr) {
        self.failures.lock().unwrap().remove(&ip);
    }

    pub fn unban(&self, ip: IpAddr) {
        if self.failures.lock().unwrap().remove(&ip).is_some() {
            self.log(Level::Info, format!("{ip}: desbloqueada desde el programa"));
        }
    }

    pub fn clear_transfers(&self) {
        self.transfers.lock().unwrap().retain(|t| t.is_running());
        self.dirty.store(true, Relaxed);
    }

    pub fn session_count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    /// Si ha cambiado algo desde la última vez que se preguntó.
    pub fn take_changes(&self) -> bool {
        // Los bloqueos y las velocidades cambian solos.
        self.dirty.swap(false, Relaxed)
            || !self.failures.lock().unwrap().is_empty()
            || self.transfers.lock().unwrap().iter().any(|t| t.is_running())
    }

    /// `after`: solo las líneas del registro posteriores a esa.
    pub fn activity(&self, after: u64) -> Activity {
        let sessions = self.sessions.lock().unwrap().values().cloned().collect::<Vec<_>>();
        let transfers = self.transfers.lock().unwrap().iter().cloned().collect::<Vec<_>>();
        let now = Instant::now();
        let mut bans: Vec<BanView> = (self.failures.lock().unwrap().iter())
            .filter_map(|(ip, f)| {
                let left = f.until?.checked_duration_since(now)?;
                Some(BanView { ip: *ip, seconds: left.as_secs() })
            })
            .collect();
        bans.sort_by_key(|b| b.ip);
        Activity {
            sessions: sessions
                .iter()
                .map(|s| SessionView {
                    id: s.id,
                    ip: s.ip,
                    protocol: s.protocol(),
                    user: s.user.lock().unwrap().as_ref().map(|u| u.name.clone()),
                    since: s.since,
                    last: s.last.load(Relaxed),
                })
                .collect(),
            transfers: transfers.iter().map(|t| t.view()).collect(),
            bans,
            received: self.received.load(Relaxed),
            sent: self.sent.load(Relaxed),
            lines: self.lines.lock().unwrap().iter().filter(|l| l.id > after).cloned().collect(),
        }
    }
}

struct LogFile {
    path: PathBuf,
    open: Option<(File, u64)>,
}

impl LogFile {
    /// Si no se puede escribir, el servidor sigue: el registro también está en la ventana.
    fn add(&mut self, line: &Line) {
        let time = jiff::Timestamp::from_millisecond(line.time).unwrap_or_default();
        let time = time.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M:%S");
        let text = format!("{time}  {}\r\n", line.text);
        if self.open.as_ref().is_some_and(|(_, size)| *size >= MAX_LOG) {
            self.open = None;
            rotate(&self.path);
        }
        if self.open.is_none() {
            if let Some(dir) = self.path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let Ok(file) = File::options().create(true).append(true).open(&self.path) else { return };
            let size = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.open = Some((file, size));
        }
        if let Some((file, size)) = &mut self.open {
            if file.write_all(text.as_bytes()).is_ok() {
                *size += text.len() as u64;
            }
        }
    }
}

/// `registro.log` pasa a ser `registro.1.log`, ese a `registro.2.log`…
fn rotate(path: &Path) {
    let old = |n: u32| path.with_extension(format!("{n}.log"));
    let _ = std::fs::remove_file(old(OLD_LOGS));
    for n in (1..OLD_LOGS).rev() {
        let _ = std::fs::rename(old(n), old(n + 1));
    }
    let _ = std::fs::rename(path, old(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_after_too_many_failures() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(dir.path().join("registro.log"));
        let settings = Settings { max_failures: 3, ..Settings::default() };
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let guard = hub.open(ip, "FTP", 1, &CancellationToken::new()).unwrap();
        assert!(hub.open(ip, "FTP", 1, &CancellationToken::new()).is_none(), "máximo de conexiones");
        for _ in 0..2 {
            hub.failed(&guard.0, "ana\r\n2026-01-01 falsa", &settings);
        }
        assert!(!hub.is_banned(ip));
        hub.failed(&guard.0, "ana", &settings);
        assert!(hub.is_banned(ip) && guard.0.kick.is_cancelled());
        assert_eq!(hub.activity(0).bans.len(), 1);
        hub.unban(ip);
        assert!(!hub.is_banned(ip));
        drop(guard);
        assert_eq!(hub.session_count(), 0);
        let log = std::fs::read_to_string(dir.path().join("registro.log")).unwrap();
        assert!(log.contains("«ana··2026-01-01 falsa»"));
        assert_eq!(log.lines().count(), hub.activity(0).lines.len());
    }

    #[test]
    fn a_dropped_transfer_counts_as_cut() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(dir.path().join("registro.log"));
        let guard = hub.open("::1".parse().unwrap(), "SFTP", 9, &CancellationToken::new()).unwrap();
        let transfer = guard.0.start(Direction::Download, "/a", 10, Some(100));
        transfer.add(5);
        assert!(guard.0.is_busy());
        drop(transfer);
        let view = &hub.activity(0).transfers[0];
        assert_eq!((view.done, view.copied, view.error.is_some()), (15, 5, true));
        hub.clear_transfers();
        assert!(hub.activity(0).transfers.is_empty());
    }

    #[test]
    fn keeps_a_few_old_logs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("registro.log");
        for n in 0..8 {
            std::fs::write(&path, n.to_string()).unwrap();
            rotate(&path);
        }
        assert_eq!(std::fs::read_to_string(dir.path().join("registro.1.log")).unwrap(), "7");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), OLD_LOGS as usize);
    }
}
