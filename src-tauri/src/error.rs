//! Error único de la aplicación. Se serializa tal cual hacia la interfaz.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct AppError {
    pub message: String,
}

pub type Result<T> = std::result::Result<T, AppError>;

impl AppError {
    pub fn other(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AppError {}

/// Errores del disco de este equipo.
pub fn local_error(path: &std::path::Path, error: std::io::Error) -> AppError {
    use std::io::ErrorKind::*;
    let path = path.display();
    AppError::other(match error.kind() {
        NotFound => format!("No existe {path}."),
        PermissionDenied => format!("Windows no permite acceder a {path}."),
        StorageFull => format!("No queda espacio en el disco para {path}."),
        _ => format!("{path}: {error}"),
    })
}
