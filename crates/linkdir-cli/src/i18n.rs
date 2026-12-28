//! 命令行语言：LINKDIR_LANG、系统 locale，中文环境用 zh-CN，其余用英文。

use std::collections::HashMap;
use std::sync::OnceLock;

static ZH_CN: OnceLock<HashMap<String, String>> = OnceLock::new();
static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
static LOCALE: OnceLock<String> = OnceLock::new();

pub fn locale() -> &'static str {
    LOCALE.get_or_init(detect_locale)
}

pub fn t(key: &str) -> String {
    lookup(locale(), key)
}

pub fn tf(key: &str, vars: &[(&str, &str)]) -> String {
    interpolate(&t(key), vars)
}

pub fn translate_backend(raw: &str) -> String {
    translate_code(raw.trim())
}

fn env_locale(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .and_then(|value| normalize_locale(&value))
}

fn detect_locale() -> String {
    if let Some(locale) = env_locale("LINKDIR_LANG") {
        return locale;
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(locale) = locale_from_lang_tag(&value) {
                return locale;
            }
        }
    }
    system_locale()
}

fn normalize_locale(value: &str) -> Option<String> {
    let lowered = value.trim().to_ascii_lowercase().replace('_', "-");
    if lowered.is_empty() {
        return None;
    }
    if lowered == "zh" || lowered.starts_with("zh") {
        return Some("zh-CN".into());
    }
    if lowered == "en" || lowered.starts_with("en") {
        return Some("en".into());
    }
    locale_from_lang_tag(&lowered)
}

fn locale_from_lang_tag(value: &str) -> Option<String> {
    let lowered = value.trim().to_ascii_lowercase();
    if lowered.is_empty() || lowered == "c" || lowered == "posix" {
        return None;
    }
    if lowered.starts_with("zh") {
        Some("zh-CN".into())
    } else {
        Some("en".into())
    }
}

fn system_locale() -> String {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        let langid = unsafe { GetUserDefaultUILanguage() };
        if langid & 0x3ff == 0x04 {
            "zh-CN".into()
        } else {
            "en".into()
        }
    }
    #[cfg(not(windows))]
    {
        "en".into()
    }
}

fn lookup(locale: &str, key: &str) -> String {
    catalog(locale)
        .get(key)
        .cloned()
        .or_else(|| catalog("en").get(key).cloned())
        .unwrap_or_else(|| key.to_string())
}

fn catalog(locale: &str) -> &'static HashMap<String, String> {
    if locale == "zh-CN" {
        ZH_CN.get_or_init(|| parse_catalog(include_str!("../../../locales/zh-CN.json")))
    } else {
        EN.get_or_init(|| parse_catalog(include_str!("../../../locales/en.json")))
    }
}

fn parse_catalog(raw: &str) -> HashMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn interpolate(template: &str, vars: &[(&str, &str)]) -> String {
    let mut output = template.to_string();
    for (name, value) in vars {
        output = output.replace(&format!("{{{name}}}"), value);
    }
    output
}

fn translate_code(raw: &str) -> String {
    let (code, detail) = match raw.split_once(':') {
        Some((code, detail)) => (code, detail),
        None => (raw, ""),
    };
    let nested = if detail.is_empty() {
        String::new()
    } else {
        translate_code(detail)
    };
    let shown = if nested.is_empty() {
        detail
    } else {
        nested.as_str()
    };
    for prefix in ["error", "hint"] {
        let key = format!("{prefix}.{code}");
        if catalog(locale()).contains_key(&key) || catalog("en").contains_key(&key) {
            return tf(&key, &[("detail", shown)]);
        }
    }
    raw.to_string()
}
