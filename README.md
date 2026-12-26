# MountFS

开源的个人文件共享盘：一台设备共享本地目录，其他设备通过局域网把它挂成类似本地盘来用。文件始终留在共享端，不先同步再打开。

当前阶段是 **Phase 1**：局域网共享、命令行访问、Windows 盘符挂载，以及带托盘的桌面客户端和安装包。跨公网穿透和手机端会在后面继续做。

## 能做什么

- `mountfs share <目录>`：把本机目录共享出去，打印邀请码
- 另一台机器用邀请码列目录、读文件、写回、建目录、改名、删除
- `mountfs mount <邀请码> M:`：把远程共享挂到 Windows 盘符
- 桌面客户端：选择文件夹共享、复制邀请码、挂载/卸载盘符；关闭窗口后留在托盘
- 删除进入共享端回收站，避免误删直接消失
- 路径被限制在共享根目录内，不能用 `..` 逃出共享范围

## 环境

- Rust stable
- Windows 需要 Visual Studio C++ 生成工具（或等价的 MSVC 链接器）
- Windows 挂载需要 [WinFsp](https://winfsp.dev/)
- 从源码编译挂载功能时需要 LLVM/`libclang`，并设置 `LIBCLANG_PATH`

## 编译

先进入项目根目录 `F:\web\mountfs`。`cargo` 会读取这里的 `Cargo.toml`，在其他目录直接执行会找不到项目。

桌面客户端还需要 Node.js。Windows 普通 PowerShell 里，先生成一次本机编译配置：

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\setup-windows.ps1
```

然后再编译或测试：

```powershell
cargo build --release
cargo test --workspace
```

`cargo test --workspace` 也必须在项目根目录执行。

可执行文件在 `target/release/mountfs`。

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

安装包在 `target/release/bundle/nsis/`。安装时如果本机还没有 WinFsp，会静默安装捆绑的驱动，并放行 `17420-17440` 端口。启动程序时会从 WinFsp 安装目录加载 `winfsp-x64.dll`，不需要把该目录加入 PATH。

如果跳过配置脚本，常见报错是找不到 `libclang.dll`，或 `fatal error: 'excpt.h' file not found`。这是因为 clang 需要 LLVM，以及 MSVC / Windows SDK 的头文件和库路径。

## 本机试用

共享端：

```bash
cargo run -p mountfs-cli -- share ./demo-share
```

终端会打印类似：

```text
邀请码: 192.168.1.8:17420#a1b2c3...
```

访问端可以继续用命令行：

```bash
cargo run -p mountfs-cli -- ls "192.168.1.8:17420#a1b2c3..."
cargo run -p mountfs-cli -- put "邀请码" ./notes.txt notes.txt
cargo run -p mountfs-cli -- cat "邀请码" notes.txt
```

也可以直接挂成盘符，然后用资源管理器打开：

```bash
cargo run -p mountfs-cli -- mount "192.168.1.8:17420#a1b2c3..." M:
```

本机自测可把地址换成 `127.0.0.1`。按 Ctrl+C 卸载。

也可以打开 MountFS 桌面窗口：一边选择文件夹并开始共享，另一边粘贴邀请码后挂到空闲盘符。关闭窗口不会停止共享或卸载，需要从托盘退出。

本机自测时，共享和挂载可以在同一个桌面窗口里完成。若挂载后资源管理器或整个桌面卡住，先结束 MountFS 进程；当前版本已把挂载回调放到独立运行时，避免再把系统拖死。

## 命令

| 命令 | 说明 |
| --- | --- |
| `share <目录>` | 启动共享服务 |
| `mount <邀请码> [盘符]` | 挂载为本地盘，默认 `M:` |
| `ls <邀请码> [路径]` | 列目录 |
| `stat <邀请码> <路径>` | 查看文件信息 |
| `cat <邀请码> <路径>` | 输出文件内容 |
| `get <邀请码> <远程路径> [本地路径]` | 下载文件 |
| `put <邀请码> <本地路径> [远程路径]` | 上传并覆盖远程文件 |
| `mkdir <邀请码> <路径>` | 创建目录 |
| `rm <邀请码> <路径>` | 删除到共享端回收站 |
| `mv <邀请码> <源> <目标>` | 重命名或移动 |

邀请码也可以放在环境变量 `MOUNTFS_INVITE` 里。

## 许可证

MountFS 自身使用 Apache-2.0。Windows 挂载依赖 WinFsp 与 `winfsp` Rust 绑定；后者是 LGPL-3.0。
