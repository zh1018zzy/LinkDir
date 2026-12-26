# LinkDisk

Share a folder you can mount anywhere.

开源的个人文件共享盘：一台设备共享本地目录，其他设备把它挂成类似本地盘来用。文件始终留在共享端，不先同步再打开。

当前可以在局域网通过 TLS 连接，也可以把加密邀请码发给其他网络上的设备。Windows 能把共享挂成盘符；macOS / Linux 挂载走 FUSE。桌面客户端在 Windows 上挂盘符，在 macOS / Linux 上挂到文件夹。

## 能做什么

- `linkdisk share <目录>`：把本机目录共享出去，打印邀请码
- 另一台机器用邀请码列目录、读文件、写回、建目录、改名、删除
- `linkdisk mount <邀请码>`：把远程共享挂到本机
- 桌面客户端：选择文件夹共享、复制邀请码、挂载/卸载；关闭窗口后留在托盘
- 删除进入共享端回收站，可用 `trash` / `restore` / `empty-trash` 查看、还原或清空
- 路径被限制在共享根目录内，不能用 `..` 逃出共享范围
- 局域网连接使用 TLS，邀请码里带证书指纹；跨网络连接使用加密通道，中继只能转发密文
- 挂载过程中如果连接断开，会丢掉坏连接并自动重连一次

## 环境

- Rust 1.91 或更新版本
- Windows 需要 Visual Studio C++ 生成工具（或等价的 MSVC 链接器）
- Windows 挂载需要 [WinFsp](https://winfsp.dev/)。WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos，仓库：https://github.com/winfsp/winfsp
- macOS / Linux 挂载需要系统已安装 FUSE（macOS 可用 macFUSE）
- 从源码编译 Windows 挂载功能时需要 LLVM/`libclang`，并设置 `LIBCLANG_PATH`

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

共享端：

```bash
cargo run -p linkdisk-cli -- share ./demo-share
```

终端会打印跨网络邀请码，以及局域网地址。跨网络邀请码类似：

```text
iroh:endpoint...#a1b2c3...
```

访问端可以继续用命令行：

```bash
cargo run -p linkdisk-cli -- ls "iroh:endpoint...#a1b2c3..."
cargo run -p linkdisk-cli -- put "邀请码" ./notes.txt notes.txt
cargo run -p linkdisk-cli -- cat "邀请码" notes.txt
```

同一局域网里使用 `192.168.1.8:17420#token#fingerprint` 这种地址。最后一段是共享端证书指纹，用来确认连上的是邀请码对应的那台机器。

也可以直接挂成盘符或目录，然后打开使用：

```bash
# Windows
cargo run -p linkdisk-cli -- mount "邀请码" M:

# macOS / Linux
mkdir -p ~/mnt/linkdisk
cargo run -p linkdisk-cli -- mount "邀请码" ~/mnt/linkdisk
```

本机自测可把局域网地址换成 `127.0.0.1`。按 Ctrl+C 卸载。

也可以打开 LinkDisk 桌面窗口：一边选择文件夹并开始共享，另一边粘贴邀请码后挂载。Windows 挂到空闲盘符，macOS / Linux 挂到文件夹。关闭窗口不会停止共享或卸载，需要从托盘退出。

本机自测时，共享和挂载可以在同一个桌面窗口里完成。若挂载后资源管理器或整个桌面卡住，先结束 LinkDisk 进程；当前版本已把挂载回调放到独立运行时，避免再把系统拖死。

跨网络连接默认会尝试打洞；打不通时走公共中继。两端都需要能访问外网。公司网络若拦截 UDP，连接可能变慢或失败，这时可改用局域网邀请码，或先确认防火墙已放行本程序。

## 命令

| 命令 | 说明 |
| --- | --- |
| `share <目录>` | 启动共享服务 |
| `mount <邀请码> [位置]` | Windows 挂到盘符，macOS / Linux 挂到目录 |
| `ls <邀请码> [路径]` | 列目录 |
| `stat <邀请码> <路径>` | 查看文件信息 |
| `cat <邀请码> <路径>` | 输出文件内容 |
| `get <邀请码> <远程路径> [本地路径]` | 下载文件 |
| `put <邀请码> <本地路径> [远程路径]` | 上传并覆盖远程文件 |
| `mkdir <邀请码> <路径>` | 创建目录 |
| `rm <邀请码> <路径>` | 删除到共享端回收站 |
| `trash <邀请码>` | 列出共享端回收站 |
| `restore <邀请码> <编号>` | 把回收站中的一项还原到原来的路径 |
| `empty-trash <邀请码>` | 清空共享端回收站 |
| `mv <邀请码> <源> <目标>` | 重命名或移动 |

邀请码也可以放在环境变量 `LINKDISK_INVITE` 里。

## 许可证

LinkDisk 自身使用 Apache-2.0，见 [LICENSE](LICENSE)。

Windows 挂载使用 WinFsp 与 `winfsp` Rust 绑定：

- WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos  
  https://github.com/winfsp/winfsp  
  安装包捆绑未经修改的官方 WinFsp 安装程序。
- `winfsp` crate 使用 LGPL-3.0-only。源码：https://github.com/SnowflakePowered/winfsp-rs  
  LGPL-3.0 与 GPL-3.0 文本在 [licenses/](licenses/) 目录。

更完整的第三方说明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。跨网连接使用 iroh。
