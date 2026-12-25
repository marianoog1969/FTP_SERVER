mod error;
pub mod ftp;
pub mod hub;
pub mod identity;
mod notify;
pub mod server;
pub mod settings;
pub mod sftp;
mod store;
mod system;
pub mod users;
pub mod vfs;
#[cfg(all(windows, target_env = "gnu"))]
mod webview_loader;

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::Duration,
};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

use error::{AppError, Result};
use hub::{Activity, Level};
use server::{Server, Status};
use settings::{Settings, SettingsStore};
use users::{UserView, Users};

/// El mismo que en tauri.conf.json: da nombre a la carpeta de datos.
#[cfg(all(windows, target_env = "gnu"))]
const APP_ID: &str = "es.servidorftp.app";
const WEBSITE: &str = "https://github.com/marianoog1969/FTP_SERVER";
/// Cada cuánto se cuenta a la ventana lo que ha cambiado.
const TICK: Duration = Duration::from_millis(500);

struct AppState {
    server: Arc<Server>,
    settings: SettingsStore,
    /// Por qué no se ha podido poner en marcha el servidor al abrir el programa.
    problem: Mutex<Option<String>>,
    /// Ya se ha dicho que el servidor sigue en marcha sin ventana.
    told: AtomicBool,
}

/// Lo que toca el disco va aparte, para no parar la ventana.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| AppError::other(e.to_string()))
}

async fn announce(app: &AppHandle) {
    let status = status_of(&app.state::<AppState>()).await;
    #[cfg(windows)]
    tray::update(app, status.running);
    let _ = app.emit("status", status);
}

async fn status_of(state: &AppState) -> Status {
    state.server.status(&state.settings.get()).await
}

#[tauri::command]
async fn get_status(state: State<'_, AppState>) -> Result<Status> {
    Ok(status_of(&state).await)
}

async fn start(app: &AppHandle) -> Result<()> {
    let state = app.state::<AppState>();
    *state.problem.lock().unwrap() = None;
    let result = state.server.start(state.settings.get()).await;
    if let Err(e) = &result {
        state.server.hub.log(Level::Bad, format!("No se ha podido poner en marcha: {e}"));
    }
    announce(app).await;
    result
}

#[tauri::command]
async fn start_server(app: AppHandle) -> Result<()> {
    start(&app).await
}

#[tauri::command]
async fn stop_server(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    state.server.stop().await;
    announce(&app).await;
    Ok(())
}

/// Para que valgan los ajustes nuevos.
#[tauri::command]
async fn restart_server(app: AppHandle, state: State<'_, AppState>) -> Result<()> {
    state.server.stop().await;
    start(&app).await
}

#[tauri::command]
fn start_problem(state: State<'_, AppState>) -> Option<String> {
    state.problem.lock().unwrap().clone()
}

#[tauri::command]
fn get_activity(state: State<'_, AppState>) -> Activity {
    state.server.hub.activity(0)
}

#[tauri::command]
fn kick_session(state: State<'_, AppState>, id: u64) {
    state.server.hub.kick(id);
}

#[tauri::command]
fn unban(state: State<'_, AppState>, ip: std::net::IpAddr) {
    state.server.hub.unban(ip);
}

#[tauri::command]
fn clear_transfers(state: State<'_, AppState>) {
    state.server.hub.clear_transfers();
}

async fn with_users<T: Send + 'static>(state: &AppState, work: impl FnOnce(&Users) -> T + Send + 'static) -> Result<T> {
    let users = state.server.users.clone();
    blocking(move || work(&users)).await
}

#[tauri::command]
async fn list_users(state: State<'_, AppState>) -> Result<Vec<UserView>> {
    with_users(&state, |users| users.list()).await
}

/// Lo que cambie vale al momento: si el usuario está conectado, tiene que volver a entrar.
#[tauri::command]
async fn save_user(state: State<'_, AppState>, user: UserView, password: Option<String>) -> Result<UserView> {
    let saved = with_users(&state, move |users| users.save(user, password)).await??;
    state.server.hub.kick_user(&saved.id);
    state.server.hub.log(Level::Info, format!("Usuario {} guardado", saved.name));
    Ok(saved)
}

#[tauri::command]
async fn delete_user(state: State<'_, AppState>, id: String) -> Result<()> {
    let target = id.clone();
    with_users(&state, move |users| users.delete(&target)).await??;
    state.server.hub.kick_user(&id);
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsView {
    settings: Settings,
    start_with_windows: bool,
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> SettingsView {
    SettingsView { settings: (*state.settings.get()).clone(), start_with_windows: system::starts_with_windows() }
}

#[tauri::command]
async fn save_settings(app: AppHandle, state: State<'_, AppState>, settings: Settings, start_with_windows: bool) -> Result<()> {
    settings.check()?;
    // Un certificado que no vale se descubre ahora, y no al poner en marcha el servidor.
    let (server, wanted) = (state.server.clone(), settings.clone());
    blocking(move || server.refresh_identity(&wanted)).await??;
    if start_with_windows != system::starts_with_windows() {
        system::set_startup(start_with_windows)?;
    }
    state.settings.set(settings)?;
    announce(&app).await;
    Ok(())
}

#[tauri::command]
async fn allow_firewall() -> Result<()> {
    blocking(system::allow_firewall).await?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct About {
    version: String,
    data_dir: PathBuf,
}

fn data_dir(app: &AppHandle) -> Result<PathBuf> {
    app.path().app_local_data_dir().map_err(|e| AppError::other(e.to_string()))
}

#[tauri::command]
fn about(app: AppHandle) -> Result<About> {
    Ok(About { version: app.package_info().version.to_string(), data_dir: data_dir(&app)? })
}

#[tauri::command]
fn open_data_dir(app: AppHandle) -> Result<()> {
    system::open(&data_dir(&app)?)
}

#[tauri::command]
fn open_log(app: AppHandle) -> Result<()> {
    system::open(&data_dir(&app)?.join("registro.log"))
}

/// Abre en el Explorador la carpeta de un usuario.
#[tauri::command]
async fn open_user_dir(state: State<'_, AppState>, id: String) -> Result<()> {
    let found = with_users(&state, move |users| users.list().into_iter().find(|u| u.id == id)).await?;
    match found {
        Some(user) if user.folder_ok => system::open(&user.folder),
        _ => Err(AppError::other("Esa carpeta ya no existe.")),
    }
}

/// La dirección es fija: la interfaz no puede abrir otras.
#[tauri::command]
fn open_website() -> Result<()> {
    system::open(Path::new(WEBSITE))
}

fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Icono junto al reloj, desde el que se maneja el servidor con la ventana cerrada.
#[cfg(windows)]
mod tray {
    use tauri::{
        menu::{Menu, MenuItem},
        tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
        AppHandle, Manager,
    };

    const ID: &str = "servidor";

    fn menu(app: &AppHandle, running: bool) -> tauri::Result<Menu<tauri::Wry>> {
        let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
        let toggle = if running { item("detener", "Detener el servidor")? } else { item("iniciar", "Poner en marcha")? };
        Menu::with_items(app, &[&item("abrir", "Abrir")?, &toggle, &item("salir", "Salir")?])
    }

    fn tip(running: bool) -> &'static str {
        if running {
            "Servidor FTP: en marcha"
        } else {
            "Servidor FTP: detenido"
        }
    }

    pub fn create(app: &AppHandle) -> tauri::Result<()> {
        let mut builder = TrayIconBuilder::with_id(ID)
            .tooltip(tip(false))
            .menu(&menu(app, false)?)
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| {
                let app = app.clone();
                match event.id().as_ref() {
                    "abrir" => super::show_window(&app),
                    "iniciar" => drop(tauri::async_runtime::spawn(async move {
                        if let Err(e) = super::start(&app).await {
                            *app.state::<super::AppState>().problem.lock().unwrap() = Some(e.message);
                            super::announce(&app).await;
                            super::show_window(&app);
                        }
                    })),
                    "detener" => drop(tauri::async_runtime::spawn(async move {
                        app.state::<super::AppState>().server.stop().await;
                        super::announce(&app).await;
                    })),
                    "salir" => app.exit(0),
                    _ => {}
                }
            })
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    super::show_window(tray.app_handle());
                }
            });
        if let Some(icon) = app.default_window_icon() {
            builder = builder.icon(icon.clone());
        }
        builder.build(app).map(|_| ())
    }

    pub fn update(app: &AppHandle, running: bool) {
        if let Some(tray) = app.tray_by_id(ID) {
            let _ = tray.set_tooltip(Some(tip(running)));
            if let Ok(menu) = menu(app, running) {
                let _ = tray.set_menu(Some(menu));
            }
        }
    }
}

/// Cuenta a la ventana lo que va pasando. Con ella oculta no hace falta.
async fn report(app: AppHandle) {
    let mut last = 0;
    loop {
        tokio::time::sleep(TICK).await;
        let visible = app.get_webview_window("main").is_some_and(|w| w.is_visible().unwrap_or(true));
        let hub = &app.state::<AppState>().server.hub;
        if visible && hub.take_changes() {
            let activity = hub.activity(last);
            last = activity.lines.last().map_or(last, |l| l.id);
            let _ = app.emit("activity", activity);
        }
    }
}

pub fn run() {
    #[cfg(windows)]
    if tauri::webview_version().is_err() {
        missing_webview();
        return;
    }
    let hidden = std::env::args().any(|a| a == system::HIDDEN);

    tauri::Builder::default()
        // Dos copias se pelearían por los puertos: la segunda solo enseña la ventana de la primera.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_window(app)))
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let data = app.path().app_local_data_dir()?;
            let server = Arc::new(Server::new(data.clone()));
            let settings = SettingsStore::open(data.join("ajustes.json"));
            let start_now = hidden || settings.get().start_on_open;
            let _ = server.refresh_identity(&settings.get());
            app.manage(AppState { server, settings, problem: Mutex::default(), told: AtomicBool::new(hidden) });
            let handle = app.handle().clone();
            #[cfg(windows)]
            tray::create(&handle)?;
            if !hidden {
                show_window(&handle);
            }
            tauri::async_runtime::spawn(report(handle.clone()));
            if start_now {
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = start(&handle).await {
                        *handle.state::<AppState>().problem.lock().unwrap() = Some(e.message);
                        announce(&handle).await;
                        // Nadie se enteraría de que el servidor no funciona.
                        show_window(&handle);
                    }
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            let WindowEvent::CloseRequested { api, .. } = event else { return };
            let state = window.state::<AppState>();
            // Cerrar la ventana no corta el servidor: sigue junto al reloj. Detenido, se cierra del todo.
            if cfg!(windows) && tauri::async_runtime::block_on(state.server.is_running()) {
                api.prevent_close();
                let _ = window.hide();
                if !state.told.swap(true, Relaxed) {
                    #[cfg(windows)]
                    let handle = window.hwnd().map_or(0, |h| h.0 as isize);
                    #[cfg(not(windows))]
                    let handle = 0;
                    notify::show(
                        handle,
                        "El servidor sigue en marcha",
                        "Está junto al reloj. Para cerrarlo del todo, pulsa el icono con el botón derecho y elige Salir.",
                    );
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            start_server,
            stop_server,
            restart_server,
            start_problem,
            get_activity,
            kick_session,
            unban,
            clear_transfers,
            list_users,
            save_user,
            delete_user,
            get_settings,
            save_settings,
            allow_firewall,
            about,
            open_data_dir,
            open_log,
            open_user_dir,
            open_website,
        ])
        .run(tauri::generate_context!())
        .expect("no se ha podido iniciar la ventana");
}

#[cfg(windows)]
fn missing_webview() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let text = wide(
        "Falta Microsoft Edge WebView2, que Windows 11 trae de serie.\n\n\
         Descárgalo de la web de Microsoft (busca «WebView2 Runtime»), instálalo y vuelve a abrir el programa.",
    );
    let title = wide("Servidor FTP");
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONWARNING) };
}
