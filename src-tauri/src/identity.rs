//! Certificado de FTPS y clave de SFTP: con ellos los clientes reconocen al servidor.

use std::{path::Path, sync::Arc};

use russh::keys::{ssh_key::LineEnding, HashAlg, PrivateKey};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ServerConfig,
};
use sha2::{Digest, Sha256};

use crate::{
    error::{local_error, AppError, Result},
    settings::Settings,
    users::random,
};

const CERT: &str = "certificado.pem";
const KEY: &str = "certificado-clave.pem";
const HOST_KEY: &str = "clave-sftp";

/// Las claves privadas no las lee nadie más. En Windows ya lo asegura la carpeta de datos del usuario.
fn write_secret(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| local_error(dir, e))?;
    }
    let mut options = std::fs::File::options();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path).map_err(|e| local_error(path, e))?;
    std::io::Write::write_all(&mut file, text.as_bytes()).map_err(|e| local_error(path, e))
}

/// Válido diez años y sin más datos que el nombre: los clientes lo aceptan por su huella.
fn create_certificate(dir: &Path) -> Result<()> {
    let failed = |e: rcgen::Error| AppError::other(format!("No se ha podido crear el certificado: {e}"));
    let key = rcgen::KeyPair::generate().map_err(failed)?;
    let mut params = rcgen::CertificateParams::new(vec!["servidor-ftp".into()]).map_err(failed)?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(rcgen::DnType::CommonName, "Servidor FTP");
    let year = i32::from(jiff::ZonedDateTime::now().year());
    params.not_before = rcgen::date_time_ymd(year, 1, 1);
    params.not_after = rcgen::date_time_ymd(year + 10, 12, 31);
    let cert = params.self_signed(&key).map_err(failed)?;
    write_secret(&dir.join(KEY), &key.serialize_pem())?;
    write_secret(&dir.join(CERT), &cert.pem())
}

/// La misma forma en la que el cliente enseña la huella al conectar.
fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

fn read_certificate(dir: &Path, settings: &Settings) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let (cert, key) = match (&settings.cert_file, &settings.key_file) {
        (Some(cert), Some(key)) => (cert.clone(), key.clone()),
        _ => {
            if !dir.join(CERT).exists() || !dir.join(KEY).exists() {
                create_certificate(dir)?;
            }
            (dir.join(CERT), dir.join(KEY))
        }
    };
    let bad = |path: &Path, what: &str| AppError::other(format!("{} no contiene {what} en formato PEM.", path.display()));
    let text = std::fs::read(&cert).map_err(|e| local_error(&cert, e))?;
    let chain: Vec<_> =
        CertificateDer::pem_slice_iter(&text).collect::<std::result::Result<_, _>>().map_err(|_| bad(&cert, "un certificado"))?;
    if chain.is_empty() {
        return Err(bad(&cert, "un certificado"));
    }
    let text = std::fs::read(&key).map_err(|e| local_error(&key, e))?;
    let key = PrivateKeyDer::from_pem_slice(&text).map_err(|_| bad(&key, "una clave privada sin contraseña"))?;
    Ok((chain, key))
}

/// Configuración TLS y huella del certificado.
#[allow(deprecated)] // `ring`, como en el cliente: no necesita más herramientas para compilar.
pub fn tls(dir: &Path, settings: &Settings) -> Result<(Arc<ServerConfig>, String)> {
    let (chain, key) = read_certificate(dir, settings)?;
    let print = fingerprint(&chain[0]);
    let config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .and_then(|b| b.with_no_client_auth().with_single_cert(chain, key))
        .map_err(|e| AppError::other(format!("No se puede usar el certificado: {e}")))?;
    Ok((Arc::new(config), print))
}

/// Clave del servidor SFTP y su huella. Se crea la primera vez.
pub fn host_key(dir: &Path) -> Result<(PrivateKey, String)> {
    let path = dir.join(HOST_KEY);
    let key = if path.exists() {
        // Si está dañada no se cambia por otra: los clientes creerían que alguien suplanta al servidor.
        PrivateKey::read_openssh_file(&path)
            .map_err(|e| AppError::other(format!("No se puede usar {}: {e}", path.display())))?
    } else {
        let seed = random::<32>()?;
        let pair = russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed);
        let key = PrivateKey::from(pair);
        let text = key.to_openssh(LineEnding::LF).map_err(|e| AppError::other(e.to_string()))?;
        write_secret(&path, &text)?;
        key
    };
    let print = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    Ok((key, print))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::default();
        let first = (tls(dir.path(), &settings).unwrap().1, host_key(dir.path()).unwrap().1);
        let again = (tls(dir.path(), &settings).unwrap().1, host_key(dir.path()).unwrap().1);
        assert_eq!(first, again);
        assert!(first.1.starts_with("SHA256:"));
        let mine = Settings {
            cert_file: Some(dir.path().join(KEY)),
            key_file: Some(dir.path().join(KEY)),
            ..settings
        };
        assert!(tls(dir.path(), &mine).unwrap_err().message.contains("un certificado"));
        std::fs::write(dir.path().join(HOST_KEY), "roto").unwrap();
        assert!(host_key(dir.path()).is_err());
    }
}
