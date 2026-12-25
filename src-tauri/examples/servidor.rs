//! El servidor sin ventana, para probarlo con otros programas:
//!
//!     cargo run --example servidor -- CARPETA [sin-cifrar]
//!
//! FTP en el 2121, FTPS implícito en el 2990 y SFTP en el 2222. Usuarios `ana` (todo) y `leo` (solo
//! bajar), los dos con la contraseña `clave-ñ-1`. Los archivos van a CARPETA/archivos.

use std::{path::PathBuf, sync::Arc, time::Duration};

use servidor_ftp_lib::{
    server::Server,
    settings::Settings,
    users::{Rights, UserView},
};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("falta la carpeta"));
    let folder = dir.join("archivos");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    let server = Server::new(dir.join("datos"));
    for (name, all) in [("ana", true), ("leo", false)] {
        let view = UserView {
            id: server.users.list().into_iter().find(|u| u.name == name).map(|u| u.id).unwrap_or_default(),
            name: name.into(),
            note: String::new(),
            enabled: true,
            folder: folder.clone(),
            rights: Rights { download: true, upload: all, delete: all },
            keys: std::fs::read_to_string(dir.join(format!("{name}.pub"))).unwrap_or_default(),
            has_password: false,
            folder_ok: true,
        };
        server.users.save(view, Some("clave-ñ-1".into())).unwrap();
    }
    let settings = Settings {
        ftp_port: 2121,
        implicit: true,
        implicit_port: 2990,
        sftp_port: 2222,
        require_tls: args.next().is_none(),
        max_failures: 0,
        ..Settings::default()
    };
    server.start(Arc::new(settings.clone())).await.unwrap();
    println!("{:?}", server.status(&settings).await);
    let mut last = 0;
    loop {
        for line in server.hub.activity(last).lines {
            println!("{}", line.text);
            last = line.id;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
