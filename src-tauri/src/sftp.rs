//! SFTP versión 3 sobre SSH. No hay consola ni túneles: solo archivos.

use std::{
    borrow::Cow,
    collections::HashMap,
    io::{self, SeekFrom},
    sync::Arc,
    time::Duration,
};

use russh::{
    keys::PrivateKey,
    server::{Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Session as Ssh, VerifiedPublicKey},
    Channel, ChannelId, MethodKind, MethodSet, SshId,
};
use russh_sftp::{
    protocol::{
        Attrs, Data, File as Named, FileAttributes, FileMode, Handle, Name, OpenFlags, Packet, SftpHandle, SftpString, Status,
        StatusCode, Version,
    },
    server::StatusReply,
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::TcpStream,
};

use crate::{
    hub::{Direction, Level, Session, TransferGuard},
    server::{Refusal, Shared, LOGIN_TIMEOUT},
    users::{Rights, User},
    vfs::{absolute, mode, modified, FsError, Item, Vfs, Write},
};

/// Archivos y carpetas que puede tener abiertos a la vez una conexión.
const MAX_HANDLES: usize = 256;
/// Lo más que se lee de una vez; los clientes piden 32 KB y algunos hasta 255.
const MAX_READ: u32 = 255 << 10;
const RENAME_REPLACING: &str = "posix-rename@openssh.com";

pub fn config(key: PrivateKey) -> russh::server::Config {
    let mut config = russh::server::Config::default();
    config.server_id = SshId::Standard(Cow::Borrowed("SSH-2.0-ServidorFTP"));
    config.methods = MethodSet::from(&[MethodKind::PublicKey, MethodKind::Password][..]);
    config.auth_rejection_time = Duration::from_secs(1);
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.max_auth_attempts = 6;
    config.keys = vec![key];
    config.max_channels = 10;
    // Quien está inactivo lo decide `serve`: aquí contaría como actividad que el cliente siga vivo.
    config.inactivity_timeout = None;
    config.keepalive_interval = Some(Duration::from_secs(30));
    config.nodelay = true;
    config
}

pub async fn serve(stream: TcpStream, session: Arc<Session>, shared: Arc<Shared>, config: Arc<russh::server::Config>) {
    let account = Arc::new(std::sync::Mutex::new(None));
    let handler =
        Connection { shared: shared.clone(), session: session.clone(), account: account.clone(), channels: HashMap::new() };
    let Ok(Ok((_, running))) = tokio::time::timeout(LOGIN_TIMEOUT, russh::server::start_stream(config, stream, handler)).await
    else {
        return;
    };
    let idle = Duration::from_secs(shared.settings.idle_minutes * 60);
    let watch = async {
        tokio::time::sleep(LOGIN_TIMEOUT).await;
        while account.lock().unwrap().is_some() && (session.idle() < idle || session.is_busy()) {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    };
    tokio::select! {
        _ = running => {}
        _ = watch => {}
    }
}

struct Connection {
    shared: Arc<Shared>,
    session: Arc<Session>,
    account: Arc<std::sync::Mutex<Option<Arc<Vfs>>>>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl Connection {
    fn enter(&self, admitted: Result<(Arc<User>, Vfs), Refusal>) -> Auth {
        match admitted {
            Ok((_, vfs)) => {
                *self.account.lock().unwrap() = Some(Arc::new(vfs));
                Auth::Accept
            }
            Err(_) => Auth::reject(),
        }
    }
}

impl russh::server::Handler for Connection {
    type Error = russh::Error;

    async fn auth_password(&mut self, name: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(self.enter(self.shared.check_password(&self.session, name, password).await))
    }

    /// Los clientes prueban todas sus claves: que una no valga no cuenta como intento fallido.
    async fn auth_publickey_offered(&mut self, name: &str, offer: PublicKeyOffer<'_>) -> Result<Auth, Self::Error> {
        let known = self.shared.users.find(name).is_some_and(|u| u.accepts_key(offer.public_key));
        Ok(if known { Auth::Accept } else { Auth::reject() })
    }

    async fn auth_publickey(&mut self, name: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        match self.shared.users.find(name).filter(|u| u.accepts_key(key.public_key)) {
            Some(user) => Ok(self.enter(self.shared.admit(&self.session, user).await)),
            None => Ok(Auth::reject()),
        }
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: ChannelOpenHandle, _: &mut Ssh) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_close(&mut self, channel: ChannelId, _: &mut Ssh) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        Ok(())
    }

    async fn channel_eof(&mut self, channel: ChannelId, ssh: &mut Ssh) -> Result<(), Self::Error> {
        ssh.close(channel)?;
        Ok(())
    }

    async fn subsystem_request(&mut self, id: ChannelId, name: &str, ssh: &mut Ssh) -> Result<(), Self::Error> {
        let vfs = self.account.lock().unwrap().clone();
        match (vfs, self.channels.remove(&id)) {
            (Some(vfs), Some(channel)) if name == "sftp" => {
                ssh.channel_success(id)?;
                let files = Files { vfs, session: self.session.clone(), open: HashMap::new(), next: 0 };
                russh_sftp::server::run(channel.into_stream(), files).await;
            }
            _ => ssh.channel_failure(id)?,
        }
        Ok(())
    }

    async fn shell_request(&mut self, id: ChannelId, ssh: &mut Ssh) -> Result<(), Self::Error> {
        self.session.log(Level::Info, "ha pedido una consola: solo se ofrece SFTP");
        ssh.channel_failure(id)
    }

    async fn exec_request(&mut self, id: ChannelId, _: &[u8], ssh: &mut Ssh) -> Result<(), Self::Error> {
        self.session.log(Level::Info, "ha pedido ejecutar una orden: solo se ofrece SFTP");
        ssh.channel_failure(id)
    }
}

enum Open {
    File(OpenFile),
    /// Lo que falta por enseñar de una carpeta.
    Dir(std::vec::IntoIter<Item>),
}

struct OpenFile {
    file: tokio::fs::File,
    path: String,
    /// Dónde está el archivo ahora, para no moverse si ya se está en el sitio.
    position: u64,
    append: bool,
    size: u64,
    /// Empieza con la primera lectura o escritura: abrir un archivo no es copiarlo.
    transfer: Option<TransferGuard>,
    failed: Option<String>,
}

struct Files {
    vfs: Arc<Vfs>,
    session: Arc<Session>,
    open: HashMap<u32, Open>,
    next: u32,
}

impl From<FsError> for StatusReply {
    fn from(e: FsError) -> Self {
        let code = match e {
            FsError::NotFound => StatusCode::NoSuchFile,
            FsError::Denied(_) => StatusCode::PermissionDenied,
            _ => StatusCode::Failure,
        };
        code.with_message(e.to_string())
    }
}

type Reply<T> = Result<T, StatusReply>;

fn ok(id: u32) -> Status {
    Status { id, status_code: StatusCode::Ok, error_message: "Ok".into(), language_tag: "es".into() }
}

fn text(path: SftpString) -> Reply<String> {
    path.into_string().map_err(|_| StatusCode::Failure.with_message("El nombre no es UTF-8"))
}

fn attributes(meta: &std::fs::Metadata, rights: Rights) -> FileAttributes {
    let seconds = (modified(meta) / 1000).clamp(0, i64::from(u32::MAX)) as u32;
    let mut attrs = FileAttributes {
        size: Some(meta.len()),
        permissions: Some(mode(meta, rights)),
        atime: Some(seconds),
        mtime: Some(seconds),
        ..Default::default()
    };
    attrs.set_type(if meta.is_dir() { FileMode::DIR } else { FileMode::REG });
    attrs
}

/// Como `attributes`, pero de un enlace dice que lo es.
fn describe(item: &Item, rights: Rights) -> FileAttributes {
    let mut attrs = attributes(&item.meta, rights);
    if item.link.is_some() {
        attrs.set_type(FileMode::LNK);
    }
    attrs
}

impl Files {
    fn path(&self, path: SftpString) -> Reply<String> {
        Ok(absolute("/", &text(path)?))
    }

    async fn disk<T: Send + 'static>(&self, work: impl FnOnce(&Vfs) -> Result<T, FsError> + Send + 'static) -> Reply<T> {
        let vfs = self.vfs.clone();
        let result = tokio::task::spawn_blocking(move || work(&vfs)).await;
        Ok(result.unwrap_or_else(|e| Err(FsError::Other(io::Error::other(e))))?)
    }

    fn insert(&mut self, id: u32, open: Open) -> Reply<Handle> {
        if self.open.len() >= MAX_HANDLES {
            return Err(StatusCode::Failure.with_message("Hay demasiados archivos abiertos"));
        }
        self.next = self.next.wrapping_add(1);
        self.open.insert(self.next, open);
        Ok(Handle { id, handle: self.next.to_be_bytes().to_vec().into() })
    }

    fn file(&mut self, handle: &SftpHandle) -> Reply<&mut OpenFile> {
        match key(handle).and_then(|k| self.open.get_mut(&k)) {
            Some(Open::File(file)) => Ok(file),
            _ => Err(StatusCode::Failure.with_message("Ese archivo no está abierto")),
        }
    }

    async fn change(&self, path: String, attrs: FileAttributes) -> Reply<()> {
        self.disk(move |vfs| {
            if let Some(size) = attrs.size {
                vfs.set_len(&path, size)?;
            }
            // Los permisos de Unix y el propietario no existen en Windows: se aceptan sin hacer nada.
            match attrs.mtime {
                Some(seconds) => vfs.set_modified(&path, i64::from(seconds) * 1000),
                None => vfs.stat(&path).map(|_| ()),
            }
        })
        .await
    }

    async fn rename_path(&self, from: String, to: String, replace: bool) -> Reply<()> {
        let (a, b) = (from.clone(), to.clone());
        self.disk(move |vfs| vfs.rename(&a, &b, replace)).await?;
        self.session.log(Level::Info, format!("ha cambiado {from} por {to}"));
        Ok(())
    }
}

fn key(handle: &SftpHandle) -> Option<u32> {
    Some(u32::from_be_bytes(handle.as_bytes().try_into().ok()?))
}

fn failure(e: io::Error) -> StatusReply {
    FsError::from(e).into()
}

/// Los dos textos de una petición extendida, cada uno con su longitud delante.
fn two_texts(data: &[u8]) -> Option<(String, String)> {
    fn one(data: &[u8]) -> Option<(String, &[u8])> {
        let (size, rest) = data.split_first_chunk::<4>()?;
        let (text, rest) = rest.split_at_checked(u32::from_be_bytes(*size) as usize)?;
        Some((String::from_utf8(text.to_vec()).ok()?, rest))
    }
    let (first, rest) = one(data)?;
    let (second, _) = one(rest)?;
    Some((first, second))
}

impl russh_sftp::server::Handler for Files {
    type Error = StatusReply;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported.into()
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Reply<Version> {
        let mut version = Version::new();
        version.extensions.insert(RENAME_REPLACING.into(), "1".into());
        Ok(version)
    }

    async fn open(&mut self, id: u32, path: SftpString, flags: OpenFlags, _: FileAttributes) -> Reply<Handle> {
        self.session.touch();
        let path = self.path(path)?;
        let target = path.clone();
        let has = |flag| flags.contains(flag);
        let append = has(OpenFlags::APPEND);
        let (file, size) = if has(OpenFlags::WRITE) || append {
            let how = match () {
                _ if has(OpenFlags::CREATE) && has(OpenFlags::EXCLUDE) => Write::New,
                _ if has(OpenFlags::TRUNCATE) => Write::Replace,
                _ if append => Write::Append,
                _ => Write::Keep,
            };
            let (create, read) = (has(OpenFlags::CREATE), has(OpenFlags::READ));
            self.disk(move |vfs| {
                let file = vfs.write(&target, how, create, read)?;
                let size = file.metadata()?.len();
                Ok((file, size))
            })
            .await?
        } else {
            self.disk(move |vfs| vfs.read(&target, 0)).await?
        };
        self.insert(
            id,
            Open::File(OpenFile {
                file: tokio::fs::File::from_std(file),
                path,
                position: if append { size } else { 0 },
                append,
                size,
                transfer: None,
                failed: None,
            }),
        )
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Reply<Status> {
        self.session.touch();
        let open = key(&handle).and_then(|k| self.open.remove(&k));
        let Some(open) = open else { return Err(StatusCode::Failure.with_message("No estaba abierto")) };
        if let Open::File(mut open) = open {
            // Lo último que se escribió puede fallar aquí, y el cliente tiene que saberlo.
            let result = open.file.flush().await;
            let error = open.failed.take().or(result.as_ref().err().map(|e| e.to_string()));
            if let Some(transfer) = open.transfer.take() {
                transfer.finish(error);
            }
            result.map_err(failure)?;
        }
        Ok(ok(id))
    }

    async fn read(&mut self, id: u32, handle: SftpHandle, offset: u64, len: u32) -> Reply<Data> {
        let session = self.session.clone();
        let open = self.file(&handle)?;
        if open.position != offset {
            open.file.seek(SeekFrom::Start(offset)).await.map_err(failure)?;
            open.position = offset;
        }
        let mut data = vec![0u8; len.min(MAX_READ) as usize];
        let mut filled = 0;
        while filled < data.len() {
            match open.file.read(&mut data[filled..]).await.map_err(failure)? {
                0 => break,
                read => filled += read,
            }
        }
        data.truncate(filled);
        open.position += filled as u64;
        if filled == 0 {
            return Err(StatusCode::Eof.into());
        }
        let (path, size) = (&open.path, open.size);
        open.transfer.get_or_insert_with(|| session.start(Direction::Download, path, offset, Some(size))).add(filled as u64);
        session.touch();
        Ok(Data { id, data })
    }

    async fn write(&mut self, id: u32, handle: SftpHandle, offset: u64, data: Vec<u8>) -> Reply<Status> {
        let session = self.session.clone();
        let open = self.file(&handle)?;
        // Al añadir se escribe siempre al final, diga lo que diga el cliente.
        let offset = if open.append { open.position } else { offset };
        let path = &open.path;
        let transfer = open.transfer.get_or_insert_with(|| session.start(Direction::Upload, path, offset, None));
        let write = async {
            if open.position != offset {
                open.file.seek(SeekFrom::Start(offset)).await?;
            }
            open.file.write_all(&data).await
        };
        if let Err(e) = write.await {
            open.failed = Some(e.to_string());
            return Err(failure(e));
        }
        open.position = offset + data.len() as u64;
        transfer.add(data.len() as u64);
        session.touch();
        Ok(ok(id))
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Reply<Attrs> {
        let path = self.path(path)?;
        let item = self.disk(move |vfs| vfs.item(&path)).await?;
        Ok(Attrs { id, attrs: describe(&item, self.vfs.rights) })
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Reply<Attrs> {
        let path = self.path(path)?;
        let meta = self.disk(move |vfs| vfs.stat(&path)).await?;
        Ok(Attrs { id, attrs: attributes(&meta, self.vfs.rights) })
    }

    async fn readlink(&mut self, id: u32, path: SftpString) -> Reply<Name> {
        let path = self.path(path)?;
        let target = self.disk(move |vfs| vfs.item(&path)).await?.link;
        let target = target.ok_or_else(|| StatusCode::Failure.with_message("No es un enlace"))?;
        Ok(Name { id, files: vec![Named::dummy(target)] })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Reply<Attrs> {
        let rights = self.vfs.rights;
        let open = self.file(&handle)?;
        open.file.flush().await.map_err(failure)?;
        let meta = open.file.metadata().await.map_err(failure)?;
        Ok(Attrs { id, attrs: attributes(&meta, rights) })
    }

    async fn setstat(&mut self, id: u32, path: SftpString, attrs: FileAttributes) -> Reply<Status> {
        let path = self.path(path)?;
        self.change(path, attrs).await?;
        Ok(ok(id))
    }

    async fn fsetstat(&mut self, id: u32, handle: SftpHandle, attrs: FileAttributes) -> Reply<Status> {
        let open = self.file(&handle)?;
        open.file.flush().await.map_err(failure)?;
        let path = open.path.clone();
        self.change(path, attrs).await?;
        Ok(ok(id))
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Reply<Handle> {
        self.session.touch();
        let path = self.path(path)?;
        let items = self.disk(move |vfs| vfs.list(&path)).await?;
        self.insert(id, Open::Dir(items.into_iter()))
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Reply<Name> {
        let rights = self.vfs.rights;
        let Some(Open::Dir(items)) = key(&handle).and_then(|k| self.open.get_mut(&k)) else {
            return Err(StatusCode::Failure.with_message("Esa carpeta no está abierta"));
        };
        let files: Vec<_> = items.take(100).map(|i| {
            let attrs = describe(&i, rights);
            Named::new(i.name, attrs)
        }).collect();
        if files.is_empty() {
            return Err(StatusCode::Eof.into());
        }
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, path: SftpString) -> Reply<Status> {
        let path = self.path(path)?;
        let target = path.clone();
        self.disk(move |vfs| vfs.remove_file(&target)).await?;
        self.session.log(Level::Info, format!("ha borrado {path}"));
        Ok(ok(id))
    }

    async fn mkdir(&mut self, id: u32, path: SftpString, _: FileAttributes) -> Reply<Status> {
        let path = self.path(path)?;
        let target = path.clone();
        self.disk(move |vfs| vfs.make_dir(&target)).await?;
        self.session.log(Level::Info, format!("ha creado la carpeta {path}"));
        Ok(ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Reply<Status> {
        let path = self.path(path)?;
        let target = path.clone();
        self.disk(move |vfs| vfs.remove_dir(&target)).await?;
        self.session.log(Level::Info, format!("ha borrado la carpeta {path}"));
        Ok(ok(id))
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Reply<Name> {
        Ok(Name { id, files: vec![Named::dummy(self.path(path)?)] })
    }

    async fn rename(&mut self, id: u32, from: SftpString, to: SftpString) -> Reply<Status> {
        self.rename_path(self.path(from)?, self.path(to)?, false).await?;
        Ok(ok(id))
    }

    async fn extended(&mut self, id: u32, request: String, data: Vec<u8>) -> Reply<Packet> {
        if request != RENAME_REPLACING {
            return Err(self.unimplemented());
        }
        let (from, to) = two_texts(&data).ok_or(StatusCode::BadMessage)?;
        self.rename_path(absolute("/", &from), absolute("/", &to), true).await?;
        Ok(Packet::Status(ok(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_two_names_of_a_rename() {
        let data = [&[0, 0, 0, 2][..], b"/a", &[0, 0, 0, 3], b"/bc"].concat();
        assert_eq!(two_texts(&data), Some(("/a".into(), "/bc".into())));
        assert_eq!(two_texts(&data[..9]), None);
        assert_eq!(two_texts(&[255; 8]), None);
    }
}
