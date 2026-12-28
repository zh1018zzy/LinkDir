//! Android 共享辅助：选目录、检查存储权限、维持前台服务。

use jni::objects::{JClass, JObject, JString, JValue};
use jni::JNIEnv;

pub fn pick_folder() -> Result<Option<String>, String> {
    let raw = call_static_string("pickFolder")?;
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(code) = raw.strip_prefix("error:") {
        return Err(code.to_string());
    }
    Ok(Some(raw))
}

pub fn ensure_share_ready(path: &str) -> Result<(), String> {
    if path.starts_with("content:") {
        return Err("android_folder_unresolved".into());
    }
    let allowed = call_static_bool("hasAllFilesAccess")?;
    if !allowed {
        let _ = call_static_void("requestAllFilesAccess");
        return Err("android_need_all_files".into());
    }
    let folder = std::path::Path::new(path);
    if !folder.is_dir() {
        return Err("folder_missing".into());
    }
    std::fs::read_dir(folder).map_err(|_| "android_folder_unreadable".to_string())?;
    Ok(())
}

pub fn start_share_service() -> Result<(), String> {
    let raw = call_static_string("startShareService")?;
    if raw.is_empty() {
        return Ok(());
    }
    if let Some(code) = raw.strip_prefix("error:") {
        return Err(code.to_string());
    }
    Err(raw)
}

pub fn stop_share_service() {
    let _ = call_static_void("stopShareService");
}

pub fn install_apk(path: &str) -> Result<(), String> {
    let raw = call_static_string_arg("installApk", path)?;
    if raw.is_empty() {
        return Ok(());
    }
    if let Some(code) = raw.strip_prefix("error:") {
        return Err(code.to_string());
    }
    Err(raw)
}

pub fn open_file(path: &str) -> Result<(), String> {
    let raw = call_static_string_arg("openFile", path)?;
    if raw.is_empty() {
        return Ok(());
    }
    if let Some(code) = raw.strip_prefix("error:") {
        return Err(code.to_string());
    }
    Err(raw)
}

pub fn notify_roots() {
    let _ = call_static_void("notifyRoots");
}

fn call_static_string(method: &str) -> Result<String, String> {
    with_env(|env| {
        let class = load_host_class(env)?;
        let value = env
            .call_static_method(class, method, "()Ljava/lang/String;", &[])
            .map_err(|err| err.to_string())?
            .l()
            .map_err(|err| err.to_string())?;
        if value.is_null() {
            return Ok(String::new());
        }
        let text: String = env
            .get_string(&JString::from(value))
            .map_err(|err| err.to_string())?
            .into();
        Ok(text)
    })
}

fn call_static_string_arg(method: &str, arg: &str) -> Result<String, String> {
    with_env(|env| {
        let class = load_host_class(env)?;
        let jarg = env.new_string(arg).map_err(|err| err.to_string())?;
        let value = env
            .call_static_method(
                class,
                method,
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&jarg)],
            )
            .map_err(|err| err.to_string())?
            .l()
            .map_err(|err| err.to_string())?;
        if value.is_null() {
            return Ok(String::new());
        }
        let text: String = env
            .get_string(&JString::from(value))
            .map_err(|err| err.to_string())?
            .into();
        Ok(text)
    })
}

fn call_static_bool(method: &str) -> Result<bool, String> {
    with_env(|env| {
        let class = load_host_class(env)?;
        env.call_static_method(class, method, "()Z", &[])
            .map_err(|err| err.to_string())?
            .z()
            .map_err(|err| err.to_string())
    })
}

fn call_static_void(method: &str) -> Result<(), String> {
    with_env(|env| {
        let class = load_host_class(env)?;
        env.call_static_method(class, method, "()V", &[])
            .map_err(|err| err.to_string())?;
        Ok(())
    })
}

fn load_host_class<'a>(env: &mut JNIEnv<'a>) -> Result<JClass<'a>, String> {
    let context = android_context(env)?;
    let loader = env
        .call_method(
            &context,
            "getClassLoader",
            "()Ljava/lang/ClassLoader;",
            &[],
        )
        .map_err(|err| err.to_string())?
        .l()
        .map_err(|err| err.to_string())?;
    let name = env
        .new_string("app.linkdir.desktop.LinkDirHost")
        .map_err(|err| err.to_string())?;
    let class = env
        .call_method(
            loader,
            "loadClass",
            "(Ljava/lang/String;)Ljava/lang/Class;",
            &[JValue::Object(&name)],
        )
        .map_err(|err| err.to_string())?
        .l()
        .map_err(|err| err.to_string())?;
    Ok(JClass::from(class))
}

fn android_context<'a>(env: &mut JNIEnv<'a>) -> Result<JObject<'a>, String> {
    let ctx = ndk_context::android_context();
    let raw = ctx.context() as jni::sys::jobject;
    if raw.is_null() {
        return Err("android_context_missing".into());
    }
    Ok(unsafe { JObject::from_raw(raw) })
}

fn with_env<T>(f: impl FnOnce(&mut JNIEnv) -> Result<T, String>) -> Result<T, String> {
    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|err| err.to_string())?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|err| err.to_string())?;
    let result = f(&mut env);
    // jni 0.21 遇到 Java 异常只返回错误，不会清掉 pending exception。
    // 带着未处理异常 DetachCurrentThread 时，Android ART 会直接杀掉进程。
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result
}
