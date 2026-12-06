#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use serde::Serialize;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::Mutex;
use tracing_subscriber::EnvFilter;
use velox_core::{DownloadManager, EngineEvent, SqliteRepo, TaskStatus};
use velox_resolver::{SidecarManager, SmartRouter};
use velox_rpc::{
    default_token_path, load_or_create_token, start_rpc_server_with_hooks, FocusWindowHook,
    RpcServerHandle,
};

#[derive(Debug, Clone, Serialize)]
pub struct RpcConnectionInfo {
    pub port: u16,
    pub token: String,
    pub base_url: String,
    pub ws_url: String,
}

struct EmbeddedBackend {
    connection: RpcConnectionInfo,
    manager: DownloadManager,
    rpc_handle: Arc<Mutex<Option<RpcServerHandle>>>,
}

#[tauri::command]
fn get_rpc_connection(state: State<'_, EmbeddedBackend>) -> RpcConnectionInfo {
    state.connection.clone()
}

#[tauri::command]
fn open_file(app: AppHandle, path: String) -> Result<(), String> {
    let target = PathBuf::from(&path);
    if !target.exists() {
        return Err(format!("File does not exist: {path}"));
    }
    app.opener()
        .open_path(&path, None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn reveal_in_folder(path: String) -> Result<(), String> {
    let target = PathBuf::from(&path);
    #[cfg(target_os = "windows")]
    {
        if target.exists() {
            std::process::Command::new("explorer")
                .args(["/select,", &path])
                .spawn()
                .map_err(|e| e.to_string())?;
        } else if let Some(parent) = target.parent() {
            std::process::Command::new("explorer")
                .arg(parent)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if target.exists() {
            std::process::Command::new("open")
                .args(["-R", &path])
                .spawn()
                .map_err(|e| e.to_string())?;
        } else if let Some(parent) = target.parent() {
            std::process::Command::new("open")
                .arg(parent)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(&target).to_path_buf()
        };
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn default_db_path() -> PathBuf {
    directories::ProjectDirs::from("io", "veloxdl", "VeloxDL")
        .map(|p| p.data_local_dir().join("velox.db"))
        .unwrap_or_else(|| PathBuf::from("velox.db"))
}

fn format_speed_short(bps: u64) -> String {
    if bps == 0 {
        return "Idle".to_string();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bps as f64;
    if b >= GB {
        format!("{:.2} GB/s", b / GB)
    } else if b >= MB {
        format!("{:.1} MB/s", b / MB)
    } else if b >= KB {
        format!("{:.0} KB/s", b / KB)
    } else {
        format!("{bps} B/s")
    }
}

fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

async fn shutdown_embedded_backend(app: &AppHandle) {
    if let Some(backend) = app.try_state::<EmbeddedBackend>() {
        if let Some(handle) = backend.rpc_handle.lock().await.take() {
            handle.shutdown().await;
        }
        backend.manager.shutdown().await;
    }
}

fn setup_system_tray(app: &AppHandle, manager: DownloadManager) -> tauri::Result<()> {
    let speed_item = MenuItem::with_id(app, "tray_speed", "VeloxDL · Idle", false, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let show_item = MenuItem::with_id(app, "tray_show", "Open VeloxDL", true, None::<&str>)?;
    let resume_all_item =
        MenuItem::with_id(app, "tray_resume_all", "Resume All", true, None::<&str>)?;
    let pause_all_item = MenuItem::with_id(app, "tray_pause_all", "Pause All", true, None::<&str>)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", "Quit VeloxDL", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &speed_item,
            &sep1,
            &show_item,
            &resume_all_item,
            &pause_all_item,
            &sep2,
            &quit_item,
        ],
    )?;

    let mut tray_builder = TrayIconBuilder::with_id("velox-tray")
        .menu(&menu)
        .tooltip("VeloxDL — Ready")
        .show_menu_on_left_click(false)
        .on_menu_event({
            let manager = manager.clone();
            move |app, event| match event.id.as_ref() {
                "tray_show" => focus_main_window(app),
                "tray_pause_all" => {
                    let mgr = manager.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Ok(tasks) = mgr.list_tasks().await {
                            for (t, _) in tasks {
                                if t.status.is_active() {
                                    let _ = mgr.pause_task(&t.id).await;
                                }
                            }
                        }
                    });
                }
                "tray_resume_all" => {
                    let mgr = manager.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Ok(tasks) = mgr.list_tasks().await {
                            for (t, _) in tasks {
                                if t.status == TaskStatus::Paused {
                                    let _ = mgr.resume_task(&t.id).await;
                                }
                            }
                        }
                    });
                }
                "tray_quit" => {
                    let app_handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        shutdown_embedded_backend(&app_handle).await;
                        app_handle.exit(0);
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
                focus_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        tray_builder = tray_builder.icon(icon);
    }

    let tray = tray_builder.build(app)?;

    // Keep tray tooltip and speed header synced from the 200ms engine broadcaster (throttled to ~1s).
    let mut rx = manager.subscribe();
    let speed_item_clone = speed_item.clone();
    tauri::async_runtime::spawn(async move {
        let mut last_update = std::time::Instant::now();
        while let Ok(evt) = rx.recv().await {
            if let EngineEvent::Progress {
                total_speed_bps, ..
            } = evt
            {
                if last_update.elapsed() >= std::time::Duration::from_secs(1) {
                    last_update = std::time::Instant::now();
                    let label = format!("VeloxDL · {}", format_speed_short(total_speed_bps));
                    let _ = speed_item_clone.set_text(&label);
                    let _ = tray.set_tooltip(Some(&label));
                }
            }
        }
    });

    Ok(())
}

pub fn run() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let db_path = default_db_path();
            let token_path = default_token_path();
            let token = load_or_create_token(&token_path)?;

            let app_handle_for_focus = app.handle().clone();
            let focus_hook: FocusWindowHook = Arc::new(move || {
                focus_main_window(&app_handle_for_focus);
            });

            let (manager, rpc_handle, port) = tauri::async_runtime::block_on(async {
                let repo = SqliteRepo::open(&db_path)
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                let manager = DownloadManager::new(repo)
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                let _ = manager.recover_on_startup().await;
                let settings = manager.settings().await;
                let router = SmartRouter::new(
                    manager.clone(),
                    SidecarManager::new(SidecarManager::default_app_bin_dir()),
                );

                // Bind preferred port (default 16800); fall back to OS-assigned ephemeral port if occupied.
                let rpc = match start_rpc_server_with_hooks(
                    router.clone(),
                    settings.rpc_port,
                    token.clone(),
                    Some(Arc::clone(&focus_hook)),
                )
                .await
                {
                    Ok(h) => h,
                    Err(_) => {
                        start_rpc_server_with_hooks(router, 0, token.clone(), Some(focus_hook))
                            .await?
                    }
                };
                let bound_port = rpc.addr.port();
                Ok::<_, std::io::Error>((manager, rpc, bound_port))
            })?;

            // Optional auto-open completed downloads using OS default application (off by default).
            let mut complete_rx = manager.subscribe();
            let auto_open_mgr = manager.clone();
            let auto_open_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut opened_ids: HashSet<String> = HashSet::new();
                while let Ok(evt) = complete_rx.recv().await {
                    if let EngineEvent::TaskUpdated { task, .. } = evt {
                        let is_internal_mux_stage = task
                            .save_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with(".velox_mux_"));
                        if !is_internal_mux_stage
                            && task.status == TaskStatus::Completed
                            && auto_open_mgr.settings().await.auto_open_on_complete
                            && opened_ids.insert(task.id.clone())
                        {
                            let path_str = task.file_path.to_string_lossy().to_string();
                            if task.file_path.exists() {
                                if let Err(err) =
                                    auto_open_app.opener().open_path(&path_str, None::<&str>)
                                {
                                    tracing::warn!(error = %err, "auto-open completed file failed");
                                }
                            }
                        }
                    }
                }
            });

            let connection = RpcConnectionInfo {
                port,
                token: token.clone(),
                base_url: format!("http://127.0.0.1:{port}"),
                ws_url: format!("ws://127.0.0.1:{port}/api/v1/ws?token={token}"),
            };

            setup_system_tray(app.handle(), manager.clone())?;

            app.manage(EmbeddedBackend {
                connection,
                manager,
                rpc_handle: Arc::new(Mutex::new(Some(rpc_handle))),
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app_handle = window.app_handle().clone();
                let close_to_tray = app_handle
                    .try_state::<EmbeddedBackend>()
                    .map(|b| {
                        tauri::async_runtime::block_on(async {
                            b.manager.settings().await.close_to_tray
                        })
                    })
                    .unwrap_or(true);

                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    api.prevent_close();
                    tauri::async_runtime::spawn(async move {
                        shutdown_embedded_backend(&app_handle).await;
                        app_handle.exit(0);
                    });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_rpc_connection,
            open_file,
            reveal_in_folder
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        tracing::error!(error = %err, "failed to launch VeloxDL desktop application");
    }
}
