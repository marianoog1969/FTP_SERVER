# Servidor FTP

Servidor de escritorio para Windows con FTP, FTPS (explícito e implícito) y SFTP. Es la pareja del
[Cliente FTP](https://github.com/marianoog1969/FTP_CLIENT) y usa lo mismo: Rust, Tauri 2 y React.

- Usuarios propios, cada uno con su carpeta y sus permisos: bajar, subir y borrar.
- Cifrado obligatorio de serie. FTP sin cifrar se puede permitir en los ajustes.
- Entrada por SFTP con contraseña o con clave pública.
- Conexiones y transferencias a la vista, con la opción de desconectar a alguien.
- Registro en la ventana y en un archivo, con entradas, archivos copiados, borrados e intentos fallidos.
- Bloqueo temporal de las direcciones que fallan la contraseña.
- Sigue en marcha junto al reloj al cerrar la ventana, y se puede abrir con la sesión de Windows.
- Tema claro u oscuro, color principal y tamaño del texto, como en el cliente.
- Manual integrado (F1).

Se distribuye como un único `.exe`, sin instalador. Necesita WebView2, que Windows 11 trae de serie.

## Compilar en Windows

Requiere Rust 1.94 o posterior (`rustup update`), las herramientas de C++ de Visual Studio y Node 22.

    npm install
    npm run tauri dev  # abrir la app en desarrollo
    npm run exe        # src-tauri\target\release\servidor-ftp.exe

## Compilar desde Linux

Requiere `mingw-w64` y el destino `x86_64-pc-windows-gnu` de Rust.

    npm install && npm run build
    cd src-tauri && cargo build --release --target x86_64-pc-windows-gnu --features custom-protocol

`src/webview_loader.rs` explica cómo se evita tener una DLL junto al programa en este caso.

## Pruebas

    npm run build      # la primera vez: Tauri necesita la interfaz compilada
    cd src-tauri && cargo test
    # El servidor sin ventana, para probarlo con otros programas:
    cargo run --example servidor -- /tmp/servidor

## Cómo se comporta

- **Carpetas.** Ninguna ruta sale de la carpeta del usuario. Los enlaces que llevan fuera no se enseñan y
  no se pueden usar. Lo comprueba `src/vfs.rs`, por donde pasan FTP y SFTP.
- **Permisos.** «Subir» permite también reemplazar y crear carpetas. «Borrar» permite también cambiar
  nombres. Lo borrado no va a la papelera.
- **Cambios en un usuario.** Valen al guardar y cortan sus conexiones abiertas.
- **Cambios en los ajustes.** Valen al reiniciar el servidor; el programa lo avisa y ofrece hacerlo.
- **Subidas.** Se escriben directamente en el archivo final. Si se corta una, lo que ha llegado se queda y
  el cliente puede continuar.
- **Datos de FTP.** Solo se aceptan desde la misma dirección que la conexión de órdenes.
- **Con la sesión de Windows cerrada no funciona**, porque es un programa y no un servicio.

## Datos

En `%LOCALAPPDATA%\es.servidorftp.app`: usuarios (de las contraseñas, solo su huella con Argon2id),
ajustes, registro, el certificado de FTPS y la clave de SFTP. Quien tenga estas dos claves puede hacerse
pasar por el servidor. Si se borran, se crean otras y los clientes avisarán de que la identidad ha cambiado.
