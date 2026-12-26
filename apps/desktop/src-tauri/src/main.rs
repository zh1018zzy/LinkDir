// Windows 发布版不弹出黑色控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 必须在任何 WinFsp 调用之前准备 DLL 搜索路径；延迟加载后启动本身不再依赖 PATH。
    linkdisk_mount::prepare_runtime();
    linkdisk_desktop_lib::run()
}
