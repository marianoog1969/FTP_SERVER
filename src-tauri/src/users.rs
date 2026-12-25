//! Usuarios del servidor: su contraseña, su carpeta y lo que pueden hacer en ella.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::rand::{SecureRandom, SystemRandom};
use russh::keys::PublicKey;
use serde::{Deserialize, Serialize};

use crate::{
    error::{AppError, Result},
    store,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rights {
    /// Bajar archivos. Ver los nombres se puede siempre.
    pub download: bool,
    /// Subir y reemplazar archivos, y crear carpetas.
    pub upload: bool,
    /// Borrar y cambiar de nombre.
    pub delete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub note: String,
    pub enabled: bool,
    pub folder: PathBuf,
    pub rights: Rights,
    /// Claves públicas SSH con las que puede entrar por SFTP, una por línea.
    #[serde(default)]
    pub keys: String,
    /// La contraseña no se guarda, solo su huella con Argon2id.
    #[serde(default)]
    password: Option<Hash>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Hash {
    salt: String,
    hash: String,
}

/// Lo que ve la interfaz: todo menos la huella de la contraseña.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserView {
    pub id: String,
    pub name: String,
    pub note: String,
    pub enabled: bool,
    pub folder: PathBuf,
    pub rights: Rights,
    pub keys: String,
    #[serde(default)]
    pub has_password: bool,
    /// La carpeta existe ahora mismo.
    #[serde(default)]
    pub folder_ok: bool,
}

/// 19 MB y dos pasadas, lo que recomienda OWASP: se calcula en cada entrada.
fn derive(password: &str, salt: &[u8]) -> [u8; 32] {
    let params = Params::new(19 << 10, 2, 1, Some(32)).expect("son valores válidos");
    let mut hash = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut hash)
        .expect("la sal y la salida miden lo que deben");
    hash
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| AppError::other("Windows no ha podido generar números al azar."))?;
    Ok(bytes)
}

impl Hash {
    fn new(password: &str) -> Result<Self> {
        let salt = random::<16>()?;
        Ok(Self { salt: STANDARD.encode(salt), hash: STANDARD.encode(derive(password, &salt)) })
    }

    fn matches(&self, password: &str) -> bool {
        let (Ok(salt), Ok(hash)) = (STANDARD.decode(&self.salt), STANDARD.decode(&self.hash)) else { return false };
        if salt.len() < 8 {
            return false;
        }
        // En tiempo constante: lo que se tarda no dice cuánto se ha acertado.
        let found = derive(password, &salt);
        found.len() == hash.len() && found.iter().zip(&hash).fold(0, |all, (a, b)| all | (a ^ b)) == 0
    }
}

fn parse_keys(text: &str) -> impl Iterator<Item = std::result::Result<PublicKey, &str>> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| PublicKey::from_openssh(l).map_err(|_| l))
}

impl User {
    pub fn accepts_key(&self, offered: &PublicKey) -> bool {
        parse_keys(&self.keys).flatten().any(|k| k.key_data() == offered.key_data())
    }

    fn view(&self) -> UserView {
        UserView {
            id: self.id.clone(),
            name: self.name.clone(),
            note: self.note.clone(),
            enabled: self.enabled,
            folder: self.folder.clone(),
            rights: self.rights,
            keys: self.keys.clone(),
            has_password: self.password.is_some(),
            folder_ok: self.folder.is_dir(),
        }
    }
}

pub struct Users {
    path: PathBuf,
    all: Mutex<Vec<Arc<User>>>,
}

impl Users {
    pub fn open(path: PathBuf) -> Self {
        let all: Vec<User> = store::load(&path).unwrap_or_default();
        Self { path, all: Mutex::new(all.into_iter().map(Arc::new).collect()) }
    }

    pub fn list(&self) -> Vec<UserView> {
        // Mirar si existe una carpeta de red puede tardar: no con el cerrojo puesto.
        let all = self.all.lock().unwrap().clone();
        all.iter().map(|u| u.view()).collect()
    }

    /// Un usuario activo, por su nombre. Como en Windows, no distingue mayúsculas.
    pub fn find(&self, name: &str) -> Option<Arc<User>> {
        let name = name.to_lowercase();
        self.all.lock().unwrap().iter().find(|u| u.enabled && u.name.to_lowercase() == name).cloned()
    }

    /// Tarda a propósito, también si el usuario no existe: así no se puede averiguar cuáles hay.
    pub fn check_password(&self, name: &str, password: &str) -> Option<Arc<User>> {
        let user = self.find(name);
        match user.as_ref().and_then(|u| u.password.as_ref()) {
            Some(hash) if hash.matches(password) => user,
            Some(_) => None,
            None => {
                derive(password, &[0; 16]);
                None
            }
        }
    }

    /// `password`: `None` conserva la que hay y un texto vacío la quita.
    pub fn save(&self, view: UserView, password: Option<String>) -> Result<UserView> {
        let name = view.name.trim().to_owned();
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(AppError::other("Escribe el nombre del usuario."));
        }
        if !view.folder.is_dir() {
            return Err(AppError::other(format!("No existe la carpeta {}.", view.folder.display())));
        }
        if !view.folder.is_absolute() {
            return Err(AppError::other("Escribe la ruta completa de la carpeta."));
        }
        let mut keys = 0;
        for key in parse_keys(&view.keys) {
            key.map_err(|line| {
                let start: String = line.chars().take(30).collect();
                AppError::other(format!("Esto no es una clave pública SSH: «{start}…»."))
            })?;
            keys += 1;
        }

        // Antes de tomar el cerrojo, porque tarda.
        let hash = match password.as_deref() {
            None | Some("") => None,
            Some(text) => Some(Hash::new(text)?),
        };
        let mut all = self.all.lock().unwrap();
        if all.iter().any(|u| u.id != view.id && u.name.to_lowercase() == name.to_lowercase()) {
            return Err(AppError::other(format!("Ya hay un usuario que se llama {name}.")));
        }
        let before = all.iter().position(|u| u.id == view.id);
        let kept = if password.is_none() { before.and_then(|i| all[i].password.clone()) } else { None };
        let password = hash.or(kept);
        if password.is_none() && keys == 0 {
            return Err(AppError::other("El usuario necesita una contraseña o una clave pública SSH."));
        }
        let id = match before {
            Some(_) => view.id,
            None => random::<8>()?.iter().map(|b| format!("{b:02x}")).collect(),
        };
        let (note, keys) = (view.note.trim().to_owned(), view.keys.trim().to_owned());
        let UserView { enabled, folder, rights, .. } = view;
        let user = Arc::new(User { id, name, note, enabled, folder, rights, keys, password });
        let mut next = all.clone();
        match before {
            Some(i) => next[i] = user.clone(),
            None => next.push(user.clone()),
        }
        store::save(&self.path, &next.iter().map(|u| &**u).collect::<Vec<_>>())?;
        *all = next;
        Ok(user.view())
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut all = self.all.lock().unwrap();
        let next: Vec<_> = all.iter().filter(|u| u.id != id).cloned().collect();
        store::save(&self.path, &next.iter().map(|u| &**u).collect::<Vec<_>>())?;
        *all = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_passwords_only_as_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("usuarios.json");
        let users = Users::open(file.clone());
        let view = UserView {
            id: String::new(),
            name: " Ana ".into(),
            note: String::new(),
            enabled: true,
            folder: dir.path().into(),
            rights: Rights { download: true, upload: true, delete: false },
            keys: String::new(),
            has_password: false,
            folder_ok: false,
        };
        assert!(users.save(view.clone(), None).is_err(), "sin contraseña ni clave");
        let ana = users.save(view.clone(), Some("clave-ñ-1".into())).unwrap();
        assert_eq!(ana.name, "Ana");
        assert!(users.save(UserView { name: "ANA".into(), ..view.clone() }, Some("x".into())).is_err());
        assert!(!std::fs::read_to_string(&file).unwrap().contains("clave-ñ-1"));

        let users = Users::open(file);
        assert!(users.check_password("ana", "clave-ñ-1").is_some());
        assert!(users.check_password("ana", "clave-ñ-2").is_none());
        assert!(users.check_password("eva", "clave-ñ-1").is_none());
        // Guardar sin escribir contraseña conserva la que había.
        users.save(UserView { enabled: false, ..ana.clone() }, None).unwrap();
        assert!(users.check_password("ana", "clave-ñ-1").is_none(), "desactivada");
        users.save(ana.clone(), None).unwrap();
        assert!(users.check_password("ana", "clave-ñ-1").is_some());
        assert!(users.save(UserView { keys: "no es una clave".into(), ..ana.clone() }, None).is_err());
        users.delete(&ana.id).unwrap();
        assert!(users.list().is_empty());
    }
}
