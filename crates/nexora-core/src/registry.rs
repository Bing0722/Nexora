//! 微内核插件清单注册表与基于授权、版本及调用环守卫的服务路由。

use nexora_protocol::{
    CallChain, PROTOCOL_VERSION, ProtocolVersion, RpcError, UI_SCHEMA_VERSION, matches_version_req,
};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;

/// 插件运行载体描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeKind {
    /// 与宿主同进程运行的可信内置模块。
    Builtin,
    /// 通过标准管道隔离启动的独立子进程插件。
    Process {
        /// 可执行文件路径。
        executable: PathBuf,
        /// 启动参数列表。
        args: Vec<String>,
        /// 可选工作目录。
        working_dir: Option<PathBuf>,
    },
}

/// 插件角色分类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    /// 面向用户的业务功能插件。
    Feature,
    /// 提供本机数据或环境查询能力的 Provider。
    Provider,
}

/// 插件贡献的视图声明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewContribution {
    /// 稳定视图标识（如 `"packages"`）。
    pub id: String,
    /// 展示标题。
    pub title: String,
}

/// 插件贡献的命令声明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContribution {
    /// 稳定命令标识（如 `"packages.refresh"`）。
    pub id: String,
    /// 展示标题。
    pub title: String,
}

/// 插件对外提供的服务声明。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceContribution {
    /// 稳定服务标识（如 `"packages.list"`）。
    pub id: String,
    /// 语义版本（semver）。
    pub version: String,
}

/// 经内核登记的插件清单（不含任何可执行对象或宿主状态）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginManifest {
    /// 稳定小写反向域名标识（如 `"nexora.builtin.packages"`）。
    pub id: String,
    /// 插件可读名称。
    pub name: String,
    /// 插件语义版本（semver）。
    pub version: String,
    /// 插件角色分类。
    pub kind: PluginKind,
    /// 插件声明支持的协议版本。
    pub protocol: ProtocolVersion,
    /// 插件声明支持的 UI Schema 版本。
    pub ui_schema: ProtocolVersion,
    /// 插件运行方式。
    pub runtime: RuntimeKind,
    /// 按需激活事件标识列表（如 `"onView:packages"`）。
    pub activation_events: Vec<String>,
    /// 宿主授予该插件调用的外部服务 ID 白名单。
    pub allowed_services: Vec<String>,
    /// 贡献的视图列表。
    pub views: Vec<ViewContribution>,
    /// 贡献的命令列表。
    pub commands: Vec<CommandContribution>,
    /// 提供的服务列表。
    pub services: Vec<ServiceContribution>,
}

/// 注册插件清单时的错误类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// 清单字段非法。
    InvalidManifest(String),
    /// 插件 ID 重复。
    DuplicatePluginId(String),
    /// 协议或 UI Schema 主版本不兼容。
    IncompatibleProtocol(String),
    /// 视图、命令或服务贡献键与已有插件冲突（整批拒绝，不部分注册）。
    ContributionConflict {
        /// 冲突类别（`"view"` / `"command"` / `"service"`）。
        kind: &'static str,
        /// 冲突键名。
        key: String,
        /// 当前已拥有该键的插件 ID。
        owner: String,
    },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidManifest(reason) => write!(f, "无效的插件清单：{reason}"),
            Self::DuplicatePluginId(id) => write!(f, "插件 ID 已注册：{id}"),
            Self::IncompatibleProtocol(reason) => write!(f, "协议版本不兼容：{reason}"),
            Self::ContributionConflict { kind, key, owner } => {
                write!(f, "贡献冲突：{kind} \"{key}\" 已被插件 \"{owner}\" 注册")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

/// 服务路由解析结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRoute {
    /// 提供该服务的目标插件 ID。
    pub plugin_id: String,
    /// 目标服务 ID。
    pub service_id: String,
    /// 目标服务实际注册的 semver 版本。
    pub service_version: String,
    /// 已追加当前服务的调用链（转发下游时必须原样传递以检测环）。
    pub next_chain: CallChain,
}

#[derive(Clone, Debug)]
struct RegisteredService {
    owner_plugin_id: String,
    version: String,
}

/// 内核插件与贡献注册表。
///
/// 保证同一 ID、视图键、命令键或服务键在任何时刻仅归属唯一插件；
/// 新清单若存在任何冲突，则整体拒绝注册，绝不部分覆盖已有映射。
#[derive(Clone, Debug, Default)]
pub struct PluginRegistry {
    plugins: HashMap<String, PluginManifest>,
    order: Vec<String>,
    views: HashMap<String, String>,
    commands: HashMap<String, String>,
    services: HashMap<String, RegisteredService>,
}

impl PluginRegistry {
    /// 创建空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 原子校验并登记一个插件清单。
    pub fn register(&mut self, manifest: PluginManifest) -> Result<(), RegistryError> {
        validate_plugin_id(&manifest.id)?;
        if manifest.name.trim().is_empty() {
            return Err(RegistryError::InvalidManifest(
                "插件名称不能为空".to_owned(),
            ));
        }
        semver::Version::parse(manifest.version.trim())
            .map_err(|_| RegistryError::InvalidManifest("插件版本号不是合法 semver".to_owned()))?;
        if ProtocolVersion::negotiate(PROTOCOL_VERSION, manifest.protocol).is_none() {
            return Err(RegistryError::IncompatibleProtocol(format!(
                "插件协议 {} 与宿主 {} 不兼容",
                manifest.protocol, PROTOCOL_VERSION
            )));
        }
        if ProtocolVersion::negotiate(UI_SCHEMA_VERSION, manifest.ui_schema).is_none() {
            return Err(RegistryError::IncompatibleProtocol(format!(
                "插件 UI Schema {} 与宿主 {} 不兼容",
                manifest.ui_schema, UI_SCHEMA_VERSION
            )));
        }
        if self.plugins.contains_key(&manifest.id) {
            return Err(RegistryError::DuplicatePluginId(manifest.id));
        }

        // 在修改任何索引表前先完成全部重复性与冲突检查，保证失败时零副作用。
        let mut new_views = HashSet::new();
        for view in &manifest.views {
            if view.id.trim().is_empty() || view.title.trim().is_empty() {
                return Err(RegistryError::InvalidManifest(
                    "视图贡献的 id 与 title 不能为空".to_owned(),
                ));
            }
            if !new_views.insert(&view.id) {
                return Err(RegistryError::InvalidManifest(format!(
                    "清单内存在重复视图 id \"{}\"",
                    view.id
                )));
            }
            if let Some(owner) = self.views.get(&view.id) {
                return Err(RegistryError::ContributionConflict {
                    kind: "view",
                    key: view.id.clone(),
                    owner: owner.clone(),
                });
            }
        }

        let mut new_commands = HashSet::new();
        for cmd in &manifest.commands {
            if cmd.id.trim().is_empty() || cmd.title.trim().is_empty() {
                return Err(RegistryError::InvalidManifest(
                    "命令贡献的 id 与 title 不能为空".to_owned(),
                ));
            }
            if !new_commands.insert(&cmd.id) {
                return Err(RegistryError::InvalidManifest(format!(
                    "清单内存在重复命令 id \"{}\"",
                    cmd.id
                )));
            }
            if let Some(owner) = self.commands.get(&cmd.id) {
                return Err(RegistryError::ContributionConflict {
                    kind: "command",
                    key: cmd.id.clone(),
                    owner: owner.clone(),
                });
            }
        }

        let mut new_services = HashSet::new();
        for svc in &manifest.services {
            if svc.id.trim().is_empty() {
                return Err(RegistryError::InvalidManifest(
                    "服务 id 不能为空".to_owned(),
                ));
            }
            semver::Version::parse(svc.version.trim()).map_err(|_| {
                RegistryError::InvalidManifest(format!("服务 \"{}\" 版本不是合法 semver", svc.id))
            })?;
            if !new_services.insert(&svc.id) {
                return Err(RegistryError::InvalidManifest(format!(
                    "清单内存在重复服务 id \"{}\"",
                    svc.id
                )));
            }
            if let Some(existing) = self.services.get(&svc.id) {
                return Err(RegistryError::ContributionConflict {
                    kind: "service",
                    key: svc.id.clone(),
                    owner: existing.owner_plugin_id.clone(),
                });
            }
        }

        let id = manifest.id.clone();
        for view in &manifest.views {
            self.views.insert(view.id.clone(), id.clone());
        }
        for cmd in &manifest.commands {
            self.commands.insert(cmd.id.clone(), id.clone());
        }
        for svc in &manifest.services {
            self.services.insert(
                svc.id.clone(),
                RegisteredService {
                    owner_plugin_id: id.clone(),
                    version: svc.version.clone(),
                },
            );
        }
        self.order.push(id.clone());
        self.plugins.insert(id, manifest);
        Ok(())
    }

    /// 按插件 ID 查询清单。
    pub fn manifest(&self, plugin_id: &str) -> Option<&PluginManifest> {
        self.plugins.get(plugin_id)
    }

    /// 按登记顺序返回全部插件清单。
    pub fn plugins(&self) -> Vec<&PluginManifest> {
        self.order
            .iter()
            .filter_map(|id| self.plugins.get(id))
            .collect()
    }

    /// 按视图 ID 解析贡献该视图的插件清单。
    pub fn resolve_view(&self, view_id: &str) -> Option<&PluginManifest> {
        let owner = self.views.get(view_id)?;
        self.plugins.get(owner)
    }

    /// 按命令 ID 解析贡献该命令的插件清单。
    pub fn resolve_command(&self, command_id: &str) -> Option<&PluginManifest> {
        let owner = self.commands.get(command_id)?;
        self.plugins.get(owner)
    }

    /// 按调用方授权、服务提供者、semver 范围与调用环约束解析服务路由。
    ///
    /// - 存在调用环返回 `-32004 CallCycle`；
    /// - `caller_id` 为 `Some` 且未授权调用 `service_id` 返回 `-32003 PermissionDenied`；
    /// - 服务未登记返回 `-32001 ServiceUnavailable`；
    /// - 服务版本不满足 `requires` 返回 `-32002 VersionIncompatible`。
    pub fn resolve_service(
        &self,
        caller_id: Option<&str>,
        service_id: &str,
        requires: &str,
        chain: &CallChain,
    ) -> Result<ServiceRoute, RpcError> {
        let next_chain = chain.enter(service_id)?;

        if let Some(caller) = caller_id {
            let caller_manifest = self.plugins.get(caller).ok_or_else(|| {
                RpcError::permission_denied(Some(service_id.to_owned()), "未知调用方")
            })?;
            if !caller_manifest
                .allowed_services
                .iter()
                .any(|allowed| allowed == service_id)
            {
                return Err(RpcError::permission_denied(
                    Some(service_id.to_owned()),
                    format!("插件 \"{caller}\" 未获准调用该服务"),
                ));
            }
        }

        let target = self
            .services
            .get(service_id)
            .ok_or_else(|| RpcError::service_unavailable(service_id))?;

        let matched = matches_version_req(&target.version, requires)?;
        if !matched {
            return Err(RpcError::version_incompatible(
                format!(
                    "服务 \"{service_id}\" 当前版本 {} 不满足要求 {requires}",
                    target.version
                ),
                Some("requires".to_owned()),
            ));
        }

        Ok(ServiceRoute {
            plugin_id: target.owner_plugin_id.clone(),
            service_id: service_id.to_owned(),
            service_version: target.version.clone(),
            next_chain,
        })
    }
}

fn validate_plugin_id(id: &str) -> Result<(), RegistryError> {
    if id.is_empty()
        || !id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
    {
        return Err(RegistryError::InvalidManifest(
            "插件 ID 必须为非空小写反向域名字符（a-z、0-9、.、-、_）".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexora_protocol::ErrorCode;

    fn sample_manifest(id: &str, service_id: &str, version: &str) -> PluginManifest {
        PluginManifest {
            id: id.to_owned(),
            name: id.to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec![format!("onService:{service_id}")],
            allowed_services: vec!["runtime.node.list".to_owned()],
            views: vec![ViewContribution {
                id: format!("view.{id}"),
                title: "测试视图".to_owned(),
            }],
            commands: vec![CommandContribution {
                id: format!("cmd.{id}"),
                title: "测试命令".to_owned(),
            }],
            services: vec![ServiceContribution {
                id: service_id.to_owned(),
                version: version.to_owned(),
            }],
        }
    }

    #[test]
    fn registry_rejects_conflicts_and_incompatible_protocols_atomically() {
        let mut reg = PluginRegistry::new();
        reg.register(sample_manifest("nexora.pkg", "packages.list", "1.0.0"))
            .unwrap();

        let mut conflict = sample_manifest("nexora.dup", "packages.list", "1.2.0");
        conflict.views = vec![ViewContribution {
            id: "unique.view".to_owned(),
            title: "不应写入".to_owned(),
        }];
        let err = reg.register(conflict).unwrap_err();
        assert!(matches!(
            err,
            RegistryError::ContributionConflict {
                kind: "service",
                ..
            }
        ));
        // 冲突拒绝必须原子化，unique.view 与 nexora.dup 均不得残留。
        assert!(reg.manifest("nexora.dup").is_none());
        assert!(reg.resolve_view("unique.view").is_none());

        let mut bad_proto = sample_manifest("nexora.future", "future.svc", "1.0.0");
        bad_proto.protocol = ProtocolVersion::new(2, 0);
        assert!(matches!(
            reg.register(bad_proto),
            Err(RegistryError::IncompatibleProtocol(_))
        ));
    }

    #[test]
    fn service_routing_enforces_permissions_semver_missing_and_cycles() {
        let mut reg = PluginRegistry::new();
        reg.register(sample_manifest("nexora.pkg", "packages.list", "1.2.0"))
            .unwrap();
        let mut rt = sample_manifest("nexora.rt", "runtime.node.list", "1.0.0");
        rt.allowed_services.clear();
        reg.register(rt).unwrap();

        // 正常授权与兼容版本路由。
        let route = reg
            .resolve_service(
                Some("nexora.pkg"),
                "runtime.node.list",
                "^1.0",
                &CallChain::new(),
            )
            .unwrap();
        assert_eq!(route.plugin_id, "nexora.rt");
        assert_eq!(route.next_chain.as_slice(), &["runtime.node.list"]);

        // 权限不足 -> -32003。
        let err = reg
            .resolve_service(
                Some("nexora.rt"),
                "packages.list",
                "^1.0",
                &CallChain::new(),
            )
            .unwrap_err();
        assert_eq!(err.error_code(), ErrorCode::PermissionDenied);

        // 版本不兼容 -> -32002。
        let err = reg
            .resolve_service(None, "packages.list", "^2.0", &CallChain::new())
            .unwrap_err();
        assert_eq!(err.error_code(), ErrorCode::VersionIncompatible);

        // 服务缺失 -> -32001。
        let err = reg
            .resolve_service(None, "missing.service", "^1.0", &CallChain::new())
            .unwrap_err();
        assert_eq!(err.error_code(), ErrorCode::ServiceUnavailable);

        // 调用环 -> -32004。
        let err = reg
            .resolve_service(
                Some("nexora.pkg"),
                "runtime.node.list",
                "^1.0",
                &route.next_chain,
            )
            .unwrap_err();
        assert_eq!(err.error_code(), ErrorCode::CallCycle);
    }
}
