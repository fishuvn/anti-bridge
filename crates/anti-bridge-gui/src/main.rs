#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anti_bridge_core::{
    default_app_data_dir, load_app_config, render_svg_qr, save_app_config, start_bridge_server,
    AppConfig, BridgeHandle, BridgeLogEntry, BridgeOptions, BridgeStartInfo, BRIDGE_VERSION,
};
use serde::Serialize;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

const TRAY_ID: &str = "antibridge-tray";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GuiStateSnapshot {
    version: String,
    platform: String,
    arch: String,
    tray_label: String,
    running: bool,
    info: Option<BridgeStartInfo>,
    qr_svg: String,
    clients_count: usize,
    config: AppConfig,
    config_path: String,
    logs: Vec<BridgeLogEntry>,
    error: Option<String>,
}

struct RuntimeData {
    state_dir: PathBuf,
    config_path: PathBuf,
    config: AppConfig,
    handle: Option<Arc<BridgeHandle>>,
    clients_count: usize,
    logs: VecDeque<BridgeLogEntry>,
    error: Option<String>,
}

struct AppController {
    data: Mutex<RuntimeData>,
    lifecycle_lock: tokio::sync::Mutex<()>,
}

impl AppController {
    fn new(state_dir: PathBuf) -> Self {
        let (config_path, config) = load_app_config(&state_dir);
        Self {
            data: Mutex::new(RuntimeData {
                state_dir,
                config_path,
                config,
                handle: None,
                clients_count: 0,
                logs: VecDeque::with_capacity(200),
                error: None,
            }),
            lifecycle_lock: tokio::sync::Mutex::new(()),
        }
    }

    fn push_log(&self, level: &str, message: impl Into<String>) {
        let mut d = self.data.lock().expect("runtime data mutex");
        d.logs.push_front(BridgeLogEntry {
            time: anti_bridge_core::models::now_iso(),
            level: level.to_string(),
            message: message.into(),
        });
        while d.logs.len() > 200 {
            d.logs.pop_back();
        }
    }

    fn snapshot(&self) -> GuiStateSnapshot {
        let d = self.data.lock().expect("runtime data mutex");
        let info = d.handle.as_ref().map(|h| h.info());
        let running = info.is_some();
        let qr_svg = info
            .as_ref()
            .map(|i| render_svg_qr(&i.pairing_uri))
            .unwrap_or_default();
        GuiStateSnapshot {
            version: BRIDGE_VERSION.to_string(),
            platform: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            tray_label: if cfg!(target_os = "macos") {
                "Menu Bar".to_string()
            } else {
                "Taskbar Tray".to_string()
            },
            running,
            info,
            qr_svg,
            clients_count: d.clients_count,
            config: d.config.clone(),
            config_path: d.config_path.to_string_lossy().into_owned(),
            logs: d.logs.iter().take(80).cloned().collect(),
            error: d.error.clone(),
        }
    }
}

fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
    refresh_tray(app);
}

fn hide_to_tray(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
    refresh_tray(app);
}

fn toggle_main_window(app: &AppHandle) {
    let visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if visible {
        hide_to_tray(app);
    } else {
        show_main_window(app);
    }
}

fn emit_and_refresh(app: &AppHandle) {
    let ctrl = app.state::<Arc<AppController>>();
    let snap = ctrl.snapshot();
    let _ = app.emit("bridge:state", &snap);
    refresh_tray(app);
}

fn build_tray_menu(app: &AppHandle, snap: &GuiStateSnapshot) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let status_text = if let Some(ref info) = snap.info {
        format!("Running · {} ({} iOS)", info.base_url, snap.clients_count)
    } else {
        "Bridge Stopped".to_string()
    };
    let visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    let toggle_label = if visible {
        format!("Minimize to {}", snap.tray_label)
    } else {
        "Open AntiBridge & Config".to_string()
    };

    let status_item = MenuItemBuilder::with_id("status", &status_text)
        .enabled(false)
        .build(app)?;
    let toggle_item = MenuItemBuilder::with_id("toggle", &toggle_label).build(app)?;
    let start_item = MenuItemBuilder::with_id("start", "Start Bridge")
        .enabled(!snap.running)
        .build(app)?;
    let stop_item = MenuItemBuilder::with_id("stop", "Stop Bridge")
        .enabled(snap.running)
        .build(app)?;
    let restart_item = MenuItemBuilder::with_id("restart", "Restart Bridge")
        .enabled(snap.running)
        .build(app)?;
    let copy_item = MenuItemBuilder::with_id("copy_uri", "Copy Pairing URI")
        .enabled(snap.running)
        .build(app)?;
    let mint_item = MenuItemBuilder::with_id("mint_code", "Mint New Pairing Code")
        .enabled(snap.running)
        .build(app)?;
    let open_cfg_item = MenuItemBuilder::with_id("open_cfg", "Open Config Folder").build(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", "Quit AntiBridge").build(app)?;

    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let sep3 = PredefinedMenuItem::separator(app)?;
    let sep4 = PredefinedMenuItem::separator(app)?;

    MenuBuilder::new(app)
        .items(&[
            &status_item,
            &sep1,
            &toggle_item,
            &sep2,
            &start_item,
            &stop_item,
            &restart_item,
            &sep3,
            &copy_item,
            &mint_item,
            &open_cfg_item,
            &sep4,
            &quit_item,
        ])
        .build()
}

fn refresh_tray(app: &AppHandle) {
    let ctrl = app.state::<Arc<AppController>>();
    let snap = ctrl.snapshot();
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Ok(menu) = build_tray_menu(app, &snap) {
            let _ = tray.set_menu(Some(menu));
        }
        let tip = if let Some(ref info) = snap.info {
            format!("AntiBridge — Running on {} ({} iOS)", info.base_url, snap.clients_count)
        } else {
            "AntiBridge — Stopped".to_string()
        };
        let _ = tray.set_tooltip(Some(tip));
    }
}

async fn start_bridge_internal(app: AppHandle) {
    let ctrl = app.state::<Arc<AppController>>().inner().clone();
    let _guard = ctrl.lifecycle_lock.lock().await;

    let (cfg, state_dir, already_running) = {
        let mut d = ctrl.data.lock().expect("runtime data");
        d.error = None;
        (d.config.clone(), d.state_dir.clone(), d.handle.is_some())
    };
    if already_running {
        return;
    }

    let app_for_log = app.clone();
    let ctrl_for_log = ctrl.clone();
    let app_for_clients = app.clone();
    let ctrl_for_clients = ctrl.clone();

    let mut opts = BridgeOptions::from_config(cfg, state_dir);
    opts.on_log = Some(Arc::new(move |entry| {
        {
            let mut d = ctrl_for_log.data.lock().expect("runtime data");
            d.logs.push_front(entry);
            while d.logs.len() > 200 {
                d.logs.pop_back();
            }
        }
        emit_and_refresh(&app_for_log);
    }));
    opts.on_clients_change = Some(Arc::new(move |count| {
        {
            let mut d = ctrl_for_clients.data.lock().expect("runtime data");
            d.clients_count = count;
        }
        emit_and_refresh(&app_for_clients);
    }));

    match start_bridge_server(opts).await {
        Ok(handle) => {
            let mut d = ctrl.data.lock().expect("runtime data");
            d.clients_count = handle.client_count();
            d.handle = Some(Arc::new(handle));
            d.error = None;
        }
        Err(err) => {
            ctrl.push_log("error", format!("Start failed: {err}"));
            let mut d = ctrl.data.lock().expect("runtime data");
            d.error = Some(err);
        }
    }
    emit_and_refresh(&app);
}

async fn stop_bridge_internal(app: AppHandle) {
    let ctrl = app.state::<Arc<AppController>>().inner().clone();
    let _guard = ctrl.lifecycle_lock.lock().await;
    let existing = {
        let mut d = ctrl.data.lock().expect("runtime data");
        d.clients_count = 0;
        d.handle.take()
    };
    if let Some(handle) = existing {
        handle.stop().await;
    }
    emit_and_refresh(&app);
}

async fn restart_bridge_internal(app: AppHandle) {
    stop_bridge_internal(app.clone()).await;
    start_bridge_internal(app).await;
}

async fn quit_cleanly(app: AppHandle) {
    stop_bridge_internal(app.clone()).await;
    app.exit(0);
}

#[tauri::command]
fn get_state(ctrl: State<'_, Arc<AppController>>) -> GuiStateSnapshot {
    ctrl.snapshot()
}

#[tauri::command]
async fn start_bridge(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<GuiStateSnapshot, String> {
    start_bridge_internal(app).await;
    Ok(ctrl.snapshot())
}

#[tauri::command]
async fn stop_bridge(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<GuiStateSnapshot, String> {
    stop_bridge_internal(app).await;
    Ok(ctrl.snapshot())
}

#[tauri::command]
async fn restart_bridge(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> Result<GuiStateSnapshot, String> {
    restart_bridge_internal(app).await;
    Ok(ctrl.snapshot())
}

#[tauri::command]
fn mint_pairing(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> GuiStateSnapshot {
    let handle = ctrl.data.lock().expect("runtime data").handle.clone();
    if let Some(h) = handle {
        let _ = h.issue_new_pairing();
    }
    emit_and_refresh(&app);
    ctrl.snapshot()
}

#[tauri::command]
fn copy_pairing_uri(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> bool {
    let uri = ctrl
        .data
        .lock()
        .expect("runtime data")
        .handle
        .as_ref()
        .map(|h| h.info().pairing_uri);
    if let Some(u) = uri {
        let ok = app.clipboard().write_text(u).is_ok();
        if ok {
            ctrl.push_log("info", "Copied pairing URI to clipboard");
            emit_and_refresh(&app);
        }
        return ok;
    }
    false
}

#[tauri::command]
async fn save_config(
    app: AppHandle,
    ctrl: State<'_, Arc<AppController>>,
    config: AppConfig,
) -> Result<GuiStateSnapshot, String> {
    let (state_dir, was_running) = {
        let d = ctrl.data.lock().expect("runtime data");
        (d.state_dir.clone(), d.handle.is_some())
    };
    let (path, clean) = save_app_config(&state_dir, config).map_err(|e| e.to_string())?;
    {
        let mut d = ctrl.data.lock().expect("runtime data");
        d.config_path = path.clone();
        d.config = clean;
    }
    ctrl.push_log("info", format!("Saved configuration to {}", path.display()));
    if was_running {
        restart_bridge_internal(app).await;
    } else {
        emit_and_refresh(&app);
    }
    Ok(ctrl.snapshot())
}

#[tauri::command]
async fn pick_workspace_dir(app: AppHandle) -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Select Trusted Antigravity Workspace Folder")
        .pick_folder(move |picked| {
            let resolved = picked
                .and_then(|p| p.into_path().ok())
                .map(|p| p.to_string_lossy().into_owned());
            let _ = tx.send(resolved);
        });
    rx.await.unwrap_or(None)
}

#[tauri::command]
async fn pick_tls_file(app: AppHandle, kind: String) -> Option<String> {
    let title = if kind == "key" {
        "Select TLS Private Key (.pem / .key)"
    } else {
        "Select TLS Certificate (.pem / .crt)"
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(title)
        .add_filter("TLS / PEM Files", &["pem", "crt", "cer", "key"])
        .pick_file(move |picked| {
            let resolved = picked
                .and_then(|p| p.into_path().ok())
                .map(|p| p.to_string_lossy().into_owned());
            let _ = tx.send(resolved);
        });
    rx.await.unwrap_or(None)
}

#[tauri::command]
fn open_config_dir(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> bool {
    let dir = ctrl.data.lock().expect("runtime data").state_dir.clone();
    let _ = std::fs::create_dir_all(&dir);
    app.opener()
        .open_path(dir.to_string_lossy().into_owned(), None::<&str>)
        .is_ok()
}

#[tauri::command]
fn clear_logs(app: AppHandle, ctrl: State<'_, Arc<AppController>>) -> GuiStateSnapshot {
    ctrl.data.lock().expect("runtime data").logs.clear();
    emit_and_refresh(&app);
    ctrl.snapshot()
}

#[tauri::command]
fn hide_window_to_tray(app: AppHandle) {
    hide_to_tray(&app);
}

#[tauri::command]
async fn quit_app(app: AppHandle) {
    quit_cleanly(app).await;
}

fn main() {
    let state_dir = default_app_data_dir();
    let controller = Arc::new(AppController::new(state_dir));
    let start_minimized_arg = std::env::args().any(|a| a == "--minimized");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(controller.clone())
        .invoke_handler(tauri::generate_handler![
            get_state,
            start_bridge,
            stop_bridge,
            restart_bridge,
            mint_pairing,
            copy_pairing_uri,
            save_config,
            pick_workspace_dir,
            pick_tls_file,
            open_config_dir,
            clear_logs,
            hide_window_to_tray,
            quit_app,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let initial_snap = controller.snapshot();
            let menu = build_tray_menu(&handle, &initial_snap)?;
            let tray_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))?;

            TrayIconBuilder::with_id(TRAY_ID)
                .icon(tray_icon)
                .tooltip("AntiBridge — Antigravity Remote Bridge")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| {
                    let app_clone = app.clone();
                    match event.id().as_ref() {
                        "toggle" => toggle_main_window(&app_clone),
                        "start" => {
                            tauri::async_runtime::spawn(async move {
                                start_bridge_internal(app_clone).await;
                            });
                        }
                        "stop" => {
                            tauri::async_runtime::spawn(async move {
                                stop_bridge_internal(app_clone).await;
                            });
                        }
                        "restart" => {
                            tauri::async_runtime::spawn(async move {
                                restart_bridge_internal(app_clone).await;
                            });
                        }
                        "copy_uri" => {
                            let ctrl = app_clone.state::<Arc<AppController>>();
                            let _ = copy_pairing_uri(app_clone.clone(), ctrl);
                        }
                        "mint_code" => {
                            let ctrl = app_clone.state::<Arc<AppController>>();
                            let _ = mint_pairing(app_clone.clone(), ctrl);
                        }
                        "open_cfg" => {
                            let ctrl = app_clone.state::<Arc<AppController>>();
                            let _ = open_config_dir(app_clone.clone(), ctrl);
                        }
                        "quit" => {
                            tauri::async_runtime::spawn(async move {
                                quit_cleanly(app_clone).await;
                            });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            // Close button hides to taskbar tray / macOS menubar instead of exiting
            if let Some(win) = app.get_webview_window("main") {
                let app_for_close = handle.clone();
                win.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        hide_to_tray(&app_for_close);
                    }
                });
            }

            let should_hide = start_minimized_arg || initial_snap.config.start_minimized;
            if should_hide {
                hide_to_tray(&handle);
            } else {
                show_main_window(&handle);
            }

            if initial_snap.config.auto_start_bridge {
                let app_for_start = handle.clone();
                tauri::async_runtime::spawn(async move {
                    start_bridge_internal(app_for_start).await;
                });
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running AntiBridge GUI");
}
