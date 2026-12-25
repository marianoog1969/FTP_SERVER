//! Ajustes del servidor. Los que solo cambian el aspecto los guarda la interfaz.

use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};

use crate::{
    error::{AppError, Result},
    store,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub ftp: bool,
    pub ftp_port: u16,
    /// No deja entrar sin cifrar por el puerto de FTP.
    pub require_tls: bool,
    /// FTPS implícito, en su propio puerto.
    pub implicit: bool,
    pub implicit_port: u16,
    pub sftp: bool,
    pub sftp_port: u16,
    /// Puertos para los datos de FTP en modo pasivo.
    pub passive_from: u16,
    pub passive_to: u16,
    /// Dirección que se anuncia a quien llega desde fuera de la red.
    pub public_ip: Option<IpAddr>,
    pub max_connections: usize,
    /// Minutos sin actividad tras los que se corta una conexión.
    pub idle_minutes: u64,
    /// Fallos de contraseña tras los que se bloquea una dirección. Cero es no bloquear.
    pub max_failures: u32,
    pub ban_minutes: u64,
    /// Certificado propio, en PEM. Si falta, se usa el que genera el programa.
    pub cert_file: Option<PathBuf>,
    pub key_file: Option<PathBuf>,
    /// Pone en marcha el servidor al abrir el programa.
    pub start_on_open: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ftp: true,
            ftp_port: 21,
            require_tls: true,
            implicit: false,
            implicit_port: 990,
            sftp: true,
            sftp_port: 22,
            passive_from: 50000,
            passive_to: 50100,
            public_ip: None,
            max_connections: 50,
            idle_minutes: 10,
            max_failures: 5,
            ban_minutes: 15,
            cert_file: None,
            key_file: None,
            start_on_open: false,
        }
    }
}

impl Settings {
    pub fn check(&self) -> Result<()> {
        let fail = |text: &str| Err(AppError::other(text));
        if !self.ftp && !self.implicit && !self.sftp {
            return fail("Activa al menos un protocolo.");
        }
        let mut ports: Vec<u16> = Vec::new();
        for (on, port) in [(self.ftp, self.ftp_port), (self.implicit, self.implicit_port), (self.sftp, self.sftp_port)] {
            if !on {
                continue;
            }
            if port == 0 {
                return fail("Los puertos van del 1 al 65535.");
            }
            if ports.contains(&port) {
                return fail("Cada protocolo necesita un puerto distinto.");
            }
            ports.push(port);
        }
        if self.passive_from == 0 || self.passive_from > self.passive_to {
            return fail("El primer puerto de datos no puede ser mayor que el último.");
        }
        if ports.iter().any(|p| (self.passive_from..=self.passive_to).contains(p)) {
            return fail("Los puertos de datos no pueden incluir el de un protocolo.");
        }
        if self.max_connections == 0 || self.idle_minutes == 0 {
            return fail("Las conexiones y los minutos sin actividad tienen que ser al menos 1.");
        }
        if self.cert_file.is_some() != self.key_file.is_some() {
            return fail("Un certificado propio necesita los dos archivos: el certificado y su clave.");
        }
        Ok(())
    }
}

pub struct SettingsStore {
    path: PathBuf,
    current: Mutex<Arc<Settings>>,
}

impl SettingsStore {
    pub fn open(path: PathBuf) -> Self {
        let current: Settings = store::load(&path).unwrap_or_default();
        Self { path, current: Mutex::new(Arc::new(current)) }
    }

    pub fn get(&self) -> Arc<Settings> {
        self.current.lock().unwrap().clone()
    }

    pub fn set(&self, settings: Settings) -> Result<()> {
        settings.check()?;
        store::save(&self.path, &settings)?;
        *self.current.lock().unwrap() = Arc::new(settings);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_settings_that_cannot_work() {
        let good = Settings::default();
        assert!(good.check().is_ok());
        assert!(Settings { ftp: false, sftp: false, ..good.clone() }.check().is_err());
        assert!(Settings { sftp_port: 21, ..good.clone() }.check().is_err());
        assert!(Settings { sftp: false, sftp_port: 21, ..good.clone() }.check().is_ok());
        assert!(Settings { passive_from: 10, passive_to: 100, ..good.clone() }.check().is_err());
        assert!(Settings { passive_from: 60000, ..good.clone() }.check().is_err());
        assert!(Settings { cert_file: Some("a.pem".into()), ..good }.check().is_err());
    }
}
