//! 手机访问端会话。界面和系统文件扩展共用这一份连接。

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use linkdir_core::{ClientKind, Invite, RemoteShare};
use linkdir_proto::DirEntry;
use serde::Serialize;
use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static UPLOADS: LazyLock<Mutex<HashMap<String, UploadState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        storage_dir: None,
        share: None,
        invite: String::new(),
        share_name: String::new(),
        last_error: String::new(),
        seen_generation: HashMap::new(),
        opened: HashMap::new(),
    })
});

struct State {
    storage_dir: Option<PathBuf>,
    share: Option<RemoteShare>,
    invite: String,
    share_name: String,
    last_error: String,
    seen_generation: HashMap<String, u64>,
    opened: HashMap<String, OpenedCopy>,
}

struct OpenedCopy {
    local: PathBuf,
    size: u64,
    modified_ms: u128,
}

struct UploadState {
    remote: String,
    local: PathBuf,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    modified_unix_ms: u64,
    generation: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub written: Vec<String>,
}

pub struct ClientStatus {
    pub active: bool,
    pub share_name: String,
    pub invite: String,
    pub path: String,
    pub rtt_ms: Option<u32>,
    pub writable: bool,
}

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| Runtime::new().expect("无法启动手机访问运行时"))
}

fn invite_file(dir: &std::path::Path) -> PathBuf {
    dir.join("linkdir-invite.txt")
}

pub fn set_storage_dir(dir: impl Into<PathBuf>) {
    let mut state = STATE.lock().expect("手机会话锁");
    state.storage_dir = Some(dir.into());
}

pub fn connect(raw: &str) -> Result<ClientStatus, String> {
    let invite = Invite::parse(raw).map_err(|err| err.to_string())?;
    let share = runtime()
        .block_on(RemoteShare::connect_as(invite, 2, ClientKind::Mobile))
        .map_err(|err| format!("connect_failed:{err}"))?;
    let share_name = share.share_name.clone();
    let mut state = STATE.lock().expect("手机会话锁");
    if let Some(dir) = &state.storage_dir {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(invite_file(dir), raw);
    }
    state.share = Some(share);
    state.invite = raw.to_string();
    state.share_name = share_name.clone();
    state.last_error.clear();
    state.seen_generation.clear();
    state.opened.clear();
    let link = state
        .share
        .as_ref()
        .map(|share| share.link_status())
        .unwrap_or_else(linkdir_core::LinkStatus::unknown);
    Ok(ClientStatus {
        active: true,
        share_name,
        invite: raw.to_string(),
        path: link.path,
        rtt_ms: link.rtt_ms,
        writable: state
            .share
            .as_ref()
            .map(|share| share.writable)
            .unwrap_or(true),
    })
}

pub fn restore() -> Result<ClientStatus, String> {
    let path = {
        let state = STATE.lock().expect("手机会话锁");
        if state.share.is_some() {
            let link = state
                .share
                .as_ref()
                .map(|share| share.link_status())
                .unwrap_or_else(linkdir_core::LinkStatus::unknown);
            return Ok(ClientStatus {
                active: true,
                share_name: state.share_name.clone(),
                invite: state.invite.clone(),
                path: link.path,
                rtt_ms: link.rtt_ms,
                writable: state
                    .share
                    .as_ref()
                    .map(|share| share.writable)
                    .unwrap_or(true),
            });
        }
        state.storage_dir.as_ref().map(|dir| invite_file(dir))
    };
    let Some(path) = path else {
        return Err("invite_missing".into());
    };
    let raw = std::fs::read_to_string(path).map_err(|_| "invite_missing".to_string())?;
    connect(raw.trim())
}

pub fn disconnect() {
    let mut state = STATE.lock().expect("手机会话锁");
    if let Some(dir) = &state.storage_dir {
        let _ = std::fs::remove_file(invite_file(dir));
    }
    state.share = None;
    state.invite.clear();
    state.share_name.clear();
    state.seen_generation.clear();
    state.opened.clear();
}

pub fn status() -> ClientStatus {
    let state = STATE.lock().expect("手机会话锁");
    let link = state
        .share
        .as_ref()
        .map(|share| share.link_status())
        .unwrap_or_else(linkdir_core::LinkStatus::unknown);
    ClientStatus {
        active: state.share.is_some(),
        share_name: state.share_name.clone(),
        invite: state.invite.clone(),
        path: if state.share.is_some() {
            link.path
        } else {
            String::new()
        },
        rtt_ms: if state.share.is_some() {
            link.rtt_ms
        } else {
            None
        },
        writable: state
            .share
            .as_ref()
            .map(|share| share.writable)
            .unwrap_or(true),
    }
}

/// 当前共享是否允许修改。未连接时按可读写处理，系统文件入口据此隐藏写操作。
pub fn share_writable() -> bool {
    STATE
        .lock()
        .expect("手机会话锁")
        .share
        .as_ref()
        .map(|share| share.writable)
        .unwrap_or(true)
}

fn require_writable() -> Result<(), String> {
    if share_writable() {
        Ok(())
    } else {
        Err("read_only".into())
    }
}

pub fn list(path: &str) -> Result<Vec<DirEntry>, String> {
    let entries = {
        let state = STATE.lock().expect("手机会话锁");
        let share = state.share.as_ref().ok_or("client_not_connected")?;
        runtime()
            .block_on(share.list(path))
            .map_err(|err| err.to_string())?
    };
    let mut state = STATE.lock().expect("手机会话锁");
    for entry in &entries {
        if !entry.is_dir {
            state
                .seen_generation
                .insert(entry.path.clone(), entry.generation);
        }
    }
    Ok(entries)
}

pub fn stat(path: &str) -> Result<DirEntry, String> {
    let entry = {
        let state = STATE.lock().expect("手机会话锁");
        let share = state.share.as_ref().ok_or("client_not_connected")?;
        runtime()
            .block_on(share.stat(path))
            .map_err(|err| err.to_string())?
    };
    if !entry.is_dir {
        STATE
            .lock()
            .expect("手机会话锁")
            .seen_generation
            .insert(entry.path.clone(), entry.generation);
    }
    Ok(entry)
}

pub fn mkdir(path: &str) -> Result<(), String> {
    require_writable()?;
    let state = STATE.lock().expect("手机会话锁");
    let share = state.share.as_ref().ok_or("client_not_connected")?;
    runtime()
        .block_on(share.mkdir(path))
        .map_err(|err| err.to_string())
}

pub fn unlink(path: &str) -> Result<(), String> {
    require_writable()?;
    let state = STATE.lock().expect("手机会话锁");
    let share = state.share.as_ref().ok_or("client_not_connected")?;
    runtime()
        .block_on(share.unlink(path))
        .map_err(|err| err.to_string())?;
    drop(state);
    STATE.lock().expect("手机会话锁").opened.remove(path);
    Ok(())
}

pub fn rename(from: &str, to: &str) -> Result<(), String> {
    require_writable()?;
    let state = STATE.lock().expect("手机会话锁");
    let share = state.share.as_ref().ok_or("client_not_connected")?;
    runtime()
        .block_on(share.rename(from, to, false))
        .map_err(|err| err.to_string())?;
    drop(state);
    let mut state = STATE.lock().expect("手机会话锁");
    if let Some(opened) = state.opened.remove(from) {
        state.opened.insert(to.to_string(), opened);
    }
    if let Some(generation) = state.seen_generation.remove(from) {
        state.seen_generation.insert(to.to_string(), generation);
    }
    Ok(())
}

pub fn join_remote(dir: &str, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err("invalid_name".into());
    }
    if dir.is_empty() {
        Ok(name.to_string())
    } else {
        Ok(format!("{dir}/{name}"))
    }
}

pub fn read_to(remote: &str, local: &str) -> Result<(), String> {
    let bytes = read_all(remote)?;
    if let Some(parent) = std::path::Path::new(local).parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("read_failed:{err}"))?;
    }
    std::fs::write(local, bytes).map_err(|err| format!("read_failed:{err}"))
}

pub fn write_from(local: &str, remote: &str) -> Result<(), String> {
    let bytes = std::fs::read(local).map_err(|err| err.to_string())?;
    write_all(remote, &bytes)
}

pub fn write_bytes(remote: &str, bytes: &[u8]) -> Result<(), String> {
    write_all(remote, bytes)
}

pub fn upload_from(local: &str, dir: &str) -> Result<String, String> {
    let name = Path::new(local)
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| "invalid_name".to_string())?;
    let remote = join_remote(dir, name)?;
    write_from(local, &remote)?;
    Ok(remote)
}

pub fn upload_begin(dir: &str, name: &str) -> Result<String, String> {
    require_writable()?;
    let remote = join_remote(dir, name)?;
    let id = format!(
        "{}-{}",
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_millis())
            .unwrap_or(0),
        remote.replace('/', "_")
    );
    let local = upload_dir()?.join(&id);
    if let Some(parent) = local.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::write(&local, []).map_err(|err| err.to_string())?;
    UPLOADS
        .lock()
        .expect("上传锁")
        .insert(id.clone(), UploadState { remote, local });
    Ok(id)
}

pub fn upload_append(id: &str, bytes: &[u8]) -> Result<(), String> {
    let local = {
        let uploads = UPLOADS.lock().expect("上传锁");
        uploads
            .get(id)
            .map(|item| item.local.clone())
            .ok_or_else(|| "upload_missing".to_string())?
    };
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&local)
        .map_err(|err| err.to_string())?;
    file.write_all(bytes).map_err(|err| err.to_string())
}

pub fn upload_finish(id: &str) -> Result<String, String> {
    let state = UPLOADS
        .lock()
        .expect("上传锁")
        .remove(id)
        .ok_or_else(|| "upload_missing".to_string())?;
    let result = write_from(&state.local.display().to_string(), &state.remote);
    let _ = std::fs::remove_file(&state.local);
    result?;
    Ok(state.remote)
}

fn upload_dir() -> Result<PathBuf, String> {
    let dir = STATE
        .lock()
        .expect("手机会话锁")
        .storage_dir
        .clone()
        .unwrap_or_else(std::env::temp_dir)
        .join("linkdir-upload");
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    Ok(dir)
}

pub fn prepare_open(remote: &str) -> Result<String, String> {
    let local = cache_path(remote)?;
    let local_text = local.display().to_string();
    read_to(remote, &local_text)?;
    remember_open(remote, &local)?;
    Ok(local_text)
}

pub fn sync_opened() -> Result<SyncReport, String> {
    let pending: Vec<(String, PathBuf, u64, u128)> = {
        let state = STATE.lock().expect("手机会话锁");
        state
            .opened
            .iter()
            .map(|(remote, opened)| {
                (
                    remote.clone(),
                    opened.local.clone(),
                    opened.size,
                    opened.modified_ms,
                )
            })
            .collect()
    };
    let mut written = Vec::new();
    for (remote, local, size, modified_ms) in pending {
        let (next_size, next_modified) = local_fingerprint(&local)?;
        if next_size == size && next_modified == modified_ms {
            continue;
        }
        write_from(&local.display().to_string(), &remote)?;
        remember_open(&remote, &local)?;
        written.push(remote);
    }
    Ok(SyncReport { written })
}

fn read_all(remote: &str) -> Result<Vec<u8>, String> {
    let (bytes, generation) = {
        let state = STATE.lock().expect("手机会话锁");
        let share = state.share.as_ref().ok_or("client_not_connected")?;
        runtime()
            .block_on(async {
                let stat = share.stat(remote).await?;
                if stat.is_dir {
                    return Err(linkdir_core::CoreError::Other("is_directory".into()));
                }
                let mut out = Vec::new();
                let mut offset = 0u64;
                while offset < stat.size || (stat.size == 0 && offset == 0) {
                    if stat.size == 0 {
                        break;
                    }
                    let len = (stat.size - offset).min(1024 * 1024) as u32;
                    let chunk = share.read_at(remote, offset, len).await?;
                    if chunk.is_empty() {
                        break;
                    }
                    offset += chunk.len() as u64;
                    out.extend_from_slice(&chunk);
                }
                Ok((out, stat.generation))
            })
            .map_err(|err| err.to_string())?
    };
    STATE
        .lock()
        .expect("手机会话锁")
        .seen_generation
        .insert(remote.to_string(), generation);
    Ok(bytes)
}

fn write_all(remote: &str, bytes: &[u8]) -> Result<(), String> {
    require_writable()?;
    let expected = STATE
        .lock()
        .expect("手机会话锁")
        .seen_generation
        .get(remote)
        .copied();
    {
        let state = STATE.lock().expect("手机会话锁");
        let share = state.share.as_ref().ok_or("client_not_connected")?;
        runtime()
            .block_on(async { share.put_bytes_expecting(remote, bytes, expected).await })
            .map_err(|err: linkdir_core::CoreError| err.to_string())?;
    }
    if let Ok(entry) = stat(remote) {
        STATE
            .lock()
            .expect("手机会话锁")
            .seen_generation
            .insert(remote.to_string(), entry.generation);
    }
    Ok(())
}

fn list_json(path: &str) -> Result<String, String> {
    let entries = list(path)?;
    let listed: Vec<ListedEntry> = entries
        .into_iter()
        .map(|entry| ListedEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            size: entry.size,
            modified_unix_ms: entry.modified_unix_ms,
            generation: entry.generation,
        })
        .collect();
    serde_json::to_string(&listed).map_err(|err| err.to_string())
}

fn local_cache_root() -> PathBuf {
    STATE
        .lock()
        .expect("手机会话锁")
        .storage_dir
        .clone()
        .unwrap_or_else(std::env::temp_dir)
}

fn cache_path(remote: &str) -> Result<PathBuf, String> {
    // Android 上系统临时目录经常不存在，打开用的副本必须落在应用自己的存储里。
    let root = local_cache_root().join("linkdir-open");
    let mut path = root.clone();
    for part in remote.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("invalid_path".into());
        }
        path.push(part);
    }
    if path == root {
        return Err("invalid_path".into());
    }
    Ok(path)
}

fn local_fingerprint(path: &Path) -> Result<(u64, u128), String> {
    let meta = std::fs::metadata(path).map_err(|err| format!("read_failed:{err}"))?;
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    Ok((meta.len(), modified_ms))
}

fn remember_open(remote: &str, local: &Path) -> Result<(), String> {
    let (size, modified_ms) = local_fingerprint(local)?;
    STATE.lock().expect("手机会话锁").opened.insert(
        remote.to_string(),
        OpenedCopy {
            local: local.to_path_buf(),
            size,
            modified_ms,
        },
    );
    Ok(())
}

fn set_error(message: String) {
    if let Ok(mut state) = STATE.lock() {
        state.last_error = message;
    }
}

fn c_string(value: String) -> *mut c_char {
    CString::new(value)
        .unwrap_or_else(|_| CString::new("").unwrap())
        .into_raw()
}

unsafe fn c_str<'a>(ptr: *const c_char) -> Result<&'a str, String> {
    if ptr.is_null() {
        return Err("invalid_path".into());
    }
    CStr::from_ptr(ptr)
        .to_str()
        .map_err(|_| "invalid_path".into())
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_set_storage_dir(path: *const c_char) -> c_int {
    match c_str(path) {
        Ok(path) => {
            set_storage_dir(path);
            0
        }
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_connect(invite: *const c_char) -> c_int {
    match c_str(invite).and_then(connect) {
        Ok(_) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_restore() -> c_int {
    match restore() {
        Ok(_) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_stat_json(path: *const c_char) -> *mut c_char {
    let path = match c_str(path) {
        Ok(path) => path,
        Err(err) => {
            set_error(err);
            return std::ptr::null_mut();
        }
    };
    match stat(path) {
        Ok(entry) => {
            let listed = ListedEntry {
                name: entry.name,
                path: entry.path,
                is_dir: entry.is_dir,
                size: entry.size,
                modified_unix_ms: entry.modified_unix_ms,
                generation: entry.generation,
            };
            match serde_json::to_string(&listed) {
                Ok(json) => c_string(json),
                Err(err) => {
                    set_error(err.to_string());
                    std::ptr::null_mut()
                }
            }
        }
        Err(err) => {
            set_error(err);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_mkdir(path: *const c_char) -> c_int {
    match c_str(path).and_then(mkdir) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_unlink(path: *const c_char) -> c_int {
    match c_str(path).and_then(unlink) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_rename(from: *const c_char, to: *const c_char) -> c_int {
    let result = c_str(from).and_then(|from| c_str(to).map(|to| (from, to)));
    match result.and_then(|(from, to)| rename(from, to)) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_list_json(path: *const c_char) -> *mut c_char {
    let path = match c_str(path) {
        Ok(path) => path,
        Err(err) => {
            set_error(err);
            return std::ptr::null_mut();
        }
    };
    match list_json(path) {
        Ok(json) => c_string(json),
        Err(err) => {
            set_error(err);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_read_to(remote: *const c_char, local: *const c_char) -> c_int {
    let result = c_str(remote).and_then(|remote| c_str(local).map(|local| (remote, local)));
    match result.and_then(|(remote, local)| read_to(remote, local)) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_write_from(local: *const c_char, remote: *const c_char) -> c_int {
    let result = c_str(local).and_then(|local| c_str(remote).map(|remote| (local, remote)));
    match result.and_then(|(local, remote)| write_from(local, remote)) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_writable() -> c_int {
    if share_writable() {
        1
    } else {
        0
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_last_error() -> *mut c_char {
    let message = STATE
        .lock()
        .map(|state| state.last_error.clone())
        .unwrap_or_default();
    c_string(message)
}

#[no_mangle]
pub unsafe extern "C" fn linkdir_free_string(value: *mut c_char) {
    if !value.is_null() {
        drop(CString::from_raw(value));
    }
}

#[cfg(target_os = "android")]
pub fn keep_android_jni() {
    let markers = [
        android::Java_app_linkdir_desktop_LinkDirNative_setStorage as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_restore as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_listJson as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_readTo as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_writeFrom as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_mkdir as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_unlink as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_rename as *const (),
        android::Java_app_linkdir_desktop_LinkDirNative_writable as *const (),
    ];
    std::hint::black_box(markers);
}

#[cfg(target_os = "android")]
mod android {
    use jni::objects::{JClass, JString};
    use jni::sys::{jint, jstring};
    use jni::JNIEnv;

    fn java_string(env: &mut JNIEnv, value: JString) -> Option<String> {
        env.get_string(&value).ok().map(|text| text.into())
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_setStorage(
        mut env: JNIEnv,
        _class: JClass,
        path: JString,
    ) -> jint {
        let Some(path) = java_string(&mut env, path) else {
            return 1;
        };
        crate::set_storage_dir(path);
        0
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_restore(
        _env: JNIEnv,
        _class: JClass,
    ) -> jint {
        match crate::restore() {
            Ok(_) => 0,
            Err(err) => {
                crate::set_error(err);
                1
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_listJson(
        mut env: JNIEnv,
        _class: JClass,
        path: JString,
    ) -> jstring {
        let Some(path) = java_string(&mut env, path) else {
            return std::ptr::null_mut();
        };
        match crate::list(&path).and_then(|entries| {
            let listed: Vec<crate::ListedEntry> = entries
                .into_iter()
                .map(|entry| crate::ListedEntry {
                    name: entry.name,
                    path: entry.path,
                    is_dir: entry.is_dir,
                    size: entry.size,
                    modified_unix_ms: entry.modified_unix_ms,
                    generation: entry.generation,
                })
                .collect();
            serde_json::to_string(&listed).map_err(|err| err.to_string())
        }) {
            Ok(json) => env
                .new_string(json)
                .map(|value| value.into_raw())
                .unwrap_or(std::ptr::null_mut()),
            Err(err) => {
                crate::set_error(err);
                std::ptr::null_mut()
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_readTo(
        mut env: JNIEnv,
        _class: JClass,
        remote: JString,
        local: JString,
    ) -> jint {
        let (Some(remote), Some(local)) =
            (java_string(&mut env, remote), java_string(&mut env, local))
        else {
            return 1;
        };
        match crate::read_to(&remote, &local) {
            Ok(()) => 0,
            Err(err) => {
                crate::set_error(err);
                1
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_writeFrom(
        mut env: JNIEnv,
        _class: JClass,
        local: JString,
        remote: JString,
    ) -> jint {
        let (Some(local), Some(remote)) =
            (java_string(&mut env, local), java_string(&mut env, remote))
        else {
            return 1;
        };
        match crate::write_from(&local, &remote) {
            Ok(()) => 0,
            Err(err) => {
                crate::set_error(err);
                1
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_mkdir(
        mut env: JNIEnv,
        _class: JClass,
        path: JString,
    ) -> jint {
        let Some(path) = java_string(&mut env, path) else {
            return 1;
        };
        match crate::mkdir(&path) {
            Ok(()) => 0,
            Err(err) => {
                crate::set_error(err);
                1
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_unlink(
        mut env: JNIEnv,
        _class: JClass,
        path: JString,
    ) -> jint {
        let Some(path) = java_string(&mut env, path) else {
            return 1;
        };
        match crate::unlink(&path) {
            Ok(()) => 0,
            Err(err) => {
                crate::set_error(err);
                1
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_rename(
        mut env: JNIEnv,
        _class: JClass,
        from: JString,
        to: JString,
    ) -> jint {
        let (Some(from), Some(to)) = (java_string(&mut env, from), java_string(&mut env, to))
        else {
            return 1;
        };
        match crate::rename(&from, &to) {
            Ok(()) => 0,
            Err(err) => {
                crate::set_error(err);
                1
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdir_desktop_LinkDirNative_writable(
        _env: JNIEnv,
        _class: JClass,
    ) -> jint {
        if crate::share_writable() {
            1
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn chunked_upload_keeps_appended_bytes_until_finish() {
        let _guard = TEST_LOCK.lock().expect("测试锁");
        let dir = std::env::temp_dir().join(format!(
            "linkdir-upload-test-{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        set_storage_dir(&dir);
        let id = upload_begin("", "note.txt").unwrap();
        upload_append(&id, b"hello ").unwrap();
        upload_append(&id, b"world").unwrap();
        let local = dir.join("linkdir-upload").join(&id);
        assert_eq!(std::fs::read(&local).unwrap(), b"hello world");
        let finished = upload_finish(&id);
        assert!(finished.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_cache_stays_inside_storage_dir() {
        let _guard = TEST_LOCK.lock().expect("测试锁");
        let dir = std::env::temp_dir().join(format!(
            "linkdir-open-cache-{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
        set_storage_dir(&dir);
        let path = cache_path("docs/note.txt").unwrap();
        assert!(path.starts_with(dir.join("linkdir-open")));
        assert!(path.ends_with(Path::new("docs").join("note.txt")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
