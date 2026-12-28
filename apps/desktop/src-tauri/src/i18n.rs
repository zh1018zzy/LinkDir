//! 桌面端托盘文案。语言由界面选择或系统语言决定。

use std::collections::HashMap;
use std::sync::OnceLock;

static ZH_CN: OnceLock<HashMap<String, String>> = OnceLock::new();
static EN: OnceLock<HashMap<String, String>> = OnceLock::new();

fn env_locale(key: &str) -> Option<String> {
    std::env::var(key).ok().and_then(|value| normalize_locale(&value))
}

pub fn detect_locale() -> String {
    if let Some(locale) = env_locale("LINKDIR_LANG").or_else(|| env_locale("LINKDISK_LANG")) {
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

pub fn normalize_locale(value: &str) -> Option<String> {
    let lowered = value.trim().to_ascii_lowercase().replace('_', "-");
    if lowered.is_empty() {
        return None;
    }
    if lowered == "zh" || lowered.starts_with("zh-") || lowered.starts_with("zh") {
        return Some("zh-CN".into());
    }
    if lowered == "en" || lowered.starts_with("en-") || lowered.starts_with("en") {
        return Some("en".into());
    }
    locale_from_lang_tag(&lowered)
}

pub fn t(locale: &str, key: &str) -> String {
    catalog(locale)
        .get(key)
        .cloned()
        .or_else(|| catalog("en").get(key).cloned())
        .unwrap_or_else(|| key.to_string())
}

fn catalog(locale: &str) -> &'static HashMap<String, String> {
    if locale == "zh-CN" {
        ZH_CN.get_or_init(|| parse_catalog(include_str!("../../../../locales/zh-CN.json")))
    } else {
        EN.get_or_init(|| parse_catalog(include_str!("../../../../locales/en.json")))
    }
}

fn parse_catalog(raw: &str) -> HashMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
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
