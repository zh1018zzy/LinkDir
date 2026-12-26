//! MountFS 桌面端：共享、挂载、托盘常驻。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use mountfs_core::net::local_ipv4_addrs;
use mountfs_core::{generate_token, serve_on, Invite, RemoteShare, ShareConfig};
use mountfs_mount::{mount_share, MountHandle};
use mountfs_proto::DEFAULT_PORT;
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

/// 当前共享会话。停止时中止监听任务。
struct ShareSession {
    path: String,
    invites: Vec<String>,
    task: JoinHandle<mountfs_core::Result<()>>,
}

/// 当前挂载会话。
struct MountSession {
    mountpoint: String,
    share_name: String,
    handle: MountHandle,
}

#[derive(Default)]
struct RuntimeState {
    share: Option<ShareSession>,
    mount: Option<MountSession>,
}

struct AppState {
    inner: Mutex<RuntimeState>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareStatus {
    active: bool,
    path: Option<String>,
    invites: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MountStatus {
    active: bool,
    mountpoint: Option<String>,
    share_name: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppStatus {
    share: ShareStatus,
    mount: MountStatus,
    drives: Vec<String>,
    winfsp_ready: bool,
}

#[tauri::command]
async fn get_status(state: tauri::State<'_, AppState>) -> Result<AppStatus, String> {
    let (share, mount) = {
        let inner = state.inner.lock().await;
        (
            ShareStatus {
                active: inner.share.is_some(),
                path: inner.share.as_ref().map(|item| item.path.clone()),
                invites: inner
                    .share
                    .as_ref()
                    .map(|item| item.invites.clone())
                    .unwrap_or_default(),
            },
            MountStatus {
                active: inner.mount.is_some(),
                mountpoint: inner.mount.as_ref().map(|item| item.mountpoint.clone()),
                share_name: inner.mount.as_ref().map(|item| item.share_name.clone()),
            },
        )
    };
    // 盘符探测不能走 Path::exists，否则会进入刚挂上的 WinFsp 盘并把整机拖死。
    let drives = tokio::task::spawn_blocking(free_drive_letters)
        .await
        .unwrap_or_else(|_| vec!["M:".into()]);
    Ok(AppStatus {
        share,
        mount,
        drives,
        winfsp_ready: winfsp_ready(),
    })
}

#[tauri::command]
async fn start_share(path: String, state: tauri::State<'_, AppState>) -> Result<AppStatus, String> {
    let mut inner = state.inner.lock().await;
    if inner.share.is_some() {
        return Err("已经在共享中，请先停止当前共享。".into());
    }

    let folder = PathBuf::from(&path);
    if !folder.is_dir() {
        return Err("请选择一个存在的文件夹。".into());
    }

    let token = generate_token();
    let port = pick_share_port().await?;
    let config = ShareConfig::new(folder, token.clone(), port).map_err(|err| err.to_string())?;
    let share_path = config.root.display().to_string();
    let (addr, task) = serve_on(config).await.map_err(|err| err.to_string())?;
    let invites = local_ipv4_addrs()
        .into_iter()
        .map(|ip| {
            Invite {
                addr: SocketAddr::from((ip, addr.port())),
                token: token.clone(),
            }
            .encode()
        })
        .collect();

    inner.share = Some(ShareSession {
        path: share_path,
        invites,
        task,
    });
    drop(inner);
    get_status(state).await
}

#[tauri::command]
async fn stop_share(state: tauri::State<'_, AppState>) -> Result<AppStatus, String> {
    let mut inner = state.inner.lock().await;
    if let Some(session) = inner.share.take() {
        session.task.abort();
    }
    drop(inner);
    get_status(state).await
}

#[tauri::command]
async fn mount_invite(
    invite: String,
    mountpoint: String,
    state: tauri::State<'_, AppState>,
) -> Result<AppStatus, String> {
    {
        let inner = state.inner.lock().await;
        if inner.mount.is_some() {
            return Err("已经挂载了一个盘符，请先卸载。".into());
        }
    }
    if !winfsp_ready() {
        return Err("未检测到 WinFsp，无法挂载盘符。请重新运行安装包或先安装 WinFsp。".into());
    }

    let parsed = Invite::parse(&invite).map_err(|err| err.to_string())?;
    let share = RemoteShare::connect(parsed, 4)
        .await
        .map_err(|err| format!("无法连接共享端: {err}"))?;
    let share_name = share.share_name.clone();
    let mountpoint = normalize_mountpoint(&mountpoint);
    // 挂载会同步等待 WinFsp，放到阻塞线程，避免卡住界面命令队列。
    let mountpoint_for_task = mountpoint.clone();
    let handle = tokio::task::spawn_blocking(move || mount_share(Arc::new(share), &mountpoint_for_task))
        .await
        .map_err(|err| format!("挂载任务失败: {err}"))?
        .map_err(|err| err.to_string())?;

    let mut inner = state.inner.lock().await;
    if inner.mount.is_some() {
        tokio::task::spawn_blocking(move || handle.unmount())
            .await
            .ok();
        return Err("已经挂载了一个盘符，请先卸载。".into());
    }
    inner.mount = Some(MountSession {
        mountpoint,
        share_name,
        handle,
    });
    drop(inner);
    get_status(state).await
}

#[tauri::command]
fn open_drive(mountpoint: String) -> Result<(), String> {
    let mountpoint = normalize_mountpoint(&mountpoint);
    let path = if mountpoint.ends_with(':') {
        format!("{mountpoint}\\")
    } else {
        mountpoint
    };
    std::process::Command::new("explorer")
        .arg(&path)
        .spawn()
        .map_err(|err| format!("无法打开 {path}: {err}"))?;
    Ok(())
}

#[tauri::command]
async fn unmount_drive(state: tauri::State<'_, AppState>) -> Result<AppStatus, String> {
    let mut inner = state.inner.lock().await;
    let session = inner.mount.take();
    drop(inner);
    if let Some(session) = session {
        tokio::task::spawn_blocking(move || session.handle.unmount())
            .await
            .map_err(|err| format!("卸载失败: {err}"))?;
    }
    get_status(state).await
}

async fn pick_share_port() -> Result<u16, String> {
    for port in DEFAULT_PORT..DEFAULT_PORT + 20 {
        if tokio::net::TcpListener::bind(("0.0.0.0", port)).await.is_ok() {
            return Ok(port);
        }
    }
    Err("找不到可用端口，请关闭占用 17420 附近端口的程序。".into())
}

fn normalize_mountpoint(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.len() == 1 && trimmed.chars().next().unwrap().is_ascii_alphabetic() {
        format!("{}:", trimmed.to_ascii_uppercase())
    } else if trimmed.len() == 2 && trimmed.ends_with(':') {
        trimmed.to_ascii_uppercase()
    } else {
        trimmed.to_string()
    }
}

fn free_drive_letters() -> Vec<String> {
    let mask = logical_drive_mask();
    let mut letters = Vec::new();
    for letter in b'D'..=b'Z' {
        let bit = 1u32 << (letter - b'A');
        if mask & bit == 0 {
            letters.push(format!("{}:", letter as char));
        }
    }
    if letters.is_empty() {
        letters.push("M:".into());
    }
    letters
}

fn logical_drive_mask() -> u32 {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLogicalDrives() -> u32;
        }
        unsafe { GetLogicalDrives() }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn winfsp_ready() -> bool {
    [
        r"C:\Program Files (x86)\WinFsp\bin\winfsp-x64.dll",
        r"C:\Program Files\WinFsp\bin\winfsp-x64.dll",
    ]
    .iter()
    .any(|path| std::path::Path::new(path).exists())
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开 MountFS", true, None::<&str>)?;
    let stop_share_item = MenuItem::with_id(app, "stop-share", "停止共享", true, None::<&str>)?;
    let unmount = MenuItem::with_id(app, "unmount", "卸载盘符", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &stop_share_item, &unmount, &quit])?;

    TrayIconBuilder::with_id("main-tray")
        .icon(app.default_window_icon().unwrap().clone())
        .tooltip("MountFS")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "stop-share" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(state) = app.try_state::<AppState>() {
                        let mut inner = state.inner.lock().await;
                        if let Some(session) = inner.share.take() {
                            session.task.abort();
                        }
                    }
                });
            }
            "unmount" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(state) = app.try_state::<AppState>() {
                        let mut inner = state.inner.lock().await;
                        let session = inner.mount.take();
                        drop(inner);
                        if let Some(session) = session {
                            let _ = tokio::task::spawn_blocking(move || session.handle.unmount()).await;
                        }
                    }
                });
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            inner: Mutex::new(RuntimeState::default()),
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            start_share,
            stop_share,
            mount_invite,
            unmount_drive,
            open_drive
        ])
        .setup(|app| {
            setup_tray(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("启动 MountFS 失败")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    tauri::async_runtime::block_on(async {
                        let mut inner = state.inner.lock().await;
                        if let Some(session) = inner.share.take() {
                            session.task.abort();
                        }
                        if let Some(session) = inner.mount.take() {
                            session.handle.unmount();
                        }
                    });
                }
            }
        });
}
