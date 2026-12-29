fn main() {
    // DELAYLOAD 必须写进最终命令行程序，否则没把 WinFsp 加入 PATH 时进程一起步就会退出。
    // winfsp 只在 Windows 主机上作为 build-dependency 存在，所以这里按编译 build.rs 的系统判断。
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
        embed_windows_version();
    }
}

/// SignPath 签名要求可执行文件带产品名和版本。命令行程序默认没有这些资源。
#[cfg(windows)]
fn embed_windows_version() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut resource = winresource::WindowsResource::new();
    resource.set("ProductName", "Lount");
    resource.set("FileDescription", "Lount command line");
    resource.set("CompanyName", "Lount");
    resource.set("OriginalFilename", "lount.exe");
    resource.set("ProductVersion", &version);
    resource.set("FileVersion", &version);
    resource.set("LegalCopyright", "Copyright Lount");
    resource.compile().expect("无法写入 Windows 版本信息");
}
