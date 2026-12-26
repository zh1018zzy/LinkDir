# 第三方声明

LinkDisk 自身使用 Apache-2.0，见 [LICENSE](LICENSE)。

Windows 挂载使用了下列第三方组件。分发 LinkDisk 的 Windows 程序时，需要一并提供本文件和 `licenses/` 目录中的许可证文本。

## WinFsp

Windows 盘符挂载依赖 WinFsp。LinkDisk 安装包捆绑的是未经修改的官方 `winfsp-setup.msi`。

WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos  
https://github.com/winfsp/winfsp

WinFsp 使用 GPLv3，并对符合开源定义的软件提供额外链接和分发许可。完整条款见 WinFsp 仓库中的 License.txt。

## winfsp Rust 绑定

Windows 版本链接了 `winfsp` crate（winfsp-rs）。该库使用 LGPL-3.0-only。

- 源码：https://github.com/SnowflakePowered/winfsp-rs
- crates.io：https://crates.io/crates/winfsp
- LGPL-3.0 文本：[licenses/LGPL-3.0.txt](licenses/LGPL-3.0.txt)
- GPL-3.0 文本：[licenses/GPL-3.0.txt](licenses/GPL-3.0.txt)

LinkDisk 的 Windows 程序会把该 LGPL 库一并编译进去。你可以按 LGPL-3.0 修改该库，并用本仓库源码重新编译 LinkDisk，从而替换程序中的这一部分。

## 其他依赖

- macOS / Linux 挂载使用 `fuser`，许可证为 MIT。
- 跨网连接使用 iroh，许可证为 MIT 或 Apache-2.0。
