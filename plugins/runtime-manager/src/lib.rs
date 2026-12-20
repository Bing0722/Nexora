//! Nexora Node.js 运行时发现只读插件（`nexora.runtime-manager`）。
//!
//! 通过宿主路由调用 `env.path.resolve` 获取 `node` 与 `npm` 路径，
//! 绝不直接链接 `nexora-plugin-environment` 或修改系统 `PATH`。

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
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 插件稳定标识。
pub const PLUGIN_ID: &str = "nexora.runtime-manager";
/// Node.js 运行时枚举服务标识。
pub const SERVICE_RUNTIME_NODE_LIST: &str = "runtime.node.list";

const MAX_SIDECAR_VERSION_BYTES: u64 = 64;
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_POLL_INTERVAL: Duration = Duration::from_millis(15);

/// Node.js 版本探测策略（便于无副作用测试替换）。
pub trait NodeVersionProbe: Send + Sync + 'static {
    /// 读取指定 `node` 可执行文件对应的语义版本（不带前导 `v`）。
    fn probe_version(&self, executable: &Path) -> Option<String>;
}

/// 直接执行 `node --version` 的系统探测实现（不经 shell，Windows 隐藏控制台窗口）。
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemNodeProbe;

impl NodeVersionProbe for SystemNodeProbe {
    fn probe_version(&self, executable: &Path) -> Option<String> {
        let mut cmd = Command::new(executable);
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().ok()?;
        let deadline = Instant::now() + PROBE_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return None;
                    }
                    let mut buf = Vec::new();
                    if let Some(stdout) = child.stdout.take() {
                        let _ = stdout.take(MAX_SIDECAR_VERSION_BYTES).read_to_end(&mut buf);
                    }
                    let text = std::str::from_utf8(&buf).ok()?;
                    return parse_node_version(text);
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                    std::thread::sleep(PROBE_POLL_INTERVAL);
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }
}

/// 读取同级 `.nexora-node-version` 或 `node.version` 文件的确定性探测实现。
///
/// 适用于无真实 Node.js 二进制的合成样机测试与 CLI `--live` 演示模式。
#[derive(Clone, Copy, Debug, Default)]
pub struct SidecarVersionProbe;

impl NodeVersionProbe for SidecarVersionProbe {
    fn probe_version(&self, executable: &Path) -> Option<String> {
        let dir = executable.parent()?;
        for marker in [".nexora-node-version", "node.version"] {
            let path = dir.join(marker);
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= MAX_SIDECAR_VERSION_BYTES => {}
                _ => continue,
            }
            let file = match fs::File::open(&path) {
                Ok(file) => file,
                Err(_) => continue,
            };
            let mut buf = String::new();
            if file
                .take(MAX_SIDECAR_VERSION_BYTES)
                .read_to_string(&mut buf)
                .is_err()
            {
                continue;
            }
            if let Some(version) = parse_node_version(&buf) {
                return Some(version);
            }
        }
        None
    }
}

/// 只读 Node.js 运行时管理插件。
#[derive(Clone)]
pub struct RuntimeManagerPlugin {
    probe: Arc<dyn NodeVersionProbe>,
    extra_roots: Vec<PathBuf>,
    scan_common_roots: bool,
}

impl Default for RuntimeManagerPlugin {
    fn default() -> Self {
        Self::system()
    }
}

impl RuntimeManagerPlugin {
    /// 创建使用 [`SystemNodeProbe`] 并扫描常见安装目录的运行时管理插件。
    pub fn system() -> Self {
        Self {
            probe: Arc::new(SystemNodeProbe),
            extra_roots: Vec::new(),
            scan_common_roots: true,
        }
    }

    /// 创建使用自定义版本探测器的运行时管理插件（默认不扫描本机常见目录，保持测试隔离）。
    pub fn with_probe(probe: Arc<dyn NodeVersionProbe>) -> Self {
        Self {
            probe,
            extra_roots: Vec::new(),
            scan_common_roots: false,
        }
    }

    /// 附加额外的待扫描 Node.js 安装根目录。
    pub fn with_extra_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.extra_roots = roots;
        self
    }
}

impl PluginHandler for RuntimeManagerPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            plugin_id: PLUGIN_ID.to_owned(),
            protocol: PROTOCOL_VERSION,
            ui_schema: UI_SCHEMA_VERSION,
            capabilities: vec!["service.invoke".to_owned()],
            services: vec![ServiceDescriptor {
                id: SERVICE_RUNTIME_NODE_LIST.to_owned(),
                version: "1.0.0".to_owned(),
                permissions: vec!["env.path.resolve".to_owned()],
            }],
        }
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        if params.service != SERVICE_RUNTIME_NODE_LIST {
            return Err(RpcError::service_unavailable(params.service));
        }

        let mut warnings = Vec::new();
        let mut node_candidates = Vec::new();
        let mut npm_by_dir: HashMap<String, String> = HashMap::new();

        match ctx.invoke_service(
            "env.path.resolve",
            "^1.0",
            json!({ "names": ["node", "npm"] }),
        ) {
            Ok(val) => {
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        let name = entry.get("name").and_then(Value::as_str);
                        let path = entry.get("path").and_then(Value::as_str);
                        let dir = entry.get("dir").and_then(Value::as_str);
                        let (Some(name), Some(path), Some(dir)) = (name, path, dir) else {
                            continue;
                        };
                        match name {
                            "node" => node_candidates.push(NodeCandidate {
                                dir: PathBuf::from(dir),
                                node_bin: PathBuf::from(path),
                                path_index: entry.get("path_index").and_then(Value::as_u64),
                                active: entry
                                    .get("active")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                                source: "path",
                            }),
                            "npm" => {
                                let dir_key = normalize_path_key(Path::new(dir));
                                npm_by_dir.entry(dir_key).or_insert_with(|| path.to_owned());
                            }
                            _ => {}
                        }
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                warnings.push("env_unavailable");
                if self.extra_roots.is_empty() {
                    return Ok(json!({
                        "runtimes": [],
                        "warnings": warnings
                    }));
                }
            }
            Err(err) => return Err(err),
        }

        let mut seen_dirs = HashSet::new();
        for cand in &node_candidates {
            seen_dirs.insert(normalize_path_key(&cand.dir));
        }

        for root in &self.extra_roots {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let dir_key = normalize_path_key(root);
            if seen_dirs.contains(&dir_key) {
                continue;
            }
            if let Some(node_bin) = find_sibling_executable(root, "node") {
                seen_dirs.insert(dir_key);
                node_candidates.push(NodeCandidate {
                    dir: root.clone(),
                    node_bin,
                    path_index: None,
                    active: false,
                    source: "extra_root",
                });
            }
        }

        if self.scan_common_roots {
            for root in discover_common_node_roots() {
                if ctx.is_cancelled() {
                    return Err(RpcError::cancelled(None));
                }
                let dir_key = normalize_path_key(&root);
                if seen_dirs.contains(&dir_key) {
                    continue;
                }
                if let Some(node_bin) = find_sibling_executable(&root, "node") {
                    seen_dirs.insert(dir_key);
                    node_candidates.push(NodeCandidate {
                        dir: root,
                        node_bin,
                        path_index: None,
                        active: false,
                        source: "discovered",
                    });
                }
            }
        }

        let mut used_ids = HashSet::new();
        let mut runtimes = Vec::with_capacity(node_candidates.len());
        for cand in node_candidates {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let version = self.probe.probe_version(&cand.node_bin);
            let dir_key = normalize_path_key(&cand.dir);
            let npm_bin = npm_by_dir.get(&dir_key).cloned().or_else(|| {
                find_sibling_executable(&cand.dir, "npm").map(|p| p.to_string_lossy().into_owned())
            });
            let global_node_modules =
                resolve_global_node_modules(&cand.dir).map(|p| p.to_string_lossy().into_owned());

            let id = make_unique_runtime_id(
                version.as_deref(),
                &cand.dir,
                cand.path_index,
                &mut used_ids,
            );

            runtimes.push(json!({
                "id": id,
                "name": "node",
                "version": version,
                "root": cand.dir.to_string_lossy().into_owned(),
                "node_bin": cand.node_bin.to_string_lossy().into_owned(),
                "npm_bin": npm_bin,
                "global_node_modules": global_node_modules,
                "path_index": cand.path_index,
                "active": cand.active,
                "source": cand.source
            }));
        }

        Ok(json!({
            "runtimes": runtimes,
            "warnings": warnings
        }))
    }
}

struct NodeCandidate {
    dir: PathBuf,
    node_bin: PathBuf,
    path_index: Option<u64>,
    active: bool,
    source: &'static str,
}

/// 解析 `node --version` 输出（如 `"v20.19.0\r\n"` -> `"20.19.0"`）。
pub fn parse_node_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let without_v = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let core = without_v.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    let patch = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if [major, minor, patch]
        .iter()
        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some(without_v.to_owned())
}

fn make_unique_runtime_id(
    version: Option<&str>,
    dir: &Path,
    path_index: Option<u64>,
    used_ids: &mut HashSet<String>,
) -> String {
    let ver_part = version.unwrap_or("unknown");
    let leaf = dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("root");
    let base = format!("node:{ver_part}:{leaf}");
    if used_ids.insert(base.clone()) {
        return base;
    }
    if let Some(idx) = path_index {
        let with_idx = format!("{base}:{idx}");
        if used_ids.insert(with_idx.clone()) {
            return with_idx;
        }
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}:{suffix}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn resolve_global_node_modules(root: &Path) -> Option<PathBuf> {
    let direct = root.join("node_modules");
    if is_existing_dir(&direct) {
        return Some(direct);
    }
    let parent_lib = root.parent()?.join("lib").join("node_modules");
    if is_existing_dir(&parent_lib) {
        return Some(parent_lib);
    }
    None
}

/// 枚举本机常见 Node.js 多版本管理器与默认安装目录（只读、跳过符号链接）。
pub fn discover_common_node_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |path: PathBuf| {
        if path.as_os_str().is_empty() || !is_existing_dir(&path) {
            return;
        }
        let key = normalize_path_key(&path);
        if seen.insert(key) {
            roots.push(path);
        }
    };

    #[cfg(windows)]
    {
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key) {
                push_unique(PathBuf::from(base).join("nodejs"));
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local_path = PathBuf::from(local);
            push_unique(local_path.join("Programs").join("nodejs"));
            let volta_node = local_path
                .join("Volta")
                .join("tools")
                .join("image")
                .join("node");
            for child in list_non_symlink_subdirs(&volta_node) {
                push_unique(child);
            }
        }
        if let Some(nvm_sym) = std::env::var_os("NVM_SYMLINK") {
            push_unique(PathBuf::from(nvm_sym));
        }
        if let Some(nvm_home) = std::env::var_os("NVM_HOME") {
            for child in list_non_symlink_subdirs(Path::new(&nvm_home)) {
                push_unique(child);
            }
        }
        if let Some(fnm_dir) = std::env::var_os("FNM_DIR") {
            for child in list_fnm_node_dirs(Path::new(&fnm_dir)) {
                push_unique(child);
            }
        } else if let Some(appdata) = std::env::var_os("APPDATA") {
            for child in list_fnm_node_dirs(&PathBuf::from(appdata).join("fnm")) {
                push_unique(child);
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let scoop_apps = PathBuf::from(profile).join("scoop").join("apps");
            push_unique(scoop_apps.join("nodejs").join("current"));
            push_unique(scoop_apps.join("nodejs-lts").join("current"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let home_path = PathBuf::from(home);
            for child in
                list_non_symlink_subdirs(&home_path.join(".nvm").join("versions").join("node"))
            {
                push_unique(child.join("bin"));
            }
            for child in list_fnm_node_dirs(&home_path.join(".local").join("share").join("fnm")) {
                push_unique(child.join("bin"));
            }
        }
    }

    roots
}

fn list_non_symlink_subdirs(parent: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.file_type().is_dir()
        {
            result.push(path);
        }
    }
    result.sort();
    result
}

fn list_fnm_node_dirs(fnm_dir: &Path) -> Vec<PathBuf> {
    let versions_dir = fnm_dir.join("node-versions");
    list_non_symlink_subdirs(&versions_dir)
        .into_iter()
        .map(|ver| ver.join("installation"))
        .filter(|path| is_existing_dir(path))
        .collect()
}

fn find_sibling_executable(dir: &Path, name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
        name.to_owned(),
    ];
    #[cfg(not(windows))]
    let candidates = [name.to_owned()];

    for filename in candidates {
        let path = dir.join(filename);
        if fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
            return Some(path);
        }
    }
    None
}

fn is_existing_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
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
    fn parses_node_version_strings() {
        assert_eq!(parse_node_version("v20.19.0\r\n"), Some("20.19.0".into()));
        assert_eq!(parse_node_version("22.14.0"), Some("22.14.0".into()));
        assert_eq!(
            parse_node_version("v23.0.0-nightly.1"),
            Some("23.0.0-nightly.1".into())
        );
        assert_eq!(parse_node_version("not-a-version"), None);
        assert_eq!(parse_node_version("v20.19"), None);
        assert_eq!(parse_node_version("v20.19.0.1"), None);
    }

    #[test]
    fn generates_unique_runtime_ids_even_on_leaf_collisions() {
        let mut used = HashSet::new();
        let a = make_unique_runtime_id(Some("20.19.0"), Path::new("a/bin"), Some(0), &mut used);
        let b = make_unique_runtime_id(Some("20.19.0"), Path::new("b/bin"), Some(1), &mut used);
        let c = make_unique_runtime_id(None, Path::new("c/bin"), None, &mut used);
        assert_eq!(a, "node:20.19.0:bin");
        assert_eq!(b, "node:20.19.0:bin:1");
        assert_eq!(c, "node:unknown:bin");
    }

    #[test]
    fn enumerates_fnm_and_nvm_version_directories_without_symlinks() {
        let root = std::env::temp_dir().join(format!("nexora-rt-disc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let nvm_v20 = root.join("nvm").join("v20.19.0");
        let fnm_v22 = root
            .join("fnm")
            .join("node-versions")
            .join("v22.14.0")
            .join("installation");
        fs::create_dir_all(&nvm_v20).unwrap();
        fs::create_dir_all(&fnm_v22).unwrap();

        let nvm_dirs = list_non_symlink_subdirs(&root.join("nvm"));
        let fnm_dirs = list_fnm_node_dirs(&root.join("fnm"));
        assert_eq!(nvm_dirs, vec![nvm_v20]);
        assert_eq!(fnm_dirs, vec![fnm_v22]);

        let _ = fs::remove_dir_all(&root);
    }
}
