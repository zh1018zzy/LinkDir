//! 检查 GitHub 发布并安装更新。
//!
//! 桌面正式包走 Tauri 签名更新。Android 下载 APK 后交给系统安装。
//! Linux 的 deb 安装会下载新的 deb。iPhone 只提示并打开发布页。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri_plugin_updater::UpdaterExt;

use crate::AppState;

pub const RELEASES_PAGE: &str = "https://github.com/zh1018zzy/LinkDir/releases";
const LATEST_JSON: &str =
    "https://github.com/zh1018zzy/LinkDir/releases/latest/download/latest.json";
const API_LATEST: &str = "https://api.github.com/repos/zh1018zzy/LinkDir/releases/latest";
#[cfg(any(target_os = "android", target_os = "linux"))]
const DOWNLOAD_PREFIX: &str = "https://github.com/zh1018zzy/LinkDir/releases/download";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub auto_check: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    pub current_version: String,
    pub latest_version: String,
    pub available: bool,
    pub notes: String,
    pub can_install: bool,
    pub install_kind: String,
}

#[derive(Clone, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum DownloadEvent {
    #[serde(rename_all = "camelCase")]
    Started {
        content_length: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Progress {
        downloaded: u64,
        content_length: Option<u64>,
    },
    Finished,
}

#[derive(Clone)]
pub struct PackageUpdate {
    pub url: String,
    pub sha256: String,
    pub file_name: String,
    pub action: PackageAction,
}

#[derive(Clone, Copy)]
pub enum PackageAction {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    AndroidApk,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    LinuxDeb,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    LinuxRpm,
    OpenPage,
}

#[derive(Default)]
struct ReleaseMeta {
    version: String,
    notes: String,
    #[cfg_attr(not(any(target_os = "android", target_os = "linux")), allow(dead_code))]
    assets: Vec<ReleaseAsset>,
}

#[cfg_attr(not(any(target_os = "android", target_os = "linux")), allow(dead_code))]
#[derive(Clone)]
struct ReleaseAsset {
    name: String,
    url: String,
}

pub fn app_info() -> AppInfo {
    AppInfo {
        version: current_version(),
        auto_check: auto_check_enabled(),
    }
}

pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn auto_check_enabled() -> bool {
    if std::env::var("LINKDIR_UPDATE_CHECK").ok().as_deref() == Some("1") {
        return true;
    }
    !cfg!(debug_assertions)
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(current), Some(latest)) => latest > current,
        _ => normalize_version(latest) != normalize_version(current),
    }
}

pub async fn check(app: &AppHandle, state: &AppState) -> Result<UpdateCheck, String> {
    let current = current_version();
    let meta = fetch_release_meta().await?;
    let available = is_newer(&current, &meta.version);
    if !available {
        clear_pending(state);
        return Ok(UpdateCheck {
            current_version: current,
            latest_version: meta.version,
            available: false,
            notes: meta.notes,
            can_install: false,
            install_kind: "none".into(),
        });
    }

    let (can_install, install_kind) = prepare_pending(app, state, &meta).await?;
    Ok(UpdateCheck {
        current_version: current,
        latest_version: normalize_version(&meta.version),
        available: true,
        notes: meta.notes,
        can_install,
        install_kind,
    })
}

pub async fn install(
    app: &AppHandle,
    state: &AppState,
    on_event: tauri::ipc::Channel<DownloadEvent>,
) -> Result<(), String> {
    stop_runtime(state).await;
    crate::refresh_tray(app);

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        #[cfg(target_os = "linux")]
        if linux_uses_native_package() {
            return install_package(app, state, on_event).await;
        }
        let update = state
            .pending_desktop_update
            .lock()
            .map_err(|_| "update_busy".to_string())?
            .take();
        if let Some(update) = update {
            return install_desktop(app, update, on_event).await;
        }
    }

    install_package(app, state, on_event).await
}

async fn prepare_pending(
    app: &AppHandle,
    state: &AppState,
    meta: &ReleaseMeta,
) -> Result<(bool, String), String> {
    clear_pending(state);

    #[cfg(target_os = "ios")]
    {
        let _ = app;
        store_package(
            state,
            PackageUpdate {
                url: RELEASES_PAGE.into(),
                sha256: String::new(),
                file_name: String::new(),
                action: PackageAction::OpenPage,
            },
        )?;
        return Ok((false, "browser".into()));
    }

    #[cfg(target_os = "android")]
    {
        let _ = app;
        let package = android_package(meta).await?;
        store_package(state, package)?;
        return Ok((install_supported(), "android".into()));
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        #[cfg(not(target_os = "linux"))]
        let _ = meta;
        #[cfg(target_os = "linux")]
        if linux_uses_native_package() {
            let package = linux_native_package(meta).await?;
            store_package(state, package)?;
            return Ok((install_supported(), "package".into()));
        }
        if !install_supported() {
            store_package(
                state,
                PackageUpdate {
                    url: RELEASES_PAGE.into(),
                    sha256: String::new(),
                    file_name: String::new(),
                    action: PackageAction::OpenPage,
                },
            )?;
            return Ok((false, "browser".into()));
        }
        match app.updater() {
            Ok(updater) => match updater.check().await {
                Ok(Some(update)) => {
                    *state
                        .pending_desktop_update
                        .lock()
                        .map_err(|_| "update_busy".to_string())? = Some(update);
                    return Ok((true, "desktop".into()));
                }
                Ok(None) => {
                    // 发布清单还没有当前平台的签名包时，退回打开发布页。
                }
                Err(err) => {
                    let _ = err;
                }
            },
            Err(_) => {}
        }
        store_package(
            state,
            PackageUpdate {
                url: RELEASES_PAGE.into(),
                sha256: String::new(),
                file_name: String::new(),
                action: PackageAction::OpenPage,
            },
        )?;
        Ok((false, "browser".into()))
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn install_desktop(
    app: &AppHandle,
    update: tauri_plugin_updater::Update,
    on_event: tauri::ipc::Channel<DownloadEvent>,
) -> Result<(), String> {
    let mut downloaded = 0_u64;
    let started = on_event.clone();
    update
        .download_and_install(
            move |chunk, total| {
                if downloaded == 0 {
                    let _ = started.send(DownloadEvent::Started {
                        content_length: total,
                    });
                }
                downloaded += chunk as u64;
                let _ = started.send(DownloadEvent::Progress {
                    downloaded,
                    content_length: total,
                });
            },
            {
                let finished = on_event.clone();
                move || {
                    let _ = finished.send(DownloadEvent::Finished);
                }
            },
        )
        .await
        .map_err(|err| format!("update_install_failed:{err}"))?;
    app.restart();
}

async fn install_package(
    app: &AppHandle,
    state: &AppState,
    on_event: tauri::ipc::Channel<DownloadEvent>,
) -> Result<(), String> {
    let package = state
        .pending_package
        .lock()
        .map_err(|_| "update_busy".to_string())?
        .clone()
        .ok_or_else(|| "update_missing".to_string())?;

    match package.action {
        PackageAction::OpenPage => {
            crate::open_external_url(RELEASES_PAGE).map_err(|err| format!("open_url_failed:{err}"))
        }
        PackageAction::AndroidApk | PackageAction::LinuxDeb | PackageAction::LinuxRpm => {
            if !install_supported() {
                return crate::open_external_url(RELEASES_PAGE)
                    .map_err(|err| format!("open_url_failed:{err}"));
            }
            let dir = update_dir(app)?;
            std::fs::create_dir_all(&dir).map_err(|err| format!("update_download_failed:{err}"))?;
            let path = dir.join(&package.file_name);
            download_file(&package.url, &path, &on_event).await?;
            verify_sha256(&path, &package.sha256)?;
            let _ = on_event.send(DownloadEvent::Finished);
            match package.action {
                PackageAction::AndroidApk => install_android_apk(&path),
                PackageAction::LinuxDeb | PackageAction::LinuxRpm => open_local_package(&path),
                PackageAction::OpenPage => Ok(()),
            }
        }
    }
}

async fn fetch_release_meta() -> Result<ReleaseMeta, String> {
    if let Ok(mut meta) = fetch_latest_json().await {
        if !meta.version.is_empty() {
            if meta.assets.is_empty() {
                if let Ok(api) = fetch_github_api().await {
                    meta.assets = api.assets;
                    if meta.notes.is_empty() {
                        meta.notes = api.notes;
                    }
                }
            }
            return Ok(meta);
        }
    }
    fetch_github_api().await
}

async fn fetch_latest_json() -> Result<ReleaseMeta, String> {
    let value = http_json(LATEST_JSON).await?;
    let version = value
        .get("version")
        .and_then(|item| item.as_str())
        .unwrap_or("")
        .to_string();
    let notes = value
        .get("notes")
        .and_then(|item| item.as_str())
        .unwrap_or("")
        .to_string();
    Ok(ReleaseMeta {
        version,
        notes,
        assets: Vec::new(),
    })
}

async fn fetch_github_api() -> Result<ReleaseMeta, String> {
    let value = http_json(API_LATEST).await?;
    let version = value
        .get("tag_name")
        .and_then(|item| item.as_str())
        .unwrap_or("")
        .to_string();
    let notes = value
        .get("body")
        .and_then(|item| item.as_str())
        .unwrap_or("")
        .to_string();
    let mut assets = Vec::new();
    if let Some(items) = value.get("assets").and_then(|item| item.as_array()) {
        for item in items {
            let name = item
                .get("name")
                .and_then(|field| field.as_str())
                .unwrap_or("")
                .to_string();
            let url = item
                .get("browser_download_url")
                .and_then(|field| field.as_str())
                .unwrap_or("")
                .to_string();
            if !name.is_empty() && !url.is_empty() {
                assets.push(ReleaseAsset { name, url });
            }
        }
    }
    if version.is_empty() {
        return Err("update_check_failed".into());
    }
    Ok(ReleaseMeta {
        version,
        notes,
        assets,
    })
}

#[cfg(target_os = "android")]
async fn android_package(meta: &ReleaseMeta) -> Result<PackageUpdate, String> {
    let version = normalize_version(&meta.version);
    let file_name = format!("LinkDir_{version}_android.apk");
    package_from_release(meta, &version, &file_name, PackageAction::AndroidApk).await
}

#[cfg(target_os = "linux")]
async fn linux_native_package(meta: &ReleaseMeta) -> Result<PackageUpdate, String> {
    let version = normalize_version(&meta.version);
    if linux_uses_rpm() {
        let fallback = format!("LinkDir-{version}-1.x86_64.rpm");
        let file_name = asset_name_ending_with(meta, ".rpm").unwrap_or(fallback);
        return package_from_release(meta, &version, &file_name, PackageAction::LinuxRpm).await;
    }
    let file_name = format!("LinkDir_{version}_amd64.deb");
    package_from_release(meta, &version, &file_name, PackageAction::LinuxDeb).await
}

#[cfg(target_os = "linux")]
fn asset_name_ending_with(meta: &ReleaseMeta, suffix: &str) -> Option<String> {
    meta.assets
        .iter()
        .find(|asset| asset.name.ends_with(suffix))
        .map(|asset| asset.name.clone())
}

#[cfg(any(target_os = "android", target_os = "linux"))]
async fn package_from_release(
    meta: &ReleaseMeta,
    version: &str,
    file_name: &str,
    action: PackageAction,
) -> Result<PackageUpdate, String> {
    let url = meta
        .assets
        .iter()
        .find(|asset| asset.name == file_name)
        .map(|asset| asset.url.clone())
        .unwrap_or_else(|| format!("{DOWNLOAD_PREFIX}/v{version}/{file_name}"));
    let sums_url = meta
        .assets
        .iter()
        .find(|asset| asset.name == "SHA256SUMS")
        .map(|asset| asset.url.clone())
        .unwrap_or_else(|| format!("{DOWNLOAD_PREFIX}/v{version}/SHA256SUMS"));
    let sums = http_text(&sums_url).await.unwrap_or_default();
    let sha256 = sha256_for_file(&sums, file_name).unwrap_or_default();
    Ok(PackageUpdate {
        url,
        sha256,
        file_name: file_name.to_string(),
        action,
    })
}

async fn download_file(
    url: &str,
    path: &Path,
    on_event: &tauri::ipc::Channel<DownloadEvent>,
) -> Result<(), String> {
    let client = download_client()?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|err| format!("update_download_failed:{err}"))?;
    if !response.status().is_success() {
        return Err(format!("update_download_failed:{}", response.status()));
    }
    let total = response.content_length();
    let _ = on_event.send(DownloadEvent::Started {
        content_length: total,
    });
    let mut file =
        std::fs::File::create(path).map_err(|err| format!("update_download_failed:{err}"))?;
    let mut downloaded = 0_u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| format!("update_download_failed:{err}"))?
    {
        use std::io::Write;
        file.write_all(&chunk)
            .map_err(|err| format!("update_download_failed:{err}"))?;
        downloaded += chunk.len() as u64;
        let _ = on_event.send(DownloadEvent::Progress {
            downloaded,
            content_length: total,
        });
    }
    Ok(())
}

fn verify_sha256(path: &Path, expected: &str) -> Result<(), String> {
    if expected.is_empty() {
        return Err("update_checksum_missing".into());
    }
    let bytes = std::fs::read(path).map_err(|err| format!("update_checksum_failed:{err}"))?;
    let actual = hex_sha256(&bytes);
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err("update_checksum_mismatch".into())
    }
}

#[cfg(any(test, target_os = "android", target_os = "linux"))]
pub fn sha256_for_file(sums: &str, file_name: &str) -> Option<String> {
    for line in sums.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.trim_start_matches('*');
        if name == file_name || name.ends_with(&format!("/{file_name}")) {
            return Some(hash.to_string());
        }
    }
    None
}

fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn http_json(url: &str) -> Result<serde_json::Value, String> {
    let text = http_text(url).await?;
    serde_json::from_str(&text).map_err(|err| format!("update_check_failed:{err}"))
}

async fn http_text(url: &str) -> Result<String, String> {
    let client = check_client()?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| format!("update_check_failed:{err}"))?;
    if !response.status().is_success() {
        return Err(format!("update_check_failed:{}", response.status()));
    }
    response
        .text()
        .await
        .map_err(|err| format!("update_check_failed:{err}"))
}

fn check_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("LinkDir/{}", current_version()))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|err| format!("update_check_failed:{err}"))
}

fn download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("LinkDir/{}", current_version()))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|err| format!("update_download_failed:{err}"))
}

fn update_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_cache_dir()
        .or_else(|_| app.path().app_data_dir())
        .map(|dir| dir.join("updates"))
        .map_err(|err| format!("update_download_failed:{err}"))
}

fn install_supported() -> bool {
    if std::env::var("LINKDIR_ALLOW_UPDATE_INSTALL")
        .ok()
        .as_deref()
        == Some("1")
    {
        return true;
    }
    #[cfg(target_os = "android")]
    {
        return true;
    }
    !cfg!(debug_assertions)
}

#[cfg(target_os = "linux")]
fn linux_uses_native_package() -> bool {
    std::env::var_os("APPIMAGE").is_none()
}

#[cfg(target_os = "linux")]
fn linux_uses_rpm() -> bool {
    if let Ok(exe) = std::env::current_exe() {
        if command_owns_path("rpm", &["-qf"], &exe) {
            return true;
        }
        if command_owns_path("dpkg", &["-S"], &exe) {
            return false;
        }
    }
    linux_os_looks_like_rpm()
}

#[cfg(target_os = "linux")]
fn command_owns_path(program: &str, args: &[&str], path: &std::path::Path) -> bool {
    std::process::Command::new(program)
        .args(args)
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn linux_os_looks_like_rpm() -> bool {
    let Ok(text) = std::fs::read_to_string("/etc/os-release") else {
        return false;
    };
    let lowered = text.to_ascii_lowercase();
    [
        "id=fedora",
        "id=rhel",
        "id=centos",
        "id=rocky",
        "id=almalinux",
        "id=ol",
        "id=opensuse",
        "id_like=fedora",
        "id_like=rhel",
        "id_like=suse",
        "id_like=\"rhel",
        "id_like=\"fedora",
        "id_like=\"suse",
    ]
    .iter()
    .any(|needle| lowered.contains(needle))
}

fn install_android_apk(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        crate::android::install_apk(&path.to_string_lossy())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = path;
        Err("android_only".into())
    }
}

fn open_local_package(path: &Path) -> Result<(), String> {
    crate::open_in_file_manager(&path.to_string_lossy())
        .map_err(|err| format!("open_path_failed:{err}"))
}

async fn stop_runtime(state: &AppState) {
    let mut inner = state.inner.lock().await;
    if let Some(session) = inner.share.take() {
        session.runtime.stop().await;
    }
    #[cfg(target_os = "android")]
    crate::android::stop_share_service();
    if let Some(session) = inner.mount.take() {
        let _ = tokio::task::spawn_blocking(move || session.handle.unmount()).await;
    }
}

fn store_package(state: &AppState, package: PackageUpdate) -> Result<(), String> {
    *state
        .pending_package
        .lock()
        .map_err(|_| "update_busy".to_string())? = Some(package);
    Ok(())
}

fn clear_pending(state: &AppState) {
    if let Ok(mut pending) = state.pending_package.lock() {
        *pending = None;
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Ok(mut pending) = state.pending_desktop_update.lock() {
        *pending = None;
    }
}

fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let core = normalize_version(raw);
    let core = core.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn normalize_version(raw: &str) -> String {
    raw.trim().trim_start_matches('v').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_release_compares_semver() {
        assert!(is_newer("0.1.3", "0.1.4"));
        assert!(is_newer("0.1.3", "v0.2.0"));
        assert!(!is_newer("0.1.3", "0.1.3"));
        assert!(!is_newer("0.1.4", "v0.1.3"));
    }

    #[test]
    fn sha256sums_finds_named_file() {
        let sums = "\
abc  LinkDir_0.1.4_android.apk
def *SHA256SUMS
# comment
0123456789abcdef  dist/LinkDir_0.1.4_amd64.deb
";
        assert_eq!(
            sha256_for_file(sums, "LinkDir_0.1.4_android.apk").as_deref(),
            Some("abc")
        );
        assert_eq!(
            sha256_for_file(sums, "LinkDir_0.1.4_amd64.deb").as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(sha256_for_file(sums, "missing.apk"), None);
    }
}
