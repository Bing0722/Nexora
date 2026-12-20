//! Nexora 软件包管理业务插件（`nexora.package-manager`）。
//!
//! 仅通过宿主路由调用 `provider.npm.list`，不直接链接任何 Provider 实现。

use nexora_sdk::nexora_protocol::{
    PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams, UI_SCHEMA_VERSION,
    ViewRenderParams,
};
use nexora_sdk::{PluginContext, PluginHandler, PluginMetadata, nexora_ui_schema};
use serde_json::Value;

/// 插件稳定标识。
pub const PLUGIN_ID: &str = "nexora.package-manager";
/// 软件包视图标识。
pub const VIEW_PACKAGES: &str = "packages";
/// 刷新软件包命令标识。
pub const COMMAND_PACKAGES_REFRESH: &str = "packages.refresh";
/// 软件包列表服务标识。
pub const SERVICE_PACKAGES_LIST: &str = "packages.list";

/// 只读软件包管理插件。
#[derive(Clone, Copy, Debug, Default)]
pub struct PackageManagerPlugin;

impl PluginHandler for PackageManagerPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["view.render".to_owned(), "service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: SERVICE_PACKAGES_LIST.to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec!["provider.npm.list".to_owned()],
            }],
        }
    }

    fn render_view(
        &self,
        _ctx: &PluginContext,
        params: ViewRenderParams,
    ) -> Result<Value, RpcError> {
        if params.view != VIEW_PACKAGES {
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
        if params.service != SERVICE_PACKAGES_LIST {
            return Err(RpcError::service_unavailable(params.service));
        }
        ctx.invoke_service("provider.npm.list", "^1.0", params.input)
    }
}
