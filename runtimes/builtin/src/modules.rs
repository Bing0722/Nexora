//! 供微内核路由与 CLI 无窗口验证使用的可信内置模块。
//!
//! 这些模块遵循与外部子进程插件完全相同的 `nexora-sdk` 协议契约。
//! `TrustedRuntimeStubModule` 仅提供固定 Node.js 桩数据用于验证跨插件服务路由，
//! 真实本机 Node.js / npm 采集将在后续里程碑步骤中实现。

use nexora_core::{
    CommandContribution, PluginKind, PluginManifest, RuntimeKind, ServiceContribution,
    ViewContribution,
};
use nexora_protocol::{
    ErrorCode, PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams,
    UI_SCHEMA_VERSION, ViewRenderParams,
};
use nexora_sdk::nexora_ui_schema;
use nexora_sdk::{PluginContext, PluginHandler, PluginMetadata};
use serde_json::{Value, json};

/// 内置软件包管理演示模块。
#[derive(Clone, Copy, Debug, Default)]
pub struct TrustedPackagesModule;

impl TrustedPackagesModule {
    /// 内置软件包模块稳定 ID。
    pub const PLUGIN_ID: &str = "nexora.builtin.packages";

    /// 返回对应微内核注册表清单。
    pub fn manifest() -> PluginManifest {
        PluginManifest {
            id: Self::PLUGIN_ID.to_owned(),
            name: "Builtin Packages".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Feature,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec![
                "onView:packages".to_owned(),
                "onService:packages.list".to_owned(),
            ],
            allowed_services: vec!["runtime.node.list".to_owned()],
            views: vec![ViewContribution {
                id: "packages".to_owned(),
                title: "软件包管理".to_owned(),
            }],
            commands: vec![CommandContribution {
                id: "packages.refresh".to_owned(),
                title: "刷新软件包".to_owned(),
            }],
            services: vec![ServiceContribution {
                id: "packages.list".to_owned(),
                version: "1.0.0".to_owned(),
            }],
        }
    }
}

impl PluginHandler for TrustedPackagesModule {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: Self::PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["view.render".to_owned(), "service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: "packages.list".to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec!["runtime.node.list".to_owned()],
            }],
        }
    }

    fn render_view(
        &self,
        _ctx: &PluginContext,
        params: ViewRenderParams,
    ) -> Result<Value, RpcError> {
        if params.view != "packages" {
            return Err(RpcError::invalid_params(
                "未知视图标识",
                Some("view".to_owned()),
            ));
        }
        Ok(nexora_ui_schema::default_packages_schema_json())
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        if params.service != "packages.list" {
            return Err(RpcError::service_unavailable(params.service));
        }
        let query_runtime = params
            .input
            .get("query_runtime")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut warnings = Vec::new();
        let runtime_value = if query_runtime {
            match ctx.invoke_service("runtime.node.list", "^1.0", json!({})) {
                Ok(val) => val,
                Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                    warnings.push("runtime_unavailable");
                    Value::Null
                }
                Err(err) => return Err(err),
            }
        } else {
            Value::Null
        };

        Ok(json!({
            "rows": [
                {
                    "id": "npm:global:typescript",
                    "name": "typescript",
                    "version": "5.8.2",
                    "source": "npm",
                    "runtime": runtime_value.clone()
                },
                {
                    "id": "npm:global:pnpm",
                    "name": "pnpm",
                    "version": "10.6.0",
                    "source": "npm",
                    "runtime": runtime_value
                }
            ],
            "warnings": warnings,
            "next_cursor": null
        }))
    }
}

/// 内置 Node.js 运行时桩模块（仅用于验证跨插件服务路由与按需激活）。
#[derive(Clone, Copy, Debug, Default)]
pub struct TrustedRuntimeStubModule;

impl TrustedRuntimeStubModule {
    /// 内置运行时桩模块稳定 ID。
    pub const PLUGIN_ID: &str = "nexora.builtin.runtime-stub";

    /// 返回对应微内核注册表清单。
    pub fn manifest() -> PluginManifest {
        PluginManifest {
            id: Self::PLUGIN_ID.to_owned(),
            name: "Builtin Runtime Stub".to_owned(),
            version: "0.1.0".to_owned(),
            kind: PluginKind::Provider,
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            runtime: RuntimeKind::Builtin,
            activation_events: vec!["onService:runtime.node.list".to_owned()],
            allowed_services: Vec::new(),
            views: Vec::new(),
            commands: Vec::new(),
            services: vec![ServiceContribution {
                id: "runtime.node.list".to_owned(),
                version: "1.0.0".to_owned(),
            }],
        }
    }
}

impl PluginHandler for TrustedRuntimeStubModule {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: Self::PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: "runtime.node.list".to_owned(),
                version: "1.0.0".to_owned(),
                permissions: Vec::new(),
            }],
        }
    }

    fn invoke_service(
        &self,
        _ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        if params.service != "runtime.node.list" {
            return Err(RpcError::service_unavailable(params.service));
        }
        Ok(json!({
            "name": "node",
            "version": "22.14.0",
            "source": "builtin-stub"
        }))
    }
}
