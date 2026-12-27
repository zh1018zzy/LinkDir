fn main() {
    tauri_build::build();
    // DELAYLOAD 必须写进最终桌面程序。依赖库 build.rs 里的链接参数不会传给 linkdisk-desktop。
    // winfsp 只在 Windows 主机上作为 build-dependency 存在，所以这里按编译 build.rs 的系统判断。
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
    }
}
