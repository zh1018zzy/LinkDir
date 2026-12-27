fn main() {
    // DELAYLOAD 必须写进最终命令行程序，否则没把 WinFsp 加入 PATH 时进程一起步就会退出。
    // winfsp 只在 Windows 主机上作为 build-dependency 存在，所以这里按编译 build.rs 的系统判断。
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
    }
}
