fn main() {
    tauri_build::build();
    // DELAYLOAD 必须写进最终桌面程序。依赖库 build.rs 里的链接参数不会传给 linkdisk-desktop。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
    }
}
