//! Nexora npm 全局包只读采集 Provider（`nexora.provider-npm`）。
//!
//! 仅通过宿主路由调用 `runtime.node.list` 与 `env.path.resolve`，
//! 绝不直接链接其他插件、修改系统环境或执行 shell 命令。

use nexora_sdk::nexora_protocol::{
    ErrorCode, PROTOCOL_VERSION, RpcError, ServiceDescriptor, ServiceInvokeParams,
    UI_SCHEMA_VERSION,
};
use nexora_sdk::{PluginContext, PluginHandler, PluginMetadata};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// 插件稳定标识。
pub const PLUGIN_ID: &str = "nexora.provider-npm";
/// npm 全局包枚举服务标识。
pub const SERVICE_PROVIDER_NPM_LIST: &str = "provider.npm.list";

const MAX_PACKAGE_JSON_BYTES: u64 = 256 * 1024;

/// 只读 npm 全局包 Provider。
#[derive(Clone, Copy, Debug, Default)]
pub struct NpmProviderPlugin;

#[derive(Clone, Debug)]
struct RuntimeRef {
    id: String,
    version: Option<String>,
    path_index: Option<u64>,
    active: bool,
}

#[derive(Clone, Debug)]
struct CandidateRoot {
    key: String,
    path: PathBuf,
    path_index: Option<u64>,
    active: bool,
}

#[derive(Clone, Debug)]
struct ScannedPackage {
    name: String,
    version: Option<String>,
}

#[derive(Clone, Debug)]
struct CollectedRow {
    sort_path_index: u64,
    name: String,
    version: Option<String>,
    value: Value,
}

impl PluginHandler for NpmProviderPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: SERVICE_PROVIDER_NPM_LIST.to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec![
                    "runtime.node.list".to_owned(),
                    "env.path.resolve".to_owned(),
                ],
            }],
        }
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        if params.service != SERVICE_PROVIDER_NPM_LIST {
            return Err(RpcError::service_unavailable(params.service));
        }

        let mut warnings = Vec::new();
        let mut seen_warnings = HashSet::new();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut runtime_service_available = false;
        let mut runtime_env_unavailable = false;
        let mut runtimes_by_root: HashMap<String, Vec<RuntimeRef>> = HashMap::new();
        let mut roots_by_key: HashMap<String, CandidateRoot> = HashMap::new();

        // 1. 查询运行时服务以建立精确的 global_node_modules -> runtime 映射。
        match ctx.invoke_service("runtime.node.list", "^1.0", json!({})) {
            Ok(val) => {
                runtime_service_available = true;
                if let Some(ws) = val.get("warnings").and_then(Value::as_array) {
                    for w in ws.iter().filter_map(Value::as_str) {
                        if w == "env_unavailable" {
                            runtime_env_unavailable = true;
                        }
                        push_warning(w);
                    }
                }
                if let Some(runtimes) = val.get("runtimes").and_then(Value::as_array) {
                    for rt in runtimes {
                        let Some(id) = rt.get("id").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(nm_raw) = rt.get("global_node_modules").and_then(Value::as_str)
                        else {
                            continue;
                        };
                        if nm_raw.trim().is_empty() {
                            continue;
                        }
                        let nm_path = PathBuf::from(nm_raw);
                        let key = normalize_path_key(&nm_path);
                        let path_index = rt.get("path_index").and_then(Value::as_u64);
                        let active = rt.get("active").and_then(Value::as_bool).unwrap_or(false);
                        let version = rt
                            .get("version")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);

                        upsert_root(&mut roots_by_key, key.clone(), nm_path, path_index, active);
                        runtimes_by_root.entry(key).or_default().push(RuntimeRef {
                            id: id.to_owned(),
                            version,
                            path_index,
                            active,
                        });
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("runtime_unavailable");
            }
            Err(err) => return Err(err),
        }

        // 2. 查询环境服务以发现可能脱离 Node.js 运行时的孤儿 npm 前缀。
        let mut env_service_available = false;
        match ctx.invoke_service("env.path.resolve", "^1.0", json!({ "names": ["npm"] })) {
            Ok(val) => {
                env_service_available = true;
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        let name = entry.get("name").and_then(Value::as_str);
                        if name != Some("npm") {
                            continue;
                        }
                        let Some(dir_raw) = entry.get("dir").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(nm_path) = resolve_global_node_modules(Path::new(dir_raw)) else {
                            continue;
                        };
                        let key = normalize_path_key(&nm_path);
                        let path_index = entry.get("path_index").and_then(Value::as_u64);
                        let active = entry
                            .get("active")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        upsert_root(&mut roots_by_key, key, nm_path, path_index, active);
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("env_unavailable");
            }
            Err(err) => return Err(err),
        }

        // 若两个上游数据源都不可达（含 runtime 因 env 不可用而退化为空），禁止返回伪空列表。
        let runtime_effectively_unavailable =
            !runtime_service_available || (runtime_env_unavailable && runtimes_by_root.is_empty());
        if runtime_effectively_unavailable && !env_service_available {
            return Err(RpcError::service_unavailable(SERVICE_PROVIDER_NPM_LIST));
        }

        let mut roots: Vec<CandidateRoot> = roots_by_key.into_values().collect();
        roots.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.key.cmp(&b.key))
        });

        let mut used_ids = HashSet::new();
        let mut collected = Vec::new();
        for (root_idx, root) in roots.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let matched = runtimes_by_root.get(&root.key);
            let (runtime_label, runtime_id, attribution, eff_path_index, eff_active) = match matched
            {
                Some(list) if list.len() == 1 => {
                    let rt = &list[0];
                    let label = match rt.version.as_deref() {
                        Some(ver) => format!("node@{ver}"),
                        None => "node@unknown".to_owned(),
                    };
                    (
                        Value::String(label),
                        Value::String(rt.id.clone()),
                        "matched",
                        rt.path_index.or(root.path_index),
                        rt.active || root.active,
                    )
                }
                Some(list) if list.len() > 1 => {
                    push_warning("ambiguous_runtime_root");
                    (
                        Value::Null,
                        Value::Null,
                        "unknown",
                        root.path_index,
                        root.active,
                    )
                }
                _ => {
                    if runtime_service_available {
                        push_warning("orphan_npm_prefix");
                    }
                    (
                        Value::Null,
                        Value::Null,
                        "unknown",
                        root.path_index,
                        root.active,
                    )
                }
            };

            let scope_key = runtime_id
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| unknown_prefix_scope(&root.path, root_idx));

            let (packages, had_skipped_meta) = scan_node_modules_dir(&root.path, ctx)?;
            if had_skipped_meta {
                push_warning("package_metadata_skipped");
            }

            for pkg in packages {
                let id = make_unique_row_id(&scope_key, &pkg.name, root_idx, &mut used_ids);
                let version_val = pkg
                    .version
                    .clone()
                    .map(Value::String)
                    .unwrap_or(Value::Null);
                let row = json!({
                    "id": id,
                    "name": pkg.name,
                    "version": version_val,
                    "source": "npm",
                    "runtime": runtime_label.clone(),
                    "runtime_id": runtime_id.clone(),
                    "attribution": attribution,
                    "path_index": eff_path_index,
                    "active": eff_active
                });
                collected.push(CollectedRow {
                    sort_path_index: eff_path_index.unwrap_or(u64::MAX),
                    name: pkg.name,
                    version: pkg.version,
                    value: row,
                });
            }
        }

        collected.sort_by(|a, b| {
            a.sort_path_index
                .cmp(&b.sort_path_index)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| {
                    a.version
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b.version.as_deref().unwrap_or(""))
                })
        });

        let rows: Vec<Value> = collected.into_iter().map(|item| item.value).collect();
        Ok(json!({
            "rows": rows,
            "warnings": warnings,
            "next_cursor": null
        }))
    }
}

fn upsert_root(
    map: &mut HashMap<String, CandidateRoot>,
    key: String,
    path: PathBuf,
    path_index: Option<u64>,
    active: bool,
) {
    match map.get_mut(&key) {
        Some(existing) => {
            existing.active |= active;
            existing.path_index = match (existing.path_index, path_index) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
        }
        None => {
            map.insert(
                key.clone(),
                CandidateRoot {
                    key,
                    path,
                    path_index,
                    active,
                },
            );
        }
    }
}

fn resolve_global_node_modules(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("node_modules");
    if is_real_dir(&direct) {
        return Some(direct);
    }
    let parent_lib = dir.parent()?.join("lib").join("node_modules");
    if is_real_dir(&parent_lib) {
        return Some(parent_lib);
    }
    None
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn scan_node_modules_dir(
    root: &Path,
    ctx: &PluginContext,
) -> Result<(Vec<ScannedPackage>, bool), RpcError> {
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return Ok((Vec::new(), false));
    };
    if !root_meta.file_type().is_dir() {
        return Ok((Vec::new(), false));
    }

    let Ok(entries) = fs::read_dir(root) else {
        return Ok((Vec::new(), false));
    };

    let mut packages = Vec::new();
    let mut had_skipped = false;

    for entry in entries.flatten() {
        if ctx.is_cancelled() {
            return Err(RpcError::cancelled(None));
        }
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if name_str.is_empty() || name_str.starts_with('.') {
            continue;
        }
        let entry_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        // 严禁跟随符号链接，防止循环引用或越界扫描。
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            continue;
        }

        if name_str.starts_with('@') {
            let Ok(scoped_entries) = fs::read_dir(&entry_path) else {
                continue;
            };
            for scoped in scoped_entries.flatten() {
                if ctx.is_cancelled() {
                    return Err(RpcError::cancelled(None));
                }
                let sub_name = scoped.file_name();
                let Some(sub_str) = sub_name.to_str() else {
                    continue;
                };
                if sub_str.is_empty() || sub_str.starts_with('.') {
                    continue;
                }
                let pkg_dir = scoped.path();
                let Ok(sub_meta) = fs::symlink_metadata(&pkg_dir) else {
                    continue;
                };
                if sub_meta.file_type().is_symlink() || !sub_meta.file_type().is_dir() {
                    continue;
                }
                let fallback_name = format!("{name_str}/{sub_str}");
                match read_package_metadata(&pkg_dir, &fallback_name) {
                    ReadMetaOutcome::Found(pkg) => packages.push(pkg),
                    ReadMetaOutcome::Skipped => had_skipped = true,
                    ReadMetaOutcome::Absent => {}
                }
            }
        } else {
            match read_package_metadata(&entry_path, name_str) {
                ReadMetaOutcome::Found(pkg) => packages.push(pkg),
                ReadMetaOutcome::Skipped => had_skipped = true,
                ReadMetaOutcome::Absent => {}
            }
        }
    }

    Ok((packages, had_skipped))
}

enum ReadMetaOutcome {
    Found(ScannedPackage),
    Skipped,
    Absent,
}

fn read_package_metadata(pkg_dir: &Path, fallback_name: &str) -> ReadMetaOutcome {
    let manifest_path = pkg_dir.join("package.json");
    let Ok(meta) = fs::symlink_metadata(&manifest_path) else {
        return ReadMetaOutcome::Absent;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return ReadMetaOutcome::Skipped;
    }
    if meta.len() > MAX_PACKAGE_JSON_BYTES {
        return ReadMetaOutcome::Skipped;
    }
    let Ok(file) = fs::File::open(&manifest_path) else {
        return ReadMetaOutcome::Skipped;
    };
    let mut buf = Vec::new();
    if file
        .take(MAX_PACKAGE_JSON_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() as u64 > MAX_PACKAGE_JSON_BYTES
    {
        return ReadMetaOutcome::Skipped;
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&buf) else {
        return ReadMetaOutcome::Skipped;
    };
    let Some(obj) = parsed.as_object() else {
        return ReadMetaOutcome::Skipped;
    };
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_name)
        .to_owned();
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    ReadMetaOutcome::Found(ScannedPackage { name, version })
}

fn unknown_prefix_scope(root: &Path, root_idx: usize) -> String {
    let prefix_dir = root.parent().unwrap_or(root);
    let leaf = prefix_dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(sanitize_id_segment)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("prefix-{root_idx}"));
    format!("unknown:{leaf}")
}

fn sanitize_id_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn make_unique_row_id(
    scope_key: &str,
    pkg_name: &str,
    root_idx: usize,
    used_ids: &mut HashSet<String>,
) -> String {
    let base = format!("npm:global:{scope_key}:{pkg_name}");
    if used_ids.insert(base.clone()) {
        return base;
    }
    let with_idx = format!("npm:global:{scope_key}-{root_idx}:{pkg_name}");
    if used_ids.insert(with_idx.clone()) {
        return with_idx;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{with_idx}:{suffix}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn normalize_path_key(path: &Path) -> String {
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
    fn row_ids_disambiguate_same_package_across_roots() {
        let mut used = HashSet::new();
        let a = make_unique_row_id("node:20.19.0:node-v20", "typescript", 0, &mut used);
        let b = make_unique_row_id("node:22.14.0:node-v22", "typescript", 1, &mut used);
        let c = make_unique_row_id("node:20.19.0:node-v20", "typescript", 2, &mut used);
        assert_eq!(a, "npm:global:node:20.19.0:node-v20:typescript");
        assert_eq!(b, "npm:global:node:22.14.0:node-v22:typescript");
        assert_ne!(a, c);
    }
}
