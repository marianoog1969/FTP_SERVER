//! La carpeta de un usuario vista desde fuera, con rutas como `/facturas/enero.pdf`.
//!
//! Aquí se decide todo lo que protege el disco: ninguna ruta sale de la carpeta, tampoco a través de
//! un enlace, y cada operación comprueba los permisos. FTP y SFTP pasan los dos por aquí.

use std::{
    fs::{self, File, Metadata},
    io::{self, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::users::Rights;

#[derive(Debug)]
pub enum FsError {
    NotFound,
    /// El usuario no tiene permiso, o Windows no lo da.
    Denied(&'static str),
    Exists,
    NotEmpty,
    BadName,
    /// Lo que ya hay no llega hasta el punto en el que se quiere continuar.
    BadOffset,
    Full,
    Other(io::Error),
}

pub type Result<T> = std::result::Result<T, FsError>;

impl From<io::Error> for FsError {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind::*;
        match e.kind() {
            NotFound | NotADirectory => Self::NotFound,
            PermissionDenied | ReadOnlyFilesystem => Self::Denied("Windows no lo permite"),
            AlreadyExists => Self::Exists,
            DirectoryNotEmpty => Self::NotEmpty,
            InvalidFilename => Self::BadName,
            StorageFull | QuotaExceeded => Self::Full,
            _ => Self::Other(e),
        }
    }
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("No existe"),
            Self::Denied(why) => f.write_str(why),
            Self::Exists => f.write_str("Ya existe"),
            Self::NotEmpty => f.write_str("La carpeta no está vacía"),
            Self::BadName => f.write_str("Windows no admite ese nombre"),
            Self::BadOffset => f.write_str("No se puede continuar desde ese punto"),
            Self::Full => f.write_str("No queda espacio en el disco"),
            Self::Other(e) => write!(f, "{e}"),
        }
    }
}

const OUTSIDE: FsError = FsError::Denied("Está fuera de la carpeta del usuario");
const NO_DOWNLOAD: FsError = FsError::Denied("Este usuario no puede bajar archivos");
const NO_UPLOAD: FsError = FsError::Denied("Este usuario no puede subir archivos");
const NO_DELETE: FsError = FsError::Denied("Este usuario no puede borrar ni cambiar nombres");

/// Nombres que Windows interpreta de otra forma: flujos ocultos (`a:b`), dispositivos (`NUL`) o
/// terminaciones que quita sin avisar (`a.`).
fn valid_name(name: &str, windows: bool) -> bool {
    if name.is_empty() || name.contains(['/', '\0']) || name.chars().any(char::is_control) {
        return false;
    }
    if !windows {
        return true;
    }
    if name.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) || name.ends_with(['.', ' ']) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            let mut n = n.chars();
            matches!((n.next(), n.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
    };
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") && !numbered("COM") && !numbered("LPT")
}

/// Ruta completa y limpia, sin `.` ni `..`. Subir más allá de la raíz se queda en la raíz.
pub fn absolute(cwd: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let base = if path.starts_with('/') { "" } else { cwd };
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    format!("/{}", parts.join("/"))
}

pub fn millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_millis() as i64,
        Err(before) => -(before.duration().as_millis() as i64),
    }
}

pub fn modified(meta: &Metadata) -> i64 {
    meta.modified().map(millis).unwrap_or(0)
}

/// Permisos al estilo de Unix, según lo que puede hacer el usuario. En Windows no hay otros que enseñar.
pub fn mode(meta: &Metadata, rights: Rights) -> u32 {
    match (meta.is_dir(), rights.upload || rights.delete) {
        (true, true) => 0o755,
        (true, false) => 0o555,
        (false, true) => 0o644,
        (false, false) => 0o444,
    }
}

pub struct Item {
    pub name: String,
    /// De aquello a lo que lleva, si es un enlace.
    pub meta: Metadata,
    /// Ruta a la que apunta. Hay que decir que es un enlace: si no, al borrar una carpeta entera el
    /// cliente entraría por él y borraría también lo de la otra.
    pub link: Option<String>,
}

/// Cómo se abre un archivo para escribir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    /// Desde cero, reemplazando lo que haya.
    Replace,
    /// Sigue a partir de este byte y descarta lo que hubiera después.
    From(u64),
    /// Al final de lo que haya.
    Append,
    /// Sin tocar lo que haya: quien escribe dice en qué posición.
    Keep,
    /// Solo si no existe.
    New,
}

pub struct Vfs {
    root: PathBuf,
    pub rights: Rights,
}

impl Vfs {
    pub fn new(folder: &Path, rights: Rights) -> Result<Self> {
        let root = folder.canonicalize()?;
        if !root.is_dir() {
            return Err(FsError::NotFound);
        }
        Ok(Self { root, rights })
    }

    fn join(&self, path: &str) -> Result<PathBuf> {
        let mut real = self.root.clone();
        for name in path.split('/').filter(|p| !p.is_empty()) {
            if matches!(name, "." | "..") || !valid_name(name, cfg!(windows)) {
                return Err(FsError::BadName);
            }
            real.push(name);
        }
        Ok(real)
    }

    /// Comprueba que lo que ya existe de la ruta, siguiendo los enlaces, sigue dentro de la carpeta.
    fn inside(&self, real: &Path) -> Result<()> {
        let mut existing = real;
        // `symlink_metadata` también ve los enlaces rotos, que de otro modo pasarían por inexistentes
        // y dejarían crear un archivo allí adonde apuntan.
        while fs::symlink_metadata(existing).is_err() {
            existing = match existing.parent() {
                Some(parent) if parent.starts_with(&self.root) => parent,
                _ => return Err(FsError::NotFound),
            };
        }
        match existing.canonicalize() {
            Ok(target) if target.starts_with(&self.root) => Ok(()),
            _ => Err(OUTSIDE),
        }
    }

    fn real(&self, path: &str) -> Result<PathBuf> {
        let real = self.join(path)?;
        self.inside(&real)?;
        Ok(real)
    }

    /// La propia entrada: si es un enlace, el enlace y no aquello a lo que apunta.
    fn entry(&self, path: &str) -> Result<PathBuf> {
        let real = self.join(path)?;
        if real == self.root {
            return Err(FsError::Denied("Es la carpeta principal del usuario"));
        }
        self.inside(real.parent().unwrap_or(&self.root))?;
        Ok(real)
    }

    pub fn stat(&self, path: &str) -> Result<Metadata> {
        Ok(fs::metadata(self.real(path)?)?)
    }

    fn plain(name: String, entry: &fs::DirEntry) -> Result<Item> {
        Ok(Item { name, meta: entry.metadata()?, link: None })
    }

    /// Una entrada con su nombre, diciendo si es un enlace.
    pub fn item(&self, path: &str) -> Result<Item> {
        let real = self.real(path)?;
        let link = match real != self.root && fs::symlink_metadata(&real)?.is_symlink() {
            true => {
                let target = real.canonicalize()?;
                let inside = target.strip_prefix(&self.root).map_err(|_| OUTSIDE)?;
                let parts: Vec<_> = inside.iter().map(|p| p.to_string_lossy()).collect();
                Some(format!("/{}", parts.join("/")))
            }
            false => None,
        };
        let name = path.rsplit('/').next().unwrap_or_default().to_owned();
        Ok(Item { name, meta: fs::metadata(real)?, link })
    }

    pub fn list(&self, path: &str) -> Result<Vec<Item>> {
        let mut items = Vec::new();
        for entry in fs::read_dir(self.real(path)?)? {
            let entry = entry?;
            // Lo que no se puede nombrar o leer no se enseña, en vez de estropear toda la lista.
            let Ok(name) = entry.file_name().into_string() else { continue };
            let link = entry.file_type().is_ok_and(|t| t.is_symlink());
            if let Ok(item) = if link { self.item(&absolute(path, &name)) } else { Self::plain(name, &entry) } {
                items.push(item);
            }
        }
        items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(items)
    }

    /// Devuelve también lo que ocupa.
    pub fn read(&self, path: &str, offset: u64) -> Result<(File, u64)> {
        if !self.rights.download {
            return Err(NO_DOWNLOAD);
        }
        let real = self.real(path)?;
        let meta = fs::metadata(&real)?;
        if !meta.is_file() {
            return Err(FsError::Denied("No es un archivo"));
        }
        let mut file = File::open(&real)?;
        if offset > meta.len() {
            return Err(FsError::BadOffset);
        }
        if offset > 0 {
            file.seek(SeekFrom::Start(offset))?;
        }
        Ok((file, meta.len()))
    }

    pub fn write(&self, path: &str, how: Write, create: bool, read_too: bool) -> Result<File> {
        if !self.rights.upload || (read_too && !self.rights.download) {
            return Err(NO_UPLOAD);
        }
        let real = self.real(path)?;
        if real.is_dir() {
            return Err(FsError::Denied("Es una carpeta"));
        }
        let mut options = File::options();
        options.write(true).read(read_too).create(create);
        match how {
            Write::Replace => options.truncate(true),
            Write::New => options.create_new(true),
            _ => &mut options,
        };
        let mut file = options.open(&real)?;
        match how {
            Write::From(offset) => {
                if file.metadata()?.len() < offset {
                    return Err(FsError::BadOffset);
                }
                file.set_len(offset)?;
                file.seek(SeekFrom::Start(offset))?;
            }
            Write::Append => {
                file.seek(SeekFrom::End(0))?;
            }
            _ => {}
        }
        Ok(file)
    }

    pub fn make_dir(&self, path: &str) -> Result<()> {
        if !self.rights.upload {
            return Err(NO_UPLOAD);
        }
        Ok(fs::create_dir(self.real(path)?)?)
    }

    pub fn remove_dir(&self, path: &str) -> Result<()> {
        if !self.rights.delete {
            return Err(NO_DELETE);
        }
        Ok(fs::remove_dir(self.entry(path)?)?)
    }

    pub fn remove_file(&self, path: &str) -> Result<()> {
        if !self.rights.delete {
            return Err(NO_DELETE);
        }
        let real = self.entry(path)?;
        let meta = fs::symlink_metadata(&real)?;
        if meta.is_dir() {
            return Err(FsError::Denied("Es una carpeta"));
        }
        // En Windows, un enlace a una carpeta se quita como si fuera una carpeta.
        fs::remove_file(&real).or_else(|e| if meta.is_symlink() { fs::remove_dir(&real) } else { Err(e) })?;
        Ok(())
    }

    /// Comprueba que hay algo que mover, sin moverlo todavía.
    pub fn check_rename(&self, from: &str) -> Result<()> {
        if !self.rights.delete {
            return Err(NO_DELETE);
        }
        fs::symlink_metadata(self.entry(from)?)?;
        Ok(())
    }

    pub fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        self.check_rename(from)?;
        let (from, to) = (self.entry(from)?, self.entry(to)?);
        let only_case = from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase();
        if !replace && !only_case && fs::symlink_metadata(&to).is_ok() {
            return Err(FsError::Exists);
        }
        Ok(fs::rename(from, to)?)
    }

    /// `time` en milisegundos desde 1970.
    pub fn set_modified(&self, path: &str, time: i64) -> Result<()> {
        if !self.rights.upload {
            return Err(NO_UPLOAD);
        }
        let real = self.real(path)?;
        let time = UNIX_EPOCH.checked_add(Duration::from_millis(time.max(0) as u64)).ok_or(FsError::BadOffset)?;
        if real.is_dir() {
            // Las carpetas necesitan un permiso especial en Windows y a nadie le importa su fecha.
            return Ok(());
        }
        Ok(File::options().write(true).open(real)?.set_modified(time)?)
    }

    pub fn set_len(&self, path: &str, size: u64) -> Result<()> {
        Ok(self.write(path, Write::Keep, false, false)?.set_len(size)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Rights = Rights { download: true, upload: true, delete: true };

    #[test]
    fn cleans_paths() {
        assert_eq!(absolute("/a/b", "c"), "/a/b/c");
        assert_eq!(absolute("/a/b", "/c/./d//"), "/c/d");
        assert_eq!(absolute("/a/b", "../../../../etc"), "/etc");
        assert_eq!(absolute("/", ".."), "/");
    }

    #[test]
    fn knows_names_that_windows_changes() {
        for bad in ["a:b", "NUL", "nul.txt", "com1", "COM1.log", "LPT9", "a.", "a ", "a\\b", "..\\x", "con .txt", "a\nb"] {
            assert!(!valid_name(bad, true), "{bad:?}");
        }
        for good in ["año.txt", ".oculto", "console.txt", "com10", "a b (1).pdf", "COMIDAS"] {
            assert!(valid_name(good, true), "{good:?}");
        }
    }

    #[test]
    fn respects_rights() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"hola").unwrap();
        let none = Vfs::new(dir.path(), Rights { download: false, upload: false, delete: false }).unwrap();
        assert_eq!(none.list("/").unwrap().len(), 1);
        assert!(matches!(none.read("/a.txt", 0), Err(FsError::Denied(_))));
        assert!(matches!(none.write("/b", Write::Replace, true, false), Err(FsError::Denied(_))));
        assert!(matches!(none.make_dir("/d"), Err(FsError::Denied(_))));
        assert!(matches!(none.set_modified("/a.txt", 0), Err(FsError::Denied(_))));
        assert!(matches!(none.set_len("/a.txt", 0), Err(FsError::Denied(_))));
        assert!(matches!(none.remove_file("/a.txt"), Err(FsError::Denied(_))));
        assert!(matches!(none.rename("/a.txt", "/b", true), Err(FsError::Denied(_))));
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"hola");
    }

    #[test]
    fn works_inside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let vfs = Vfs::new(dir.path(), ALL).unwrap();
        vfs.make_dir("/ñandú").unwrap();
        assert!(matches!(vfs.make_dir("/ñandú"), Err(FsError::Exists)));
        drop(vfs.write("/ñandú/a", Write::Replace, true, false).unwrap());
        assert!(matches!(vfs.write("/ñandú/a", Write::From(5), true, false), Err(FsError::BadOffset)));
        assert!(matches!(vfs.write("/nada/a", Write::Replace, true, false), Err(FsError::NotFound)));
        assert!(matches!(vfs.remove_file("/ñandú"), Err(FsError::Denied(_))));
        assert!(vfs.remove_dir("/ñandú").is_err());
        drop(vfs.write("/b", Write::Replace, true, false).unwrap());
        assert!(matches!(vfs.rename("/b", "/ñandú/a", false), Err(FsError::Exists)));
        vfs.rename("/b", "/ñandú/a", true).unwrap();
        vfs.set_modified("/ñandú/a", 1_600_000_000_000).unwrap();
        assert_eq!(modified(&vfs.stat("/ñandú/a").unwrap()), 1_600_000_000_000);
        assert!(matches!(vfs.remove_dir("/"), Err(FsError::Denied(_))));
        assert!(matches!(vfs.rename("/", "/x", true), Err(FsError::Denied(_))));
    }

    #[cfg(windows)]
    #[test]
    fn rejects_windows_tricks() {
        let dir = tempfile::tempdir().unwrap();
        let vfs = Vfs::new(dir.path(), ALL).unwrap();
        for path in ["/..\\..\\x", "/C:\\Windows\\win.ini", "/a.txt:oculto", "/NUL", "/a. "] {
            assert!(matches!(vfs.write(path, Write::Replace, true, false), Err(FsError::BadName)), "{path}");
            assert!(vfs.stat(path).is_err(), "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_do_not_lead_outside() {
        use std::os::unix::fs::symlink;
        let (dir, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(out.path().join("secreto"), b"x").unwrap();
        symlink(out.path(), dir.path().join("fuera")).unwrap();
        symlink(out.path().join("nuevo"), dir.path().join("roto")).unwrap();
        fs::create_dir(dir.path().join("dentro")).unwrap();
        symlink(dir.path().join("dentro"), dir.path().join("atajo")).unwrap();
        let vfs = Vfs::new(dir.path(), ALL).unwrap();
        let names: Vec<_> = vfs.list("/").unwrap().into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["atajo", "dentro"]);
        assert_eq!(vfs.item("/atajo").unwrap().link.as_deref(), Some("/dentro"));
        assert_eq!(vfs.item("/dentro").unwrap().link, None);
        assert!(vfs.read("/fuera/secreto", 0).is_err());
        assert!(vfs.list("/fuera").is_err());
        assert!(vfs.write("/fuera/b", Write::Replace, true, false).is_err());
        assert!(vfs.write("/roto", Write::Replace, true, false).is_err());
        assert!(vfs.remove_file("/fuera/secreto").is_err());
        assert!(vfs.rename("/dentro", "/fuera/d", true).is_err());
        assert!(!out.path().join("nuevo").exists());
        // El enlace en sí es del usuario y puede quitarlo.
        vfs.remove_file("/fuera").unwrap();
        assert!(out.path().join("secreto").exists());
        drop(vfs.write("/atajo/ok", Write::Replace, true, false).unwrap());
        assert!(dir.path().join("dentro/ok").exists());
    }
}
