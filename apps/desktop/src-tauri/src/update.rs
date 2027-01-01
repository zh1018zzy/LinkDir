//! 检查发布并安装更新：中文环境优先 Gitee，其他语言优先 GitHub，失败自动回退另一端。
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

/// 更新清单很小，单次请求卡住时尽快放弃并切到另一源。
const CHECK_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CHECK_REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

const GITEE_RELEASES_PAGE: &str = "https://gitee.com/hpclib/Lount/releases";
const GITHUB_RELEASES_PAGE: &str = "https://github.com/zh1018zzy/Lount/releases";
const GITEE_LATEST_JSON: &str =
    "https://gitee.com/hpclib/Lount/releases/download/latest/latest.json";
const GITHUB_LATEST_JSON: &str =
    "https://github.com/zh1018zzy/Lount/releases/latest/download/latest.json";
const API_LATEST: &str = "https://api.github.com/repos/zh1018zzy/Lount/releases/latest";
const GITEE_DOWNLOAD_PREFIX: &str = "https://gitee.com/hpclib/Lount/releases/download";
const GITHUB_DOWNLOAD_PREFIX: &str = "https://github.com/zh1018zzy/Lount/releases/download";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum UpdateSource {
    Gitee,
    #[default]
    GitHub,
}

impl UpdateSource {
    fn releases_page(self) -> &'static str {
        match self {
            UpdateSource::Gitee => GITEE_RELEASES_PAGE,
            UpdateSource::GitHub => GITHUB_RELEASES_PAGE,
        }
    }

    #[cfg_attr(
        not(any(target_os = "android", target_os = "linux")),
        allow(dead_code)
    )]
    fn download_prefix(self) -> &'static str {
        match self {
            UpdateSource::Gitee => GITEE_DOWNLOAD_PREFIX,
            UpdateSource::GitHub => GITHUB_DOWNLOAD_PREFIX,
        }
    }
}

/// 中文界面优先 Gitee，其余优先 GitHub；`LOUNT_UPDATE_SOURCE` 可强制指定。
fn source_choice(locale: &str, override_value: Option<&str>) -> UpdateSource {
    if let Some(value) = override_value {
        match value.trim().to_ascii_lowercase().as_str() {
            "gitee" => return UpdateSource::Gitee,
            "github" => return UpdateSource::GitHub,
            _ => {}
        }
    }
    if locale.trim().to_ascii_lowercase().starts_with("zh") {
        UpdateSource::Gitee
    } else {
        UpdateSource::GitHub
    }
}

fn preferred_source(locale: &str) -> UpdateSource {
    let override_value = std::env::var("LOUNT_UPDATE_SOURCE").ok();
    source_choice(locale, override_value.as_deref())
}

/// 更新清单按首选源在前排列，另一端作为回退。
fn manifest_order(preferred: UpdateSource) -> [(&'static str, UpdateSource); 2] {
    match preferred {
        UpdateSource::Gitee => [
            (GITEE_LATEST_JSON, UpdateSource::Gitee),
            (GITHUB_LATEST_JSON, UpdateSource::GitHub),
        ],
        UpdateSource::GitHub => [
            (GITHUB_LATEST_JSON, UpdateSource::GitHub),
            (GITEE_LATEST_JSON, UpdateSource::Gitee),
        ],
    }
}

fn app_preferred_source(state: &AppState) -> UpdateSource {
    let locale = state
        .locale
        .lock()
        .map(|value| value.clone())
        .unwrap_or_else(|_| crate::i18n::detect_locale());
    preferred_source(&locale)
}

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
    pub release_url: String,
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
    #[cfg_attr(not(any(target_os = "android", target_os = "linux")), allow(dead_code))]
    source: UpdateSource,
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
    if std::env::var("LOUNT_UPDATE_CHECK").ok().as_deref() == Some("1") {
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
    let preferred = app_preferred_source(state);
    let meta = fetch_release_meta(preferred).await?;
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
            release_url: meta.source.releases_page().into(),
        });
    }

    let release_url = meta.source.releases_page().to_string();
    let (can_install, install_kind) = prepare_pending(app, state, &meta).await?;
    Ok(UpdateCheck {
        current_version: current,
        latest_version: normalize_version(&meta.version),
        available: true,
        notes: meta.notes,
        can_install,
        install_kind,
        release_url,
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
    // 后续下载/跳转都跟着真正拿到清单的源走（meta.source），避免再次请求已经失败的那一端。

    #[cfg(target_os = "ios")]
    {
        let _ = app;
        store_package(
            state,
            PackageUpdate {
                url: meta.source.releases_page().into(),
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
                    url: meta.source.releases_page().into(),
                    sha256: String::new(),
                    file_name: String::new(),
                    action: PackageAction::OpenPage,
                },
            )?;
            return Ok((false, "browser".into()));
        }
        // 端点顺序跟随实际可用的清单源，Tauri updater 会依次尝试，首个有效清单生效。
        let endpoints: Vec<tauri::Url> = manifest_order(meta.source)
            .into_iter()
            .filter_map(|(url, _)| tauri::Url::parse(url).ok())
            .collect();
        let updater = app
            .updater_builder()
            .endpoints(endpoints)
            .ok()
            .and_then(|builder| builder.build().ok());
        if let Some(updater) = updater {
            match updater.check().await {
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
            }
        }
        store_package(
            state,
            PackageUpdate {
                url: meta.source.releases_page().into(),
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
            crate::open_external_url(&package.url).map_err(|err| format!("open_url_failed:{err}"))
        }
        PackageAction::AndroidApk | PackageAction::LinuxDeb | PackageAction::LinuxRpm => {
            if !install_supported() {
                let page = app_preferred_source(state).releases_page();
                return crate::open_external_url(page)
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

async fn fetch_release_meta(preferred: UpdateSource) -> Result<ReleaseMeta, String> {
    fetch_release_meta_order(&manifest_order(preferred)).await
}

/// 按给定顺序尝试清单地址，第一个有效结果生效；全失败时退回 GitHub API。
async fn fetch_release_meta_order(order: &[(&str, UpdateSource)]) -> Result<ReleaseMeta, String> {
    for &(url, source) in order {
        if let Ok(meta) = fetch_latest_json(url, source).await {
            if meta.version.is_empty() {
                continue;
            }
            // 只有需要资产清单的平台才额外查 GitHub API：Android 走 Gitee 时
            // 可以直接拼 Gitee 下载地址，不必再等一次容易超时的 GitHub 请求。
            #[cfg(any(target_os = "android", target_os = "linux"))]
            let meta = {
                let mut meta = meta;
                #[cfg(target_os = "android")]
                let wants_assets = source == UpdateSource::GitHub;
                #[cfg(target_os = "linux")]
                let wants_assets = true;
                if wants_assets && meta.assets.is_empty() {
                    if let Ok(api) = fetch_github_api().await {
                        meta.assets = api.assets;
                        if meta.notes.is_empty() {
                            meta.notes = api.notes;
                        }
                    }
                }
                meta
            };
            return Ok(meta);
        }
    }
    fetch_github_api().await
}

async fn fetch_latest_json(url: &str, source: UpdateSource) -> Result<ReleaseMeta, String> {
    let value = http_json(url).await?;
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
        source,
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
        source: UpdateSource::GitHub,
    })
}

#[cfg(target_os = "android")]
async fn android_package(meta: &ReleaseMeta) -> Result<PackageUpdate, String> {
    let version = normalize_version(&meta.version);
    let file_name = format!("Lount_{version}_android.apk");
    package_from_release(meta, &version, &file_name, PackageAction::AndroidApk).await
}

#[cfg(target_os = "linux")]
async fn linux_native_package(meta: &ReleaseMeta) -> Result<PackageUpdate, String> {
    let version = normalize_version(&meta.version);
    if linux_uses_rpm() {
        let fallback = format!("Lount-{version}-1.x86_64.rpm");
        let file_name = asset_name_ending_with(meta, ".rpm").unwrap_or(fallback);
        return package_from_release(meta, &version, &file_name, PackageAction::LinuxRpm).await;
    }
    let file_name = format!("Lount_{version}_amd64.deb");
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
    // Gitee 只镜像了 Android APK；Linux 包始终从 GitHub 下载。
    let gitee_mirror =
        meta.source == UpdateSource::Gitee && matches!(action, PackageAction::AndroidApk);
    let prefix = if gitee_mirror {
        UpdateSource::Gitee.download_prefix()
    } else {
        UpdateSource::GitHub.download_prefix()
    };
    let url = if gitee_mirror {
        format!("{prefix}/v{version}/{file_name}")
    } else {
        meta.assets
            .iter()
            .find(|asset| asset.name == file_name)
            .map(|asset| asset.url.clone())
            .unwrap_or_else(|| format!("{prefix}/v{version}/{file_name}"))
    };
    let sums = if gitee_mirror {
        match http_text(&format!("{prefix}/v{version}/SHA256SUMS")).await {
            Ok(text) if !text.trim().is_empty() => text,
            // 旧版本或镜像漏传校验文件时回 GitHub 取，不因为校验缺失挡住更新。
            _ => http_text(&format!(
                "{}/v{version}/SHA256SUMS",
                UpdateSource::GitHub.download_prefix()
            ))
            .await
            .unwrap_or_default(),
        }
    } else {
        let sums_url = meta
            .assets
            .iter()
            .find(|asset| asset.name == "SHA256SUMS")
            .map(|asset| asset.url.clone())
            .unwrap_or_else(|| format!("{prefix}/v{version}/SHA256SUMS"));
        http_text(&sums_url).await.unwrap_or_default()
    };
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
        .user_agent(format!("Lount/{}", current_version()))
        .connect_timeout(CHECK_CONNECT_TIMEOUT)
        .timeout(CHECK_REQUEST_TIMEOUT)
        .build()
        .map_err(|err| format!("update_check_failed:{err}"))
}

fn download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("Lount/{}", current_version()))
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
    if std::env::var("LOUNT_ALLOW_UPDATE_INSTALL")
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
abc  Lount_0.1.4_android.apk
def *SHA256SUMS
# comment
0123456789abcdef  dist/Lount_0.1.4_amd64.deb
";
        assert_eq!(
            sha256_for_file(sums, "Lount_0.1.4_android.apk").as_deref(),
            Some("abc")
        );
        assert_eq!(
            sha256_for_file(sums, "Lount_0.1.4_amd64.deb").as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(sha256_for_file(sums, "missing.apk"), None);
    }

    #[test]
    fn update_source_follows_language() {
        assert_eq!(source_choice("zh-CN", None), UpdateSource::Gitee);
        assert_eq!(source_choice("zh-TW", None), UpdateSource::Gitee);
        assert_eq!(source_choice("en", None), UpdateSource::GitHub);
        assert_eq!(source_choice("en-US", None), UpdateSource::GitHub);
        assert_eq!(source_choice("ja-JP", None), UpdateSource::GitHub);
    }

    #[test]
    fn update_source_can_be_overridden() {
        assert_eq!(
            source_choice("en", Some("gitee")),
            UpdateSource::Gitee
        );
        assert_eq!(
            source_choice("zh-CN", Some(" GitHub ")),
            UpdateSource::GitHub
        );
        assert_eq!(source_choice("zh-CN", Some("other")), UpdateSource::Gitee);
    }

    #[test]
    fn manifest_order_falls_back_to_other_host() {
        let gitee_first = manifest_order(UpdateSource::Gitee);
        assert_eq!(gitee_first[0].1, UpdateSource::Gitee);
        assert_eq!(gitee_first[1].1, UpdateSource::GitHub);
        assert_eq!(gitee_first[0].0, GITEE_LATEST_JSON);

        let github_first = manifest_order(UpdateSource::GitHub);
        assert_eq!(github_first[0].1, UpdateSource::GitHub);
        assert_eq!(github_first[1].1, UpdateSource::Gitee);
        assert_eq!(github_first[0].0, GITHUB_LATEST_JSON);
    }

    #[test]
    fn release_page_matches_source() {
        assert_eq!(
            UpdateSource::Gitee.releases_page(),
            "https://gitee.com/hpclib/Lount/releases"
        );
        assert_eq!(
            UpdateSource::GitHub.releases_page(),
            "https://github.com/zh1018zzy/Lount/releases"
        );
    }

    // 以下测试会访问真实网络，默认忽略；用
    // `cargo test -p lount-desktop --lib -- --ignored --nocapture --test-threads=1` 运行。
    const DEAD_MANIFEST: &str = "http://127.0.0.1:9/latest.json";

    async fn github_manifest_with_retry() -> ReleaseMeta {
        let mut last_error = String::new();
        for attempt in 1..=3 {
            match fetch_latest_json(GITHUB_LATEST_JSON, UpdateSource::GitHub).await {
                Ok(meta) if !meta.version.is_empty() => return meta,
                Ok(_) => last_error = "版本为空".into(),
                Err(err) => last_error = err,
            }
            println!("GitHub 清单第 {attempt} 次失败: {last_error}");
        }
        panic!("GitHub 清单连续 3 次不可用: {last_error}");
    }

    #[tokio::test]
    #[ignore = "真实网络"]
    async fn real_network_chinese_prefers_gitee() {
        let meta = fetch_release_meta(UpdateSource::Gitee)
            .await
            .expect("中文首选应能读到 Gitee 清单");
        println!(
            "[真实网络] 中文首选 -> source={:?} version={}",
            meta.source, meta.version
        );
        assert_eq!(meta.source, UpdateSource::Gitee);
        assert!(!meta.version.is_empty());
    }

    #[tokio::test]
    #[ignore = "真实网络"]
    async fn real_network_github_manifest() {
        let meta = github_manifest_with_retry().await;
        println!(
            "[真实网络] GitHub 清单 -> source={:?} version={}",
            meta.source, meta.version
        );
        assert_eq!(meta.source, UpdateSource::GitHub);
        assert!(!meta.version.is_empty());
    }

    #[tokio::test]
    #[ignore = "真实网络"]
    async fn real_network_english_prefers_github() {
        let mut last = String::new();
        for attempt in 1..=3 {
            match fetch_release_meta(UpdateSource::GitHub).await {
                Ok(meta) if meta.source == UpdateSource::GitHub && !meta.version.is_empty() => {
                    println!(
                        "[真实网络] 英文首选 -> source={:?} version={}",
                        meta.source, meta.version
                    );
                    return;
                }
                Ok(meta) => last = format!("回落到 {:?}（version={}）", meta.source, meta.version),
                Err(err) => last = err,
            }
            println!("[真实网络] 第 {attempt} 次未命中 GitHub: {last}");
        }
        panic!("英文首选连续 3 次未由 GitHub 提供清单: {last}");
    }

    #[tokio::test]
    #[ignore = "真实网络"]
    async fn real_network_falls_back_to_github() {
        let order = [
            (DEAD_MANIFEST, UpdateSource::Gitee),
            (GITHUB_LATEST_JSON, UpdateSource::GitHub),
        ];
        let mut last = String::new();
        for attempt in 1..=3 {
            match fetch_release_meta_order(&order).await {
                Ok(meta) if meta.source == UpdateSource::GitHub && !meta.version.is_empty() => {
                    println!(
                        "[真实网络] Gitee 不可达 -> 回退 GitHub 成功: version={}",
                        meta.version
                    );
                    return;
                }
                Ok(meta) => last = format!("source={:?} version={}", meta.source, meta.version),
                Err(err) => last = err,
            }
            println!("[真实网络] 第 {attempt} 次回退 GitHub 未成功: {last}");
        }
        panic!("Gitee 不可达时回退 GitHub 失败: {last}");
    }

    #[tokio::test]
    #[ignore = "耗时约 8 秒：验证无响应清单请求在超时上限内放弃"]
    async fn hanging_manifest_gives_up_at_request_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定本地监听");
        let addr = listener.local_addr().expect("本地地址");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                match listener.accept().await {
                    // 接受连接但不返回任何响应，模拟卡死的更新源。
                    Ok((stream, _)) => held.push(stream),
                    Err(_) => break,
                }
            }
        });
        let url = format!("http://{addr}/latest.json");
        let started = std::time::Instant::now();
        let result = fetch_latest_json(&url, UpdateSource::Gitee).await;
        let elapsed = started.elapsed();
        server.abort();
        println!(
            "[超时验证] 无响应端点耗时 {:?}，结果 {:?}",
            elapsed,
            result.as_ref().map(|meta| meta.version.as_str())
        );
        assert!(result.is_err(), "无响应端点应返回错误");
        assert!(
            elapsed >= Duration::from_secs(7) && elapsed < Duration::from_secs(11),
            "应在 8 秒总超时附近放弃，实际 {elapsed:?}"
        );
    }

    #[tokio::test]
    #[ignore = "真实网络"]
    async fn real_network_falls_back_to_gitee() {
        let meta = fetch_release_meta_order(&[
            (DEAD_MANIFEST, UpdateSource::GitHub),
            (GITEE_LATEST_JSON, UpdateSource::Gitee),
        ])
        .await
        .expect("回退 Gitee 应成功");
        println!(
            "[真实网络] GitHub 不可达 -> 回退 Gitee 成功: source={:?} version={}",
            meta.source, meta.version
        );
        assert_eq!(meta.source, UpdateSource::Gitee);
        assert!(!meta.version.is_empty());
    }
}
