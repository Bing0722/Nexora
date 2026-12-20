//! Nexora 环境管理只读插件（`nexora.environment-manager`）。
//!
//! 仅提供 `env.path.resolve` 服务，按 `PATH` 优先级解析受限的 bare 可执行文件名。
//! 严禁读取或回传任何其他环境变量、凭据或完整环境快照。

use nexora_sdk::nexora_protocol::{
    PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams, UI_SCHEMA_VERSION,
};
use nexora_sdk::{PluginContext, PluginHandler, PluginMetadata};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 插件稳定标识。
pub const PLUGIN_ID: &str = "nexora.environment-manager";
/// `PATH` 可执行文件解析服务标识。
pub const SERVICE_ENV_PATH_RESOLVE: &str = "env.path.resolve";

const MAX_REQUESTED_NAMES: usize = 32;
const MAX_NAME_LEN: usize = 64;

/// `PATH` 目录来源。
#[derive(Clone, Debug)]
enum PathSource {
    /// 读取当前进程 `PATH` 环境变量。
    SystemPath,
    /// 使用调用方显式提供的有序目录列表（用于无副作用测试与 CLI `--path-dir`）。
    Fixed(Vec<PathBuf>),
}

/// 只读环境管理插件实现。
#[derive(Clone, Debug)]
pub struct EnvironmentManagerPlugin {
    source: PathSource,
}

impl Default for EnvironmentManagerPlugin {
    fn default() -> Self {
        Self::system()
    }
}

impl EnvironmentManagerPlugin {
    /// 创建读取系统 `PATH` 的只读环境管理插件。
    pub fn system() -> Self {
        Self {
            source: PathSource::SystemPath,
        }
    }

    /// 创建使用固定有序目录列表的环境管理插件。
    pub fn with_path_entries(entries: Vec<PathBuf>) -> Self {
        Self {
            source: PathSource::Fixed(entries),
        }
    }

    fn path_dirs(&self) -> Vec<PathBuf> {
        match &self.source {
            PathSource::SystemPath => std::env::var_os("PATH")
                .map(|raw| std::env::split_paths(&raw).collect())
                .unwrap_or_default(),
            PathSource::Fixed(entries) => entries.clone(),
        }
    }
}

impl PluginHandler for EnvironmentManagerPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: SERVICE_ENV_PATH_RESOLVE.to_owned(),
                version: "1.0.0".to_owned(),
                permissions: Vec::new(),
            }],
        }
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        if params.service != SERVICE_ENV_PATH_RESOLVE {
            return Err(RpcError::service_unavailable(params.service));
        }
        let names = parse_and_validate_names(&params.input)?;
        let dirs = self.path_dirs();

        let mut entries = Vec::new();
        let mut seen_paths = HashSet::new();
        let mut active_names = HashSet::new();

        for (path_index, dir) in dirs.iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            if dir.as_os_str().is_empty() || !is_existing_dir(dir) {
                continue;
            }
            let dir_str = dir.to_string_lossy().into_owned();
            for name in &names {
                if let Some(candidate) = find_first_executable_in_dir(dir, name) {
                    let norm_path = normalize_key(&candidate);
                    if !seen_paths.insert(norm_path) {
                        continue;
                    }
                    let name_key = normalize_name_key(name);
                    let active = active_names.insert(name_key);
                    entries.push(json!({
                        "name": name,
                        "path": candidate.to_string_lossy().into_owned(),
                        "dir": dir_str,
                        "path_index": path_index,
                        "active": active
                    }));
                }
            }
        }

        Ok(json!({
            "entries": entries
        }))
    }
}

fn parse_and_validate_names(input: &Value) -> Result<Vec<String>, RpcError> {
    let arr = input
        .get("names")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            RpcError::invalid_params("缺少 names 字符串数组", Some("names".to_owned()))
        })?;
    if arr.is_empty() {
        return Err(RpcError::invalid_params(
            "names 数组不能为空",
            Some("names".to_owned()),
        ));
    }
    if arr.len() > MAX_REQUESTED_NAMES {
        return Err(RpcError::invalid_params(
            "names 数组长度超出上限",
            Some("names".to_owned()),
        ));
    }

    let mut result = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let raw = item.as_str().ok_or_else(|| {
            RpcError::invalid_params("names 项必须是字符串", Some("names".to_owned()))
        })?;
        validate_bare_name(raw)?;
        if seen.insert(normalize_name_key(raw)) {
            result.push(raw.to_owned());
        }
    }
    Ok(result)
}

fn validate_bare_name(name: &str) -> Result<(), RpcError> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(RpcError::invalid_params(
            "可执行文件名长度非法",
            Some("names".to_owned()),
        ));
    }
    if name == "." || name == ".." || name.contains("..") {
        return Err(RpcError::invalid_params(
            "可执行文件名禁止包含路径跳转",
            Some("names".to_owned()),
        ));
    }
    let valid = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(RpcError::invalid_params(
            "可执行文件名仅允许 ASCII 字母、数字、点、下划线和连字符",
            Some("names".to_owned()),
        ));
    }
    Ok(())
}

fn candidate_filenames(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        if !name.contains('.') {
            return vec![
                format!("{name}.exe"),
                format!("{name}.cmd"),
                format!("{name}.bat"),
                name.to_owned(),
            ];
        }
    }
    vec![name.to_owned()]
}

fn find_first_executable_in_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    for filename in candidate_filenames(name) {
        let candidate = dir.join(filename);
        if is_existing_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_existing_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn is_existing_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

fn normalize_name_key(name: &str) -> String {
    if cfg!(windows) {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    }
}

fn normalize_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = resolved.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_bare_names_and_rejects_traversal() {
        assert!(validate_bare_name("node").is_ok());
        assert!(validate_bare_name("npm.cmd").is_ok());
        assert!(validate_bare_name("my_tool-1").is_ok());

        for bad in [
            "", ".", "..", "../node", "a/b", r"a\b", "C:node", "node exe", "a..b", "节点",
        ] {
            let err = validate_bare_name(bad).expect_err("应拒绝非法名称");
            assert_eq!(err.code, -32602);
        }
    }

    #[test]
    fn candidate_filenames_prioritize_windows_extensions() {
        let list = candidate_filenames("npm");
        #[cfg(windows)]
        assert_eq!(list, vec!["npm.exe", "npm.cmd", "npm.bat", "npm"]);
        #[cfg(not(windows))]
        assert_eq!(list, vec!["npm"]);

        assert_eq!(candidate_filenames("npm.cmd"), vec!["npm.cmd"]);
    }
}
