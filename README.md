# Nexora

**Modular Personal Workstation · 模块化个人工作站**

Nexora 计划把软件包、环境变量和运行时的查询放进同一工作空间。第一条目标路径是查明全局 npm 包来自哪个 Node.js 环境。

当前可运行的是 Windows 原生主窗口。使用 Rust 2024 和 GPUI Kit 1.0.0，默认客户区 960 × 640，最小 480 × 320。支持 Alt+F4 退出。目前没有插件加载、软件包扫描或系统环境修改功能。

## 快速启动

准备 Windows x64、Rust stable MSVC、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录运行以下命令。

```powershell
cargo run --locked
```

根工作区默认启动 apps/desktop，窗口实现位于 crates/nexora-ui。其他目录为后续扩展预留。

## 参与开发

- 从[设计文档索引](docs/README.md)了解[总体架构](docs/03-总体架构.md)和[阶段验收](docs/12-开发路线.md)。
- 使用 Git for Windows 和 PowerShell 7.2+，首次克隆执行 `.\scripts\install-hooks.cmd`。
- 参阅[工程规范](docs/10-工程规范.md)运行验证，依照[发布流程](docs/11-版本与发布.md)暂存本次改动并执行本地提交。默认不推送。
- [VERSION](VERSION) 记录产品版本，[更新日志](CHANGELOG.md)列出每次提交。AI 编码代理先读 [AGENTS.md](AGENTS.md)。
