//! 手机访问端会话。界面和系统文件扩展共用这一份连接。

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, OnceLock};

use linkdisk_core::{ClientKind, Invite, RemoteShare};
use linkdisk_proto::DirEntry;
use serde::Serialize;
use tokio::runtime::Runtime;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        storage_dir: None,
        share: None,
        invite: String::new(),
        share_name: String::new(),
        last_error: String::new(),
        seen_generation: HashMap::new(),
    })
});

struct State {
    storage_dir: Option<PathBuf>,
    share: Option<RemoteShare>,
    invite: String,
    share_name: String,
    last_error: String,
    seen_generation: HashMap<String, u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    modified_unix_ms: u64,
}

pub struct ClientStatus {
    pub active: bool,
    pub share_name: String,
    pub invite: String,
}

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| Runtime::new().expect("无法启动手机访问运行时"))
}

fn invite_file(dir: &std::path::Path) -> PathBuf {
    dir.join("linkdisk-invite.txt")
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
    Ok(ClientStatus {
        active: true,
        share_name,
        invite: raw.to_string(),
    })
}

pub fn restore() -> Result<ClientStatus, String> {
    let path = {
        let state = STATE.lock().expect("手机会话锁");
        if state.share.is_some() {
            return Ok(ClientStatus {
                active: true,
                share_name: state.share_name.clone(),
                invite: state.invite.clone(),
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
}

pub fn status() -> ClientStatus {
    let state = STATE.lock().expect("手机会话锁");
    ClientStatus {
        active: state.share.is_some(),
        share_name: state.share_name.clone(),
        invite: state.invite.clone(),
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
    let state = STATE.lock().expect("手机会话锁");
    let share = state.share.as_ref().ok_or("client_not_connected")?;
    runtime()
        .block_on(share.mkdir(path))
        .map_err(|err| err.to_string())
}

pub fn unlink(path: &str) -> Result<(), String> {
    let state = STATE.lock().expect("手机会话锁");
    let share = state.share.as_ref().ok_or("client_not_connected")?;
    runtime()
        .block_on(share.unlink(path))
        .map_err(|err| err.to_string())
}

pub fn read_to(remote: &str, local: &str) -> Result<(), String> {
    let bytes = read_all(remote)?;
    if let Some(parent) = std::path::Path::new(local).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(local, bytes).map_err(|err| err.to_string())
}

pub fn write_from(local: &str, remote: &str) -> Result<(), String> {
    let bytes = std::fs::read(local).map_err(|err| err.to_string())?;
    write_all(remote, &bytes)
}

fn read_all(remote: &str) -> Result<Vec<u8>, String> {
    let (bytes, generation) = {
        let state = STATE.lock().expect("手机会话锁");
        let share = state.share.as_ref().ok_or("client_not_connected")?;
        runtime()
            .block_on(async {
                let stat = share.stat(remote).await?;
                if stat.is_dir {
                    return Err(linkdisk_core::CoreError::Other("is_directory".into()));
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
            .map_err(|err: linkdisk_core::CoreError| err.to_string())?;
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
        })
        .collect();
    serde_json::to_string(&listed).map_err(|err| err.to_string())
}

fn set_error(message: String) {
    if let Ok(mut state) = STATE.lock() {
        state.last_error = message;
    }
}

fn c_string(value: String) -> *mut c_char {
    CString::new(value).unwrap_or_else(|_| CString::new("").unwrap()).into_raw()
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
pub unsafe extern "C" fn linkdisk_set_storage_dir(path: *const c_char) -> c_int {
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
pub unsafe extern "C" fn linkdisk_connect(invite: *const c_char) -> c_int {
    match c_str(invite).and_then(connect) {
        Ok(_) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdisk_restore() -> c_int {
    match restore() {
        Ok(_) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdisk_stat_json(path: *const c_char) -> *mut c_char {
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
pub unsafe extern "C" fn linkdisk_mkdir(path: *const c_char) -> c_int {
    match c_str(path).and_then(mkdir) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdisk_unlink(path: *const c_char) -> c_int {
    match c_str(path).and_then(unlink) {
        Ok(()) => 0,
        Err(err) => {
            set_error(err);
            1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn linkdisk_list_json(path: *const c_char) -> *mut c_char {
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
pub unsafe extern "C" fn linkdisk_read_to(remote: *const c_char, local: *const c_char) -> c_int {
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
pub unsafe extern "C" fn linkdisk_write_from(local: *const c_char, remote: *const c_char) -> c_int {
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
pub unsafe extern "C" fn linkdisk_last_error() -> *mut c_char {
    let message = STATE
        .lock()
        .map(|state| state.last_error.clone())
        .unwrap_or_default();
    c_string(message)
}

#[no_mangle]
pub unsafe extern "C" fn linkdisk_free_string(value: *mut c_char) {
    if !value.is_null() {
        drop(CString::from_raw(value));
    }
}

#[cfg(target_os = "android")]
pub fn keep_android_jni() {
    let markers = [
        android::Java_app_linkdisk_desktop_LinkDiskNative_setStorage as *const (),
        android::Java_app_linkdisk_desktop_LinkDiskNative_restore as *const (),
        android::Java_app_linkdisk_desktop_LinkDiskNative_listJson as *const (),
        android::Java_app_linkdisk_desktop_LinkDiskNative_readTo as *const (),
        android::Java_app_linkdisk_desktop_LinkDiskNative_writeFrom as *const (),
        android::Java_app_linkdisk_desktop_LinkDiskNative_mkdir as *const (),
        android::Java_app_linkdisk_desktop_LinkDiskNative_unlink as *const (),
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
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_setStorage(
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
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_restore(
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
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_listJson(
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
                })
                .collect();
            serde_json::to_string(&listed).map_err(|err| err.to_string())
        }) {
            Ok(json) => env.new_string(json).map(|value| value.into_raw()).unwrap_or(std::ptr::null_mut()),
            Err(err) => {
                crate::set_error(err);
                std::ptr::null_mut()
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_readTo(
        mut env: JNIEnv,
        _class: JClass,
        remote: JString,
        local: JString,
    ) -> jint {
        let (Some(remote), Some(local)) = (java_string(&mut env, remote), java_string(&mut env, local)) else {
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
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_writeFrom(
        mut env: JNIEnv,
        _class: JClass,
        local: JString,
        remote: JString,
    ) -> jint {
        let (Some(local), Some(remote)) = (java_string(&mut env, local), java_string(&mut env, remote)) else {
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
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_mkdir(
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
    pub extern "system" fn Java_app_linkdisk_desktop_LinkDiskNative_unlink(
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
}
