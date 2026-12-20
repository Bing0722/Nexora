# Nexora

模块化个人工作站 · Modular Personal Workstation

使用 Rust stable（Edition 2024）。在仓库根目录运行 `cargo run --locked` 启动桌面入口，运行 `cargo test --workspace --locked` 检查工作区。

[架构与目录](docs/architecture.md)

## 当前进度

桌面入口通过 `nexora-ui` 打开 GPUI Kit 主窗口，初始客户区为 960 × 640，最小为 480 × 320。Windows 下可用 Alt+F4 退出。当前仅展示工作站标识，尚未加载插件或扫描本机环境。
