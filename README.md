# Lount

Share a folder. Use it anywhere.

中文名莲匣。Lount 取自 Lotus（莲）和 mount（挂载）。把一台设备上的文件夹共享出去，另一台电脑或手机打开它。文件留在共享端，打开时再读取，不会先整份复制过去。

日常安装、互访和排错见使用手册：

- 中文：[docs/user-guide.md](docs/user-guide.md)
- English: [docs/user-guide.en.md](docs/user-guide.en.md)

## 日常使用

- 选择一个文件夹开始共享，把共享码发给对方
- 另一台电脑粘贴共享码后，可以挂成盘符或本地文件夹
- 关闭窗口后程序留在托盘，共享和挂载继续
- 可以看到谁正在访问，也可以断开其中一台
- Android 可以共享本机文件夹，也可以打开别人共享的文件夹；iPhone 目前只能打开别人共享的文件夹
- 删除的文件会进入共享端回收站
- 没有共享码无法访问。开始共享时可以选择对方只读或可读写

从源码编译、命令行和许可证说明在下面。

## 环境

- Rust 1.94 或更新版本
- Windows 需要 Visual Studio C++ 生成工具（或等价的 MSVC 链接器）
- Windows 挂载需要 [WinFsp](https://winfsp.dev/)。WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos，仓库：https://github.com/winfsp/winfsp
- macOS / Linux 挂载需要系统已安装 FUSE（macOS 可用 macFUSE）
- 从源码编译 Windows 挂载功能时需要 LLVM/`libclang`，并设置 `LIBCLANG_PATH`

## 发布

安装包发布在 [Gitee Releases](https://gitee.com/hpclib/Lount/releases)（推荐国内下载，提供 Windows / Android / macOS 安装包）和 [GitHub Releases](https://github.com/zh1018zzy/Lount/releases)（全部文件，含命令行程序与 Linux 包）。每一版的更新内容和修复内容见 [CHANGELOG.md](CHANGELOG.md)，文件名和安装步骤见使用手册的“安装”一节。

Windows 发布包优先走 [SignPath Foundation](https://signpath.org/) 免费签名。申请和仓库配置见 [docs/signpath-setup.md](docs/signpath-setup.md)。签名政策见 [Code signing policy](docs/code-signing-policy.md)，隐私说明见 [Privacy policy](docs/privacy.md)。SignPath 通过后，Windows 上显示的发布者是 SignPath Foundation。

还没有 SignPath 配置时，Windows 也可以继续使用 `WINDOWS_CERTIFICATE`（Base64 或 `certutil -encode` 后的 PFX）、`WINDOWS_CERTIFICATE_PASSWORD`，可选 `WINDOWS_TIMESTAMP_URL`。macOS 使用 `APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`，以及公证用的 `APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID`。都还没配置时，Windows 可能出现 SmartScreen 提示，macOS 需要在“隐私与安全性”里允许打开。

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

可执行文件在 `target/release/lount`。

开发桌面界面：

```powershell
cd apps\desktop
npm install
npm run tauri -- dev
```

正式安装包会带上自动更新签名。本机打包前需要设置 `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。开发时用 `npm run tauri -- dev` 不受影响。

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
cargo run -p lount-cli -- share ./demo-share
```

另开一个终端，用打印出来的共享码访问：

```bash
cargo run -p lount-cli -- ls "共享码"
cargo run -p lount-cli -- mount "共享码" M:
```

Linux / macOS 把最后一条换成挂载目录，例如 `~/mnt/lount`。本机自测可用 `127.0.0.1` 共享码；发给其他设备时不要用这个地址。

## Code signing policy

Free code signing provided by SignPath.io, certificate by SignPath Foundation. See [docs/code-signing-policy.md](docs/code-signing-policy.md) and [docs/privacy.md](docs/privacy.md).

## 许可证

Lount 自身使用 Apache-2.0，见 [LICENSE](LICENSE)。

Windows 挂载使用 WinFsp 与 `winfsp` Rust 绑定：

- WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos  
  https://github.com/winfsp/winfsp  
  安装包捆绑未经修改的官方 WinFsp 安装程序。
- `winfsp` crate 使用 LGPL-3.0-only。源码：https://github.com/SnowflakePowered/winfsp-rs  
  LGPL-3.0 与 GPL-3.0 文本在 [licenses/](licenses/) 目录。

更完整的第三方说明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。跨网连接使用 iroh。
