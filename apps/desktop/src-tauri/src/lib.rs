//! Lount 桌面端：共享、挂载、托盘常驻。

#[cfg(target_os = "android")]
mod android;
mod i18n;
mod update;

use std::path::PathBuf;
use std::sync::Arc;

use lount_core::{generate_token, AccessSession, Invite, RemoteShare, ShareConfig, ShareRuntime};
use lount_mount::{mount_share, MountHandle};
use lount_proto::DEFAULT_PORT;
use serde::Serialize;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::image::Image;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::WindowEvent;
use tauri::{AppHandle, Manager};
use tokio::sync::Mutex;

/// 当前共享会话。停止时关闭局域网和跨网监听。
struct ShareSession {
    path: String,
    invites: Vec<String>,
    runtime: ShareRuntime,
}

/// 当前挂载会话。
struct MountSession {
    mountpoint: String,
    share_name: String,
    share: Arc<RemoteShare>,
    handle: MountHandle,
}

#[derive(Default)]
struct RuntimeState {
    share: Option<ShareSession>,
    mount: Option<MountSession>,
}

struct AppState {
    inner: Mutex<RuntimeState>,
    locale: std::sync::Mutex<String>,
    pending_package: std::sync::Mutex<Option<update::PackageUpdate>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    pending_desktop_update: std::sync::Mutex<Option<tauri_plugin_updater::Update>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareStatus {
    active: bool,
    path: Option<String>,
    invites: Vec<String>,
    sessions: Vec<AccessSession>,
    writable: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MountStatus {
    active: bool,
    mountpoint: Option<String>,
    share_name: Option<String>,
    path: Option<String>,
    rtt_ms: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppStatus {
    share: ShareStatus,
    mount: MountStatus,
    drives: Vec<String>,
    mount_ready: bool,
    mount_hint: String,
    uses_drive_letters: bool,
    default_mountpoint: String,
    mobile: bool,
    android: bool,
    client_active: bool,
    client_share_name: Option<String>,
    client_path: Option<String>,
    client_rtt_ms: Option<u32>,
    client_writable: bool,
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
                sessions: inner
                    .share
                    .as_ref()
                    .map(|item| item.runtime.sessions())
                    .unwrap_or_default(),
                writable: inner
                    .share
                    .as_ref()
                    .map(|item| item.runtime.writable())
                    .unwrap_or(true),
            },
            {
                let link = inner.mount.as_ref().map(|item| item.share.link_status());
                MountStatus {
                    active: inner.mount.is_some(),
                    mountpoint: inner.mount.as_ref().map(|item| item.mountpoint.clone()),
                    share_name: inner.mount.as_ref().map(|item| item.share_name.clone()),
                    path: link.as_ref().map(|item| item.path.clone()),
                    rtt_ms: link.and_then(|item| item.rtt_ms),
                }
            },
        )
    };
    // 盘符探测不能走 Path::exists，否则会进入刚挂上的 WinFsp 盘并把整机拖死。
    let drives = tokio::task::spawn_blocking(mount_choices)
        .await
        .unwrap_or_else(|_| vec![default_mountpoint()]);
    let (mount_ready, mount_hint) = mount_runtime_status();
    Ok(AppStatus {
        share,
        mount,
        drives,
        mount_ready,
        mount_hint,
        uses_drive_letters: cfg!(windows),
        default_mountpoint: default_mountpoint(),
        mobile: is_mobile(),
        android: cfg!(target_os = "android"),
        client_active: {
            let client = lount_mobile::status();
            client.active
        },
        client_share_name: {
            let name = lount_mobile::status().share_name;
            if name.is_empty() {
                None
            } else {
                Some(name)
            }
        },
        client_path: {
            let path = lount_mobile::status().path;
            if path.is_empty() {
                None
            } else {
                Some(path)
            }
        },
        client_rtt_ms: lount_mobile::status().rtt_ms,
        client_writable: lount_mobile::status().writable,
    })
}

#[tauri::command]
async fn start_share(
    path: String,
    writable: Option<bool>,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<AppStatus, String> {
    let mut inner = state.inner.lock().await;
    if inner.share.is_some() {
        return Err("share_already_active".into());
    }

    let folder = PathBuf::from(&path);
    if !folder.is_dir() {
        return Err("folder_missing".into());
    }
    #[cfg(target_os = "android")]
    android::ensure_share_ready(&path)?;

    let token = generate_token();
    let port = pick_share_port().await?;
    let mut config = ShareConfig::new(folder, token, port).map_err(|err| err.to_string())?;
    config.writable = writable.unwrap_or(true);
    let share_path = config.root.display().to_string();
    let runtime = ShareRuntime::start(config)
        .await
        .map_err(|err| err.to_string())?;
    let invites = runtime.invites().to_vec();

    inner.share = Some(ShareSession {
        path: share_path,
        invites,
        runtime,
    });
    drop(inner);
    #[cfg(target_os = "android")]
    if let Err(err) = android::start_share_service() {
        let mut inner = state.inner.lock().await;
        if let Some(session) = inner.share.take() {
            session.runtime.stop().await;
        }
        refresh_tray(&app);
        return Err(err);
    }
    let status = get_status(state).await?;
    refresh_tray(&app);
    Ok(status)
}

#[tauri::command]
async fn stop_share(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<AppStatus, String> {
    let mut inner = state.inner.lock().await;
    let session = inner.share.take();
    drop(inner);
    if let Some(session) = session {
        session.runtime.stop().await;
    }
    #[cfg(target_os = "android")]
    android::stop_share_service();
    let status = get_status(state).await?;
    refresh_tray(&app);
    Ok(status)
}

#[tauri::command]
async fn kick_session(
    client_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<AppStatus, String> {
    {
        let inner = state.inner.lock().await;
        let Some(session) = inner.share.as_ref() else {
            return Err("share_not_active".into());
        };
        session
            .runtime
            .kick_session(&client_id)
            .map_err(|err| err.to_string())?;
    }
    get_status(state).await
}

#[tauri::command]
async fn mount_invite(
    invite: String,
    mountpoint: String,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<AppStatus, String> {
    {
        let inner = state.inner.lock().await;
        if inner.mount.is_some() {
            return Err("mount_already_active".into());
        }
    }
    let (mount_ready, mount_hint) = mount_runtime_status();
    if !mount_ready {
        return Err(mount_hint);
    }

    let parsed = Invite::parse(&invite).map_err(|err| err.to_string())?;
    let share = Arc::new(
        RemoteShare::connect(parsed, 4)
            .await
            .map_err(|err| format!("connect_failed:{err}"))?,
    );
    let share_name = share.share_name.clone();
    let mountpoint = normalize_mountpoint(&mountpoint);
    // 挂载会同步等待系统驱动，放到阻塞线程，避免卡住界面命令队列。
    let mountpoint_for_task = mountpoint.clone();
    let share_for_task = Arc::clone(&share);
    let handle =
        tokio::task::spawn_blocking(move || mount_share(share_for_task, &mountpoint_for_task))
            .await
            .map_err(|err| format!("mount_task_failed:{err}"))?
            .map_err(|err| format!("mount_failed:{err}"))?;

    let mut inner = state.inner.lock().await;
    if inner.mount.is_some() {
        tokio::task::spawn_blocking(move || handle.unmount())
            .await
            .ok();
        return Err("mount_already_active".into());
    }
    inner.mount = Some(MountSession {
        mountpoint,
        share_name,
        share,
        handle,
    });
    drop(inner);
    let status = get_status(state).await?;
    refresh_tray(&app);
    Ok(status)
}

#[tauri::command]
fn get_app_info() -> update::AppInfo {
    update::app_info()
}

#[tauri::command]
async fn check_app_update(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<update::UpdateCheck, String> {
    update::check(&app, &state).await
}

#[tauri::command]
async fn install_app_update(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    on_event: tauri::ipc::Channel<update::DownloadEvent>,
) -> Result<(), String> {
    update::install(&app, &state, on_event).await
}

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    const ALLOWED: [&str; 6] = [
        "https://github.com/winfsp/winfsp",
        "https://github.com/SnowflakePowered/winfsp-rs",
        "https://github.com/zh1018zzy/Lount/releases",
        "https://github.com/zh1018zzy/Lount/releases/latest",
        "https://gitee.com/hpclib/Lount/releases",
        "https://gitee.com/hpclib/Lount/releases/latest",
    ];
    if !ALLOWED.contains(&url.as_str()) {
        return Err("url_not_allowed".into());
    }
    open_external_url(&url).map_err(|err| format!("open_url_failed:{err}"))
}

#[tauri::command]
fn open_drive(mountpoint: String) -> Result<(), String> {
    let mountpoint = normalize_mountpoint(&mountpoint);
    let path = if cfg!(windows) && mountpoint.ends_with(':') {
        format!("{mountpoint}\\")
    } else {
        mountpoint
    };
    open_in_file_manager(&path).map_err(|err| format!("open_path_failed:{path}: {err}"))
}

#[tauri::command]
async fn unmount_drive(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<AppStatus, String> {
    let mut inner = state.inner.lock().await;
    let session = inner.mount.take();
    drop(inner);
    if let Some(session) = session {
        tokio::task::spawn_blocking(move || session.handle.unmount())
            .await
            .map_err(|err| format!("unmount_failed:{err}"))?;
    }
    let status = get_status(state).await?;
    refresh_tray(&app);
    Ok(status)
}

#[tauri::command]
async fn connect_client(invite: String) -> Result<ClientView, String> {
    let invite = invite.trim().to_string();
    if invite.is_empty() {
        return Err("need_invite".into());
    }
    let status = tokio::task::spawn_blocking(move || lount_mobile::connect(&invite))
        .await
        .map_err(|err| format!("connect_failed:{err}"))??;
    #[cfg(target_os = "android")]
    android::notify_roots();
    Ok(ClientView::from(status))
}

#[tauri::command]
fn disconnect_client() -> ClientView {
    lount_mobile::disconnect();
    #[cfg(target_os = "android")]
    android::notify_roots();
    ClientView::from(lount_mobile::status())
}

#[tauri::command]
async fn list_remote(path: String) -> Result<Vec<RemoteEntry>, String> {
    let entries = tokio::task::spawn_blocking(move || lount_mobile::list(&path))
        .await
        .map_err(|err| format!("list_failed:{err}"))??;
    Ok(entries
        .into_iter()
        .map(|entry| RemoteEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            size: entry.size,
        })
        .collect())
}

#[tauri::command]
async fn open_remote_file(app: AppHandle, path: String) -> Result<String, String> {
    let local = tokio::task::spawn_blocking(move || lount_mobile::prepare_open(&path))
        .await
        .map_err(|err| format!("read_failed:{err}"))??;
    open_local_file(&app, &local)?;
    Ok(local)
}

#[tauri::command]
async fn sync_opened_files() -> Result<lount_mobile::SyncReport, String> {
    tokio::task::spawn_blocking(lount_mobile::sync_opened)
        .await
        .map_err(|err| format!("write_failed:{err}"))?
        .map_err(|err| format!("write_failed:{err}"))
}

#[tauri::command]
async fn upload_remote(local: String, dir: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || lount_mobile::upload_from(&local, &dir))
        .await
        .map_err(|err| format!("write_failed:{err}"))?
        .map_err(|err| format!("write_failed:{err}"))
}

#[tauri::command]
async fn upload_remote_bytes(dir: String, name: String, data: Vec<u8>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let remote = lount_mobile::join_remote(&dir, &name)?;
        lount_mobile::write_bytes(&remote, &data)?;
        Ok(remote)
    })
    .await
    .map_err(|err| format!("write_failed:{err}"))?
    .map_err(|err: String| format!("write_failed:{err}"))
}

#[tauri::command]
async fn upload_begin(dir: String, name: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || lount_mobile::upload_begin(&dir, &name))
        .await
        .map_err(|err| format!("write_failed:{err}"))?
        .map_err(|err| format!("write_failed:{err}"))
}

#[tauri::command]
async fn upload_append(id: String, data: Vec<u8>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || lount_mobile::upload_append(&id, &data))
        .await
        .map_err(|err| format!("write_failed:{err}"))?
        .map_err(|err| format!("write_failed:{err}"))
}

#[tauri::command]
async fn upload_finish(id: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || lount_mobile::upload_finish(&id))
        .await
        .map_err(|err| format!("write_failed:{err}"))?
        .map_err(|err| format!("write_failed:{err}"))
}

#[tauri::command]
async fn mkdir_remote(dir: String, name: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let remote = lount_mobile::join_remote(&dir, &name)?;
        lount_mobile::mkdir(&remote)?;
        Ok(remote)
    })
    .await
    .map_err(|err| format!("write_failed:{err}"))?
    .map_err(|err: String| format!("write_failed:{err}"))
}

#[tauri::command]
async fn delete_remote(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || lount_mobile::unlink(&path))
        .await
        .map_err(|err| format!("write_failed:{err}"))?
        .map_err(|err| format!("write_failed:{err}"))
}

#[tauri::command]
async fn rename_remote(from: String, name: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let parent = from.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
        let to = lount_mobile::join_remote(parent, &name)?;
        lount_mobile::rename(&from, &to)?;
        Ok(to)
    })
    .await
    .map_err(|err| format!("write_failed:{err}"))?
    .map_err(|err: String| format!("write_failed:{err}"))
}

fn open_local_file(app: &AppHandle, path: &str) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let _ = app;
        android::open_file(path)
    }
    #[cfg(target_os = "ios")]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener()
            .open_path(path, None::<&str>)
            .map_err(|err| format!("open_path_failed:{path}: {err}"))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = app;
        open_in_file_manager(path).map_err(|err| format!("open_path_failed:{path}: {err}"))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClientView {
    active: bool,
    share_name: String,
    path: String,
    rtt_ms: Option<u32>,
}

impl From<lount_mobile::ClientStatus> for ClientView {
    fn from(status: lount_mobile::ClientStatus) -> Self {
        Self {
            active: status.active,
            share_name: status.share_name,
            path: status.path,
            rtt_ms: status.rtt_ms,
        }
    }
}

fn is_mobile() -> bool {
    cfg!(any(target_os = "android", target_os = "ios"))
}

#[tauri::command]
async fn pick_share_folder() -> Result<Option<String>, String> {
    #[cfg(target_os = "android")]
    {
        tokio::task::spawn_blocking(android::pick_folder)
            .await
            .map_err(|err| err.to_string())?
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("android_only".into())
    }
}

#[cfg(target_os = "ios")]
fn ios_app_group_dir() -> Option<PathBuf> {
    extern "C" {
        fn lount_ios_app_group_path() -> *const std::os::raw::c_char;
    }
    let ptr = unsafe { lount_ios_app_group_path() };
    if ptr.is_null() {
        return None;
    }
    let path = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().ok()?;
    Some(PathBuf::from(path))
}

#[cfg(target_os = "ios")]
fn ios_register_file_provider() {
    extern "C" {
        fn lount_ios_register_file_provider();
    }
    unsafe { lount_ios_register_file_provider() }
}

#[tauri::command]
fn set_locale(
    locale: String,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let locale = i18n::normalize_locale(&locale).unwrap_or_else(|| "en".into());
    {
        let mut current = state.locale.lock().unwrap_or_else(|err| err.into_inner());
        *current = locale.clone();
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        rebuild_tray(&app, &locale)?;
        apply_window_title(&app, &locale);
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = app;
    }
    Ok(())
}

async fn pick_share_port() -> Result<u16, String> {
    for port in DEFAULT_PORT..DEFAULT_PORT + 20 {
        if tokio::net::TcpListener::bind(("0.0.0.0", port))
            .await
            .is_ok()
        {
            return Ok(port);
        }
    }
    Err("no_free_port".into())
}

fn normalize_mountpoint(input: &str) -> String {
    let trimmed = input.trim();
    #[cfg(windows)]
    {
        if trimmed.len() == 1 && trimmed.chars().next().unwrap().is_ascii_alphabetic() {
            return format!("{}:", trimmed.to_ascii_uppercase());
        }
        if trimmed.len() == 2 && trimmed.ends_with(':') {
            return trimmed.to_ascii_uppercase();
        }
    }
    trimmed.to_string()
}

fn default_mountpoint() -> String {
    #[cfg(windows)]
    {
        free_drive_letters()
            .into_iter()
            .next()
            .unwrap_or_else(|| "M:".into())
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        format!("{home}/Lount")
    }
}

fn mount_choices() -> Vec<String> {
    #[cfg(windows)]
    {
        free_drive_letters()
    }
    #[cfg(not(windows))]
    {
        vec![default_mountpoint()]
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

fn mount_runtime_status() -> (bool, String) {
    #[cfg(windows)]
    {
        if winfsp_ready() {
            (true, "winfsp_ready".into())
        } else {
            (false, "winfsp_missing".into())
        }
    }
    #[cfg(target_os = "macos")]
    {
        if fuse_ready() {
            (true, "macfuse_ready".into())
        } else {
            (false, "macfuse_missing".into())
        }
    }
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "android", target_os = "ios"))
    ))]
    {
        if fuse_ready() {
            (true, "fuse_ready".into())
        } else {
            (false, "fuse_missing".into())
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        (false, "mobile_files".into())
    }
    #[cfg(not(any(windows, unix)))]
    {
        (false, "mount_unsupported".into())
    }
}

#[cfg(windows)]
fn winfsp_ready() -> bool {
    [
        r"C:\Program Files (x86)\WinFsp\bin\winfsp-x64.dll",
        r"C:\Program Files\WinFsp\bin\winfsp-x64.dll",
    ]
    .iter()
    .any(|path| std::path::Path::new(path).exists())
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
fn fuse_ready() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::path::Path::new("/Library/Filesystems/macfuse.fs").exists()
            || std::path::Path::new("/usr/local/lib/libfuse.2.dylib").exists()
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::path::Path::new("/dev/fuse").exists()
    }
}

pub(crate) fn open_external_url(url: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()?;
    }
    #[cfg(not(windows))]
    {
        open_in_file_manager(url)?;
    }
    Ok(())
}

pub(crate) fn open_in_file_manager(path: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer").arg(path).spawn()?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn current_locale(app: &AppHandle) -> String {
    app.try_state::<AppState>()
        .and_then(|state| state.locale.lock().ok().map(|value| value.clone()))
        .unwrap_or_else(i18n::detect_locale)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn tray_runtime_flags(app: &AppHandle) -> (bool, bool) {
    app.try_state::<AppState>()
        .and_then(|state| {
            state
                .inner
                .try_lock()
                .ok()
                .map(|inner| (inner.share.is_some(), inner.mount.is_some()))
        })
        .unwrap_or((false, false))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn tray_menu(app: &AppHandle, locale: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let (sharing, mounted) = tray_runtime_flags(app);
    let open = MenuItem::with_id(
        app,
        "open",
        i18n::t(locale, "tray.open"),
        true,
        None::<&str>,
    )?;
    let stop_share_item = MenuItem::with_id(
        app,
        "stop-share",
        i18n::t(locale, "tray.stopShare"),
        sharing,
        None::<&str>,
    )?;
    let unmount = MenuItem::with_id(
        app,
        "unmount",
        i18n::t(locale, "tray.unmount"),
        mounted,
        None::<&str>,
    )?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        i18n::t(locale, "tray.quit"),
        true,
        None::<&str>,
    )?;
    Menu::with_items(app, &[&open, &stop_share_item, &unmount, &separator, &quit])
}

pub(crate) fn refresh_tray(app: &AppHandle) {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let locale = current_locale(app);
        let _ = rebuild_tray(app, &locale);
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let _ = app;
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn rebuild_tray(app: &AppHandle, locale: &str) -> Result<(), String> {
    let menu = tray_menu(app, locale).map_err(|err| err.to_string())?;
    if let Some(tray) = app.tray_by_id("main-tray") {
        tray.set_menu(Some(menu)).map_err(|err| err.to_string())?;
        tray.set_tooltip(Some(i18n::t(locale, "app.name")))
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn apply_window_title(app: &AppHandle, locale: &str) {
    if let Some(window) = app.get_webview_window("main") {
        let title = format!(
            "{} {}",
            i18n::t(locale, "app.name"),
            update::current_version()
        );
        let _ = window.set_title(&title);
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let locale = current_locale(app.handle());
    let menu = tray_menu(app.handle(), &locale)?;

    TrayIconBuilder::with_id("main-tray")
        .icon(Image::from_bytes(include_bytes!("../icons/tray-32.png"))?)
        .tooltip(i18n::t(&locale, "app.name"))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "stop-share" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(state) = app.try_state::<AppState>() {
                        let has_sessions = {
                            let inner = state.inner.lock().await;
                            inner
                                .share
                                .as_ref()
                                .map(|item| item.runtime.session_count() > 0)
                                .unwrap_or(false)
                        };
                        if has_sessions {
                            show_main(&app);
                            return;
                        }
                        let mut inner = state.inner.lock().await;
                        let session = inner.share.take();
                        drop(inner);
                        if let Some(session) = session {
                            session.runtime.stop().await;
                        }
                        refresh_tray(&app);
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
                            let _ =
                                tokio::task::spawn_blocking(move || session.handle.unmount()).await;
                        }
                        refresh_tray(&app);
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
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init());
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    builder
        .manage(AppState {
            inner: Mutex::new(RuntimeState::default()),
            locale: std::sync::Mutex::new(i18n::detect_locale()),
            pending_package: std::sync::Mutex::new(None),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            pending_desktop_update: std::sync::Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            start_share,
            stop_share,
            pick_share_folder,
            kick_session,
            mount_invite,
            unmount_drive,
            open_drive,
            get_app_info,
            check_app_update,
            install_app_update,
            open_url,
            set_locale,
            connect_client,
            disconnect_client,
            list_remote,
            open_remote_file,
            sync_opened_files,
            upload_remote,
            upload_remote_bytes,
            upload_begin,
            upload_append,
            upload_finish,
            mkdir_remote,
            delete_remote,
            rename_remote
        ])
        .setup(|app| {
            #[cfg(target_os = "android")]
            {
                lount_mobile::keep_android_jni();
                // Application 已经把存储目录设成 filesDir，系统文件入口也读这里。
                let _ = lount_mobile::restore();
            }
            #[cfg(target_os = "ios")]
            {
                if let Some(dir) = ios_app_group_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    lount_mobile::set_storage_dir(&dir);
                    let _ = lount_mobile::restore();
                }
                ios_register_file_provider();
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let Ok(dir) = app.path().app_data_dir() {
                let _ = std::fs::create_dir_all(&dir);
                lount_mobile::set_storage_dir(&dir);
                let _ = lount_mobile::restore();
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            {
                setup_tray(app)?;
                apply_window_title(app.handle(), &current_locale(app.handle()));
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            let _ = (window, event);
        })
        .build(tauri::generate_context!())
        .expect("启动 Lount 失败")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    tauri::async_runtime::block_on(async {
                        let mut inner = state.inner.lock().await;
                        if let Some(session) = inner.share.take() {
                            session.runtime.stop().await;
                        }
                        #[cfg(target_os = "android")]
                        android::stop_share_service();
                        if let Some(session) = inner.mount.take() {
                            session.handle.unmount();
                        }
                    });
                }
            }
        });
}
