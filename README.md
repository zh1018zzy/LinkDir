# LinkDisk

Share a folder you can mount anywhere.

中文名连盘。开源的个人文件共享盘：一台设备共享本地目录，其他设备把它挂成类似本地盘来用。文件始终留在共享端，不先同步再打开。

当前可以在局域网通过 TLS 连接，也可以把加密邀请码发给其他网络上的设备。Windows 能把共享挂成盘符；macOS / Linux 挂载走 FUSE。桌面客户端在 Windows 上挂盘符，在 macOS / Linux 上挂到文件夹。

日常安装、互挂、邀请码选择和排错见使用手册：

- 中文：[docs/user-guide.md](docs/user-guide.md)
- English: [docs/user-guide.en.md](docs/user-guide.en.md)

## 能做什么

- `linkdisk share <目录>`：把本机目录共享出去，打印邀请码
- 另一台机器用邀请码列目录、读文件、写回、建目录、改名、删除
- `linkdisk mount <邀请码>`：把远程共享挂到本机
- 桌面客户端：选择文件夹共享、复制邀请码、挂载/卸载；关闭窗口后留在托盘
- 共享端可以看到当前访问设备，并断开其中一台；停止共享前如果还有人在访问，会先确认
- 手机访问端：粘贴邀请码后浏览共享；Android 的“文件”和 iOS 的“文件”App 可以打开这些文件。共享仍放在电脑上
- 删除进入共享端回收站，可用 `trash` / `restore` / `empty-trash` 查看、还原或清空
- 路径被限制在共享根目录内，不能用 `..` 逃出共享范围
- 没有邀请码不能访问。拿到完整邀请码后，可以读写这一个共享文件夹；当前没有只读模式
- 局域网走 TCP + TLS，邀请码里带证书指纹；跨网络走 QUIC（底层 UDP）加密通道，中继只能转发密文
- 挂载过程中如果连接断开，会丢掉坏连接并自动重连一次
- 同一文件同一时刻只允许一台设备写入；写租约在关闭文件或超时后释放
- 整文件写回时如果原文件已经变化，会留下冲突副本，避免直接覆盖
- Linux / macOS 挂载会把 POSIX 范围锁和 `flock` 转到共享端；锁超时或进程关闭后释放

## 环境

- Rust 1.91 或更新版本
- Windows 需要 Visual Studio C++ 生成工具（或等价的 MSVC 链接器）
- Windows 挂载需要 [WinFsp](https://winfsp.dev/)。WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos，仓库：https://github.com/winfsp/winfsp
- macOS / Linux 挂载需要系统已安装 FUSE（macOS 可用 macFUSE）
- 从源码编译 Windows 挂载功能时需要 LLVM/`libclang`，并设置 `LIBCLANG_PATH`

## 在线编译

GitHub Actions 会在 `main` 推送和 Pull Request 上测试，并编译 Windows、Linux、macOS 的命令行程序和桌面安装包。打开仓库的 Actions 页面，进入对应的 CI 运行记录即可下载产物。

打 `v*` 标签后，Release 工作流会再编译一遍，并把安装包发布到 GitHub Releases。也可以在 Actions 里手动运行 Release 工作流，只生成产物、不创建 Release。

Windows 发布页上会有两个文件：`LinkDisk_<版本>_x64-setup.exe` 是桌面安装包，`linkdisk-windows-x86_64.exe` 是命令行程序。桌面安装包不附带命令行。Linux 和 macOS 也同样分成桌面包装和命令行程序。文件名对照见使用手册的“安装”一节。

手机端是访问端：电脑继续共享，手机粘贴邀请码后浏览文件。Android 通过 DocumentsProvider 出现在系统文件选择器里；iOS 的 File Provider 源码会在 `tauri ios init` 之后复制进工程。Release 会打出正式签名的 Android APK 和未签名的 iOS 包。真机安装 iOS 包还需要 Apple 开发者签名。日常 Mobile 工作流仍打 debug APK，方便没有发布密钥的检查。

当前在线包未做 Windows / macOS 代码签名。Windows 可能出现 SmartScreen 提示，macOS 需要在“隐私与安全性”里允许打开。

## 编译

先进入项目根目录。`cargo` 会读取这里的 `Cargo.toml`，在其他目录直接执行会找不到项目。

桌面客户端还需要 Node.js。Windows 普通 PowerShell 里，先生成一次本机编译配置：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-windows.ps1
```

然后再编译或测试：

```powershell
cargo build --release
cargo test --workspace
```

`cargo test --workspace` 也必须在项目根目录执行。跨网测试会访问公共中继。

可执行文件在 `target/release/linkdisk`。

开发桌面界面：

```powershell
cd apps\desktop
npm install
npm run tauri -- dev
```

打 Windows 安装包：

```powershell
cd apps\desktop
npm run tauri -- build
```

安装包在 `target/release/bundle/nsis/`。安装时如果本机还没有 WinFsp，会静默安装捆绑的驱动，并放行 `17420-17440` 端口，同时按程序放行跨网打洞所需的入站连接。启动程序时会从 WinFsp 安装目录加载 `winfsp-x64.dll`，不需要把该目录加入 PATH。

如果跳过配置脚本，常见报错是找不到 `libclang.dll`，或 `fatal error: 'excpt.h' file not found`。这是因为 clang 需要 LLVM，以及 MSVC / Windows SDK 的头文件和库路径。

## 本机试用

完整步骤见 [使用手册](docs/user-guide.md)。开发时可以这样快速确认共享是否起来：

```bash
cargo run -p linkdisk-cli -- share ./demo-share
```

另开一个终端，用打印出来的邀请码访问：

```bash
cargo run -p linkdisk-cli -- ls "邀请码"
cargo run -p linkdisk-cli -- mount "邀请码" M:
```

Linux / macOS 把最后一条换成挂载目录，例如 `~/mnt/linkdisk`。本机自测可用 `127.0.0.1` 邀请码；发给其他设备时不要用这个地址。

## 许可证

LinkDisk 自身使用 Apache-2.0，见 [LICENSE](LICENSE)。

Windows 挂载使用 WinFsp 与 `winfsp` Rust 绑定：

- WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos  
  https://github.com/winfsp/winfsp  
  安装包捆绑未经修改的官方 WinFsp 安装程序。
- `winfsp` crate 使用 LGPL-3.0-only。源码：https://github.com/SnowflakePowered/winfsp-rs  
  LGPL-3.0 与 GPL-3.0 文本在 [licenses/](licenses/) 目录。

更完整的第三方说明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。跨网连接使用 iroh。
