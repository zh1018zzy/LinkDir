fn main() {
    tauri_build::build();
    // DELAYLOAD 必须写进最终桌面程序。依赖库 build.rs 里的链接参数不会传给 linkdisk-desktop。
    // winfsp 只在 Windows 主机上作为 build-dependency 存在，所以这里按编译 build.rs 的系统判断。
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
    }
    // iOS 的 cargo 链接发生在 Xcode 编译 Swift 之前，App Group 路径必须编进 Rust 库。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        println!("cargo:rerun-if-changed=mobile/ios/ios_app_group.m");
        cc::Build::new()
            .file("mobile/ios/ios_app_group.m")
            .flag("-fobjc-arc")
            .compile("linkdisk_ios_app_group");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=FileProvider");
        println!("cargo:rustc-link-lib=framework=SystemConfiguration");
        println!("cargo:rustc-link-lib=framework=Network");
        println!("cargo:rustc-link-lib=framework=Security");
        println!("cargo:rustc-link-lib=dylib=resolv");
    }
}
