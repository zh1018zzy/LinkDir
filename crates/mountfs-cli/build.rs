fn main() {
    // DELAYLOAD 必须写进最终命令行程序，否则没把 WinFsp 加入 PATH 时进程一起步就会退出。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winfsp::build::winfsp_link_delayload();
    }
}
