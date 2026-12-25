//! El servidor de verdad, en puertos libres de este equipo, atendido por clientes de verdad.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::Path,
    sync::Arc,
    time::Duration,
};

use russh::{client, keys::PublicKeyOrCertificate};
use russh_sftp::{client::SftpSession, protocol::OpenFlags};
use servidor_ftp_lib::{
    server::Server,
    settings::Settings,
    users::{Rights, UserView},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const PASSWORD: &str = "clave-ñ-1";

struct Running {
    server: Server,
    settings: Settings,
    dir: tempfile::TempDir,
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn user(name: &str, folder: &Path, all: bool) -> UserView {
    UserView {
        id: String::new(),
        name: name.into(),
        note: String::new(),
        enabled: true,
        folder: folder.into(),
        rights: Rights { download: true, upload: all, delete: all },
        keys: String::new(),
        has_password: false,
        folder_ok: true,
    }
}

async fn start(change: impl FnOnce(&mut Settings)) -> Running {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("archivos");
    std::fs::create_dir(&folder).unwrap();
    let server = Server::new(dir.path().join("datos"));
    server.users.save(user("ana", &folder, true), Some(PASSWORD.into())).unwrap();
    server.users.save(user("leo", &folder, false), Some(PASSWORD.into())).unwrap();
    // Los puertos de datos, lejos de los que reparte el sistema a los demás.
    let first = 20000 + (free_port() % 100) * 100;
    let mut settings = Settings {
        ftp_port: free_port(),
        sftp_port: free_port(),
        require_tls: false,
        passive_from: first,
        passive_to: first + 99,
        ..Settings::default()
    };
    change(&mut settings);
    server.start(Arc::new(settings.clone())).await.unwrap();
    Running { server, settings, dir }
}

impl Running {
    fn file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("archivos").join(name)
    }

    fn ftp(&self) -> Ftp {
        let stream = TcpStream::connect(("127.0.0.1", self.settings.ftp_port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut ftp = Ftp { reader: BufReader::new(stream.try_clone().unwrap()), stream };
        assert!(ftp.reply().starts_with("220"));
        ftp
    }

    fn login(&self, name: &str) -> Ftp {
        let mut ftp = self.ftp();
        ftp.expect(&format!("USER {name}"), 331);
        ftp.expect(&format!("PASS {PASSWORD}"), 230);
        ftp
    }
}

struct Ftp {
    reader: BufReader<TcpStream>,
    stream: TcpStream,
}

impl Ftp {
    fn reply(&mut self) -> String {
        let mut all = String::new();
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line).unwrap_or(0) == 0 {
                return all;
            }
            let last = line.len() > 3 && line.as_bytes()[..3].iter().all(u8::is_ascii_digit) && line.as_bytes()[3] == b' ';
            all += &line;
            if last {
                return all;
            }
        }
    }

    fn send(&mut self, line: &str) -> String {
        self.stream.write_all(format!("{line}\r\n").as_bytes()).unwrap();
        self.reply()
    }

    #[track_caller]
    fn expect(&mut self, line: &str, code: u16) -> String {
        let reply = self.send(line);
        assert!(reply.starts_with(&code.to_string()), "{line}: {reply}");
        reply
    }

    fn passive(&mut self) -> TcpStream {
        let reply = self.expect("EPSV", 229);
        let port = reply.split('|').nth(3).unwrap().parse::<u16>().unwrap();
        TcpStream::connect(("127.0.0.1", port)).unwrap()
    }

    fn get(&mut self, command: &str) -> Vec<u8> {
        let mut data = self.passive();
        self.expect(command, 150);
        let mut all = Vec::new();
        data.read_to_end(&mut all).unwrap();
        assert!(self.reply().starts_with("226"));
        all
    }

    fn put(&mut self, command: &str, content: &[u8]) -> String {
        let mut data = self.passive();
        self.expect(command, 150);
        data.write_all(content).unwrap();
        data.shutdown(Shutdown::Write).unwrap();
        self.reply()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_copies_resumes_and_lists() {
    let run = start(|_| {}).await;
    let mut ftp = run.login("ANA");
    let big: Vec<u8> = (0..3_000_000u32).map(|n| (n * 7 >> 3) as u8).collect();
    ftp.expect("MKD año nuevo", 257);
    ftp.expect("CWD año nuevo", 250);
    assert!(ftp.put("STOR ñ 1.bin", &big[..1_000_000]).starts_with("226"));
    ftp.expect("REST 1000000", 350);
    assert!(ftp.put("STOR ñ 1.bin", &big[1_000_000..2_000_000]).starts_with("226"));
    assert!(ftp.put("APPE ñ 1.bin", &big[2_000_000..]).starts_with("226"));
    assert!(std::fs::read(run.file("año nuevo/ñ 1.bin")).unwrap() == big);
    assert!(ftp.expect("SIZE ñ 1.bin", 213).contains("3000000"));
    ftp.expect("REST 2999990", 350);
    assert_eq!(ftp.get("RETR ñ 1.bin"), &big[2_999_990..]);
    ftp.expect("MFMT 20200913122640 ñ 1.bin", 213);
    assert!(ftp.expect("MDTM ñ 1.bin", 213).contains("20200913122640"));
    let list = String::from_utf8(ftp.get("MLSD")).unwrap();
    assert_eq!(list, "type=file;size=3000000;modify=20200913122640;perm=rawdf;UNIX.mode=0644; ñ 1.bin\r\n");
    assert!(String::from_utf8(ftp.get("LIST -la /")).unwrap().ends_with(" año nuevo\r\n"));
    assert_eq!(ftp.get("NLST"), "ñ 1.bin\r\n".as_bytes());
    ftp.expect("RNFR ñ 1.bin", 350);
    ftp.expect("RNTO ../b.bin", 250);
    ftp.expect("DELE /b.bin", 250);
    ftp.expect("CWD /", 250);
    ftp.expect("RMD año nuevo", 250);
    ftp.expect("RETR nada", 550);
    // Una subida pasada del final no se puede continuar.
    ftp.expect("REST 10", 350);
    let _data = ftp.passive();
    ftp.expect("STOR nuevo", 554);
    ftp.expect("QUIT", 221);
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_keeps_each_user_in_its_place() {
    let run = start(|_| {}).await;
    std::fs::write(run.file("a.txt"), "hola").unwrap();
    std::fs::write(run.dir.path().join("secreto"), "x").unwrap();
    let mut ftp = run.ftp();
    ftp.expect("LIST", 530);
    ftp.expect("USER leo", 331);
    ftp.expect("PASS otra", 530);
    let mut ftp = run.login("leo");
    assert_eq!(ftp.get("RETR a.txt"), b"hola");
    ftp.expect("CWD ../../..", 250);
    assert!(ftp.expect("PWD", 257).contains("\"/\""));
    ftp.expect("SIZE ../secreto", 550);
    let _data = ftp.passive();
    ftp.expect("STOR b.txt", 550);
    ftp.expect("DELE a.txt", 550);
    ftp.expect("RNFR a.txt", 550);
    ftp.expect("MKD d", 550);
    assert_eq!(std::fs::read_dir(run.file("")).unwrap().count(), 1);
    // Hacia otro equipo, no.
    ftp.expect("PORT 192,0,2,1,200,1", 504);
    ftp.expect("EPRT |1|192.0.2.1|50000|", 504);
    ftp.expect("PORT 127,0,0,1,0,80", 504);
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_active_mode_and_abort() {
    let run = start(|_| {}).await;
    std::fs::write(run.file("grande"), vec![1u8; 60_000_000]).unwrap();
    let mut ftp = run.login("ana");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    ftp.expect(&format!("PORT 127,0,0,1,{},{}", port >> 8, port & 255), 200);
    ftp.expect("RETR grande", 150);
    let (mut data, _) = listener.accept().unwrap();
    data.read_exact(&mut [0; 1000]).unwrap();
    // Con los datos a medias se siguen atendiendo órdenes.
    ftp.expect("ABOR", 426);
    assert!(ftp.reply().starts_with("226"));
    ftp.expect("NOOP", 200);
    let transfer = &run.server.hub.activity(0).transfers[0];
    assert!(transfer.error.is_some() && transfer.done < 60_000_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_plain_logins_and_blocks_guessing() {
    let run = start(|s| {
        s.require_tls = true;
        s.max_failures = 2;
    })
    .await;
    let mut ftp = run.ftp();
    ftp.expect("USER ana", 530);
    ftp.expect("PROT C", 503);

    let run = start(|s| s.max_failures = 2).await;
    let mut good = run.login("ana");
    for _ in 0..2 {
        let mut ftp = run.ftp();
        ftp.send("USER ana");
        ftp.send("PASS mala");
    }
    let mut refused = TcpStream::connect(("127.0.0.1", run.settings.ftp_port)).unwrap();
    assert_eq!(refused.read(&mut [0; 10]).unwrap_or(0), 0);
    good.expect("NOOP", 200);
    run.server.hub.unban("127.0.0.1".parse().unwrap());
    run.login("ana");
}

#[tokio::test(flavor = "multi_thread")]
async fn stops_and_starts_again() {
    let run = start(|_| {}).await;
    let mut ftp = run.login("ana");
    run.server.stop().await;
    assert_eq!(ftp.send("NOOP"), "");
    assert!(TcpStream::connect(("127.0.0.1", run.settings.ftp_port)).is_err());
    run.server.start(Arc::new(run.settings.clone())).await.unwrap();
    let mut ftp = run.login("ana");
    let id = run.server.users.list()[0].id.clone();
    run.server.hub.kick_user(&id);
    assert_eq!(ftp.send("NOOP"), "");

    let other = start(|s| s.ftp_port = run.settings.ftp_port + 1).await;
    let busy = Settings { ftp_port: other.settings.ftp_port, ..run.settings.clone() };
    run.server.stop().await;
    let error = run.server.start(Arc::new(busy)).await.unwrap_err();
    assert!(error.message.contains("ya lo usa otro programa"), "{error}");
}

struct AnyKey;
impl client::Handler for AnyKey {
    type Error = russh::Error;
    async fn check_server_key(&mut self, _: &PublicKeyOrCertificate) -> Result<bool, russh::Error> {
        Ok(true)
    }
}

async fn sftp(run: &Running, name: &str) -> (client::Handle<AnyKey>, SftpSession) {
    let mut ssh = client::connect(Default::default(), ("127.0.0.1", run.settings.sftp_port), AnyKey).await.unwrap();
    assert!(!ssh.authenticate_password(name, "mala").await.unwrap().success());
    assert!(ssh.authenticate_password(name, PASSWORD).await.unwrap().success());
    let channel = ssh.channel_open_session().await.unwrap();
    channel.request_subsystem(true, "sftp").await.unwrap();
    let session = SftpSession::new(channel.into_stream()).await.unwrap();
    (ssh, session)
}

#[tokio::test(flavor = "multi_thread")]
async fn sftp_copies_and_respects_rights() {
    let run = start(|_| {}).await;
    let (_ssh, sftp_ana) = sftp(&run, "ana").await;
    let data: Vec<u8> = (0..1_500_000u32).map(|n| (n * 5 >> 2) as u8).collect();
    sftp_ana.create_dir("/ñ").await.unwrap();
    let mut file = sftp_ana.create("/ñ/a.bin").await.unwrap();
    file.write_all(&data).await.unwrap();
    file.shutdown().await.unwrap();
    assert!(std::fs::read(run.file("ñ/a.bin")).unwrap() == data);
    let mut file = sftp_ana.open("/ñ/a.bin").await.unwrap();
    file.seek(std::io::SeekFrom::Start(700_000)).await.unwrap();
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).await.unwrap();
    assert!(tail == data[700_000..]);
    sftp_ana.rename("/ñ/a.bin", "/b.bin").await.unwrap();
    std::fs::write(run.file("c.bin"), "c").unwrap();
    assert!(sftp_ana.rename("/b.bin", "/c.bin").await.is_err());
    let names: Vec<_> = sftp_ana.read_dir("/").await.unwrap().map(|f| f.file_name().to_string()).collect();
    assert_eq!(names, ["b.bin", "c.bin", "ñ"]);
    sftp_ana.remove_dir("/ñ").await.unwrap();

    let (_ssh, sftp_leo) = sftp(&run, "leo").await;
    assert_eq!(sftp_leo.read("/c.bin").await.unwrap(), b"c");
    assert!(sftp_leo.create("/d").await.is_err());
    assert!(sftp_leo.open_with_flags("/c.bin", OpenFlags::WRITE).await.is_err());
    assert!(sftp_leo.remove_file("/c.bin").await.is_err());
    assert!(sftp_leo.read("/../../datos/usuarios.json").await.is_err());
    assert_eq!(std::fs::read(run.file("c.bin")).unwrap(), b"c");
}
