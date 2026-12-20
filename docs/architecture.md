# 架构与目录

目标是让插件独立演进，让宿主统一管理进程、服务和界面。目录先按长期设计保留，只有根 Cargo.toml 的 members 参与构建。含 .gitkeep 的目录尚未实现。

- apps/desktop 是桌面入口，apps/cli 预留命令行入口。
- crates/nexora-core 负责微内核、服务发现、事件总线和命令路由。nexora-host 管理插件的按需激活与退出，nexora-runtime 定义运行时接口，nexora-task 跟踪任务。
- nexora-platform 定义系统接口，nexora-platform-windows 负责 Windows 实现。nexora-storage 计划使用 SQLite 存储状态、TOML 保存配置。nexora-registry 是插件仓库客户端。
- runtimes 优先支持进程和内置模块，后续再评估 Wasmtime 与脚本。plugins 放置业务插件，providers 按工具提供数据与操作，两者都由宿主管理。
- assets 存放公共资源，examples 放示例，tests 放跨模块测试场景，xtask 预留工程工具。

## 三项协议

1. 插件协议由 nexora-protocol 定义，nexora-sdk 面向插件作者。首版计划用 Tokio 管理子进程，通过 stdin/stdout 交换逐行 JSON-RPC 2.0 消息，使用 serde_json 编解码。日志只走 stderr。
2. 界面协议由 nexora-ui-schema 描述页面、数据和动作。nexora-ui 在宿主内用 GPUI Kit 渲染，插件不传递原生控件。
3. 服务协议约定服务标识、版本约束、调用和错误。插件通过内核查询能力，服务缺失时返回不可用，避免直接链接其他插件。

## 扩展包

Nexora Extension 计划采用 .nxp（ZIP），使用 manifest.toml 描述入口、兼容版本、激活条件和权限，配合 SHA-256 校验与 Ed25519 签名。普通进程继承用户权限，清单声明本身不能提供沙箱隔离。
