# Nexora

**Modular Personal Workstation · 模块化个人工作站**

Nexora 计划把软件包、环境变量和运行时的查询放进同一工作空间。第一条目标路径是查明全局 npm 包来自哪个 Node.js 环境。

## 轻量版

[下载最新正式版](https://github.com/Bing0722/Nexora/releases/latest) · 推送 main 时自动打包最终版本。下载 windows-x64-lite.zip 结尾的资产，解压后直接运行 Nexora.exe。

Windows x64 下将 Nexora.exe 放到可写文件夹，双击即可运行。无安装步骤，不修改 PATH，不注册自启动。首次启动在 EXE 旁创建 settings.toml 和 logs/nexora.log。关闭程序后复制整个文件夹即可迁移，更新时仅替换 EXE。目录不可写时界面会提示，应用不转存到 AppData。

顶栏展示品牌与当前版本，并提供更新徽标与快捷外观浮层。左侧提供平滑伸缩的可折叠工作区导航（折叠按钮位于侧栏顶部，支持 `Ctrl+B`），包含概览、后台任务和运行日志；底部「设置…」以居中弹窗显示，支持 6 套主题预设（默认黑曜石）、5 档窗口材质（默认液态玻璃）、应用内通知方位与测试、软件更新检查与自动下载、以及简体中文和英文，并展示轻量版版本信息。`Ctrl+1` 至 `Ctrl+3` 切换工作区页面，`Ctrl+,` 或 `Ctrl+4` 打开设置弹窗，`Esc` 关闭，`F5` 检查便携目录，`Alt+F4` 退出。点击“检查便携目录”可核对配置和文件读写并弹出通知回执，在任务和日志页按状态筛选结果。当前未接入独立插件或真实软件包扫描。

## 从源码启动

准备 Windows x64、Rust stable MSVC、Visual Studio C++ 构建工具和 Windows SDK。在仓库根目录运行以下命令。

```powershell
cargo run --locked
```

根工作区默认启动 apps/desktop。nexora-ui 使用 GPUI Kit 1.0.0，nexora-core 管理内置模块与任务，nexora-storage 负责同目录持久化。用 cargo build --release --locked 构建，分发时只需复制 target/release/nexora.exe，不要附带开发机的偏好和日志。

## 参与开发

- 从[设计文档索引](docs/README.md)了解[总体架构](docs/03-总体架构.md)和[阶段验收](docs/12-开发路线.md)。
- 使用 Git for Windows 和 PowerShell 7.2+，首次克隆执行 `.\scripts\install-hooks.cmd`。
- 参阅[工程规范](docs/10-工程规范.md)运行验证，依照[发布流程](docs/11-版本与发布.md)暂存本次改动并执行本地提交。默认不推送。
- [VERSION](VERSION) 记录产品版本，[更新日志](CHANGELOG.md)列出每次提交。AI 编码代理先读 [AGENTS.md](AGENTS.md)。
