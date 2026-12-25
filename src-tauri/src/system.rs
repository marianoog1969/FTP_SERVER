//! Lo que se le pide a Windows: abrir con la sesión, el cortafuegos y el Explorador.

pub use platform::{allow_firewall, open, set_startup, starts_with_windows};

/// Con esto en la línea de órdenes el programa se abre sin ventana y pone en marcha el servidor.
pub const HIDDEN: &str = "--segundo-plano";

#[cfg(windows)]
mod platform {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, path::Path, ptr::null_mut};

    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ},
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL},
        },
    };

    use crate::error::{AppError, Result};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "ServidorFTP";

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    fn command() -> Result<Vec<u16>> {
        let exe = std::env::current_exe().map_err(|e| AppError::other(e.to_string()))?;
        Ok(wide(format!("\"{}\" {}", exe.display(), super::HIDDEN)))
    }

    /// Solo cuenta si apunta a este mismo programa: puede que lo hayan movido de carpeta.
    pub fn starts_with_windows() -> bool {
        let (key, name) = (wide(RUN), wide(NAME));
        let mut buffer = [0u16; 2048];
        let mut size = size_of_val(&buffer) as u32;
        let result = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), buffer.as_mut_ptr().cast(), &mut size)
        };
        result == ERROR_SUCCESS && command().is_ok_and(|c| buffer.starts_with(&c))
    }

    pub fn set_startup(on: bool) -> Result<()> {
        let (key, name) = (wide(RUN), wide(NAME));
        if on {
            let value = command()?;
            let size = size_of_val(&value[..]) as u32;
            let result = unsafe {
                RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), size)
            };
            if result != ERROR_SUCCESS {
                return Err(AppError::other(format!("Windows no deja abrir el programa al iniciar sesión (código {result}).")));
            }
        } else {
            // Si no estaba, no hay nada que quitar.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
        }
        Ok(())
    }

    fn execute(verb: &str, file: &OsStr, arguments: &str, show: i32) -> bool {
        let (verb, file, arguments) = (wide(verb), wide(file), wide(arguments));
        let result = unsafe {
            ShellExecuteW(null_mut(), verb.as_ptr(), file.as_ptr(), arguments.as_ptr(), std::ptr::null(), show)
        };
        result as isize > 32
    }

    /// Deja entrar conexiones hacia este programa en redes privadas y de dominio, no en las públicas.
    /// Windows pide permiso de administrador.
    pub fn allow_firewall() -> Result<()> {
        let exe = std::env::current_exe().map_err(|e| AppError::other(e.to_string()))?;
        let rule = format!(
            "advfirewall firewall add rule name=\"Servidor FTP\" dir=in action=allow program=\"{}\" profile=private,domain enable=yes",
            exe.display()
        );
        // Con la ruta completa: con permisos de administrador no se ejecuta lo primero que se llame así.
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let netsh = Path::new(&windows).join(r"System32\netsh.exe");
        match execute("runas", netsh.as_os_str(), &rule, SW_HIDE) {
            true => Ok(()),
            false => Err(AppError::other("No se ha cambiado el cortafuegos: hace falta permiso de administrador.")),
        }
    }

    pub fn open(target: &Path) -> Result<()> {
        match execute("open", target.as_os_str(), "", SW_SHOWNORMAL) {
            true => Ok(()),
            false => Err(AppError::other(format!("Windows no ha podido abrir {}.", target.display()))),
        }
    }
}

/// Fuera de Windows la aplicación solo se desarrolla.
#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use crate::error::{AppError, Result};

    fn only_windows<T>() -> Result<T> {
        Err(AppError::other("Solo está disponible en Windows."))
    }

    pub fn starts_with_windows() -> bool {
        false
    }

    pub fn set_startup(on: bool) -> Result<()> {
        if on {
            only_windows()
        } else {
            Ok(())
        }
    }

    pub fn allow_firewall() -> Result<()> {
        only_windows()
    }

    pub fn open(_: &Path) -> Result<()> {
        only_windows()
    }
}
