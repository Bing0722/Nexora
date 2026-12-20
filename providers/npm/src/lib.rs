//! Nexora npm 全局包管理 Provider（`nexora.provider-npm`）。
//!
//! - 只读能力：`provider.npm.list`（含多路径 `installations` 列表）、`provider.npm.outdated`。
//! - 写操作：`provider.npm.install`、`provider.npm.uninstall`、`provider.npm.upgrade`
//!   均强制要求 `confirmed: true`、严格校验包名与版本规范、直接调用可执行文件（禁止拼接 shell）。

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
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

/// 插件稳定标识。
pub const PLUGIN_ID: &str = "nexora.provider-npm";
/// npm 全局包枚举服务标识。
pub const SERVICE_PROVIDER_NPM_LIST: &str = "provider.npm.list";
/// npm 全局包可升级版本检查服务标识。
pub const SERVICE_PROVIDER_NPM_OUTDATED: &str = "provider.npm.outdated";
/// npm 全局包安装服务标识（需显式确认）。
pub const SERVICE_PROVIDER_NPM_INSTALL: &str = "provider.npm.install";
/// npm 全局包卸载服务标识（需显式确认）。
pub const SERVICE_PROVIDER_NPM_UNINSTALL: &str = "provider.npm.uninstall";
/// npm 全局包升级服务标识（需显式确认）。
pub const SERVICE_PROVIDER_NPM_UPGRADE: &str = "provider.npm.upgrade";

const MAX_PACKAGE_JSON_BYTES: u64 = 256 * 1024;
const MAX_CMD_OUTPUT_BYTES: u64 = 512 * 1024;
const MAX_PACKAGE_NAME_LEN: usize = 214;
/// Node.js 安装目录自带的运行时组件包名，不应混入用户全局软件包列表。
const NODE_BUNDLED_PACKAGES: &[&str] = &["npm", "corepack"];
const ROOT_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const OUTDATED_TIMEOUT: Duration = Duration::from_secs(20);
const MUTATION_TIMEOUT: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// npm 命令执行器契约（便于无副作用测试替换）。
pub trait NpmCommandRunner: Send + Sync + 'static {
    /// 查询指定 `npm` 对应的真实全局 `node_modules` 根目录（如 Windows MSI 指向 `%APPDATA%\npm\node_modules`）。
    fn global_root(&self, npm_bin: &Path, node_dir: Option<&Path>) -> Option<PathBuf>;

    /// 执行 `npm outdated -g --json`，返回解析后的 JSON 对象。
    fn outdated_json(
        &self,
        npm_bin: &Path,
        node_dir: Option<&Path>,
        timeout: Duration,
    ) -> Result<Value, String>;

    /// 执行受确认的 npm 全局写操作（`install` / `uninstall` / `upgrade`）。
    fn run_mutation(
        &self,
        npm_bin: &Path,
        node_dir: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String>;
}

/// 空执行器（默认用于纯文件系统测试，避免触发任何真实 `npm` 子进程）。
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopNpmRunner;

impl NpmCommandRunner for NoopNpmRunner {
    fn global_root(&self, _npm_bin: &Path, _node_dir: Option<&Path>) -> Option<PathBuf> {
        None
    }

    fn outdated_json(
        &self,
        _npm_bin: &Path,
        _node_dir: Option<&Path>,
        _timeout: Duration,
    ) -> Result<Value, String> {
        Err("当前模式未启用实时 npm 命令执行器".to_owned())
    }

    fn run_mutation(
        &self,
        _npm_bin: &Path,
        _node_dir: Option<&Path>,
        _args: &[String],
        _timeout: Duration,
    ) -> Result<String, String> {
        Err("当前模式未启用实时 npm 命令执行器".to_owned())
    }
}

/// npm 提供者运行时可热更新配置（代理与用户自定义目录）。
#[derive(Clone, Debug, Default)]
pub struct NpmRuntimeConfig {
    /// 可选 HTTP/HTTPS/SOCKS5 代理地址（仅注入子进程环境变量）。
    pub proxy: Option<String>,
    /// 用户显式指定的额外 npm/node 或 `node_modules` 目录列表。
    pub custom_dirs: Vec<String>,
}

/// 直接调用系统 `node`/`npm` 的执行器（不经 shell 拼接、Windows 隐藏控制台窗口）。
#[derive(Clone, Debug, Default)]
pub struct SystemNpmRunner {
    config: Arc<RwLock<NpmRuntimeConfig>>,
}

impl SystemNpmRunner {
    fn with_config(config: Arc<RwLock<NpmRuntimeConfig>>) -> Self {
        Self { config }
    }

    fn build_command(
        npm_bin: &Path,
        node_dir: Option<&Path>,
        args: &[String],
        proxy: Option<&str>,
    ) -> Command {
        // Windows 下优先以同级 node.exe 直接运行 npm-cli.js，避开 .cmd 包装器的引号与 shell 风险。
        let sibling_dir = node_dir.or_else(|| npm_bin.parent());
        let mut cmd = if let Some(dir) = sibling_dir
            && let Some((node_exe, npm_cli)) = locate_direct_npm_cli(dir)
        {
            let mut c = Command::new(node_exe);
            c.arg(npm_cli);
            c
        } else {
            Command::new(npm_bin)
        };
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // 将目标 Node 目录置于子进程 PATH 最前，确保生命周期脚本绑定到对应运行时。
        if let Some(dir) = sibling_dir {
            let mut paths = vec![dir.to_path_buf()];
            if let Some(existing) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }

        if let Some(proxy_url) = proxy {
            for key in [
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "http_proxy",
                "https_proxy",
                "npm_config_proxy",
                "npm_config_https_proxy",
            ] {
                cmd.env(key, proxy_url);
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd
    }

    fn execute(
        &self,
        npm_bin: &Path,
        node_dir: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<(Option<i32>, String, String), String> {
        let proxy = self.config.read().ok().and_then(|cfg| cfg.proxy.clone());
        let mut cmd = Self::build_command(npm_bin, node_dir, args, proxy.as_deref());
        let mut child = cmd.spawn().map_err(|err| format!("无法启动 npm：{err}"))?;

        let stdout_handle = child.stdout.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.take(MAX_CMD_OUTPUT_BYTES).read_to_end(&mut buf);
                String::from_utf8_lossy(&buf).into_owned()
            })
        });
        let stderr_handle = child.stderr.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.take(MAX_CMD_OUTPUT_BYTES).read_to_end(&mut buf);
                String::from_utf8_lossy(&buf).into_owned()
            })
        });

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(
                            "npm 命令执行超时，请手动确认实际状态（禁止自动重试）".to_owned()
                        );
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("等待 npm 退出失败：{err}"));
                }
            }
        };

        let stdout = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        Ok((status.code(), stdout, stderr))
    }
}

fn locate_direct_npm_cli(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    #[cfg(windows)]
    let node_names = ["node.exe", "node"];
    #[cfg(not(windows))]
    let node_names = ["node"];

    let node_exe = node_names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| fs::metadata(path).is_ok_and(|meta| meta.is_file()))?;

    let direct_cli = dir
        .join("node_modules")
        .join("npm")
        .join("bin")
        .join("npm-cli.js");
    if fs::metadata(&direct_cli).is_ok_and(|meta| meta.is_file()) {
        return Some((node_exe, direct_cli));
    }
    if let Some(parent) = dir.parent() {
        let unix_cli = parent
            .join("lib")
            .join("node_modules")
            .join("npm")
            .join("bin")
            .join("npm-cli.js");
        if fs::metadata(&unix_cli).is_ok_and(|meta| meta.is_file()) {
            return Some((node_exe, unix_cli));
        }
    }
    None
}

impl NpmCommandRunner for SystemNpmRunner {
    fn global_root(&self, npm_bin: &Path, node_dir: Option<&Path>) -> Option<PathBuf> {
        let args = vec!["root".to_owned(), "-g".to_owned()];
        let (code, stdout, _) = self
            .execute(npm_bin, node_dir, &args, ROOT_PROBE_TIMEOUT)
            .ok()?;
        if code != Some(0) {
            return None;
        }
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return None;
        }
        let path = PathBuf::from(trimmed);
        is_real_dir(&path).then_some(path)
    }

    fn outdated_json(
        &self,
        npm_bin: &Path,
        node_dir: Option<&Path>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let args = vec!["outdated".to_owned(), "-g".to_owned(), "--json".to_owned()];
        let (code, stdout, stderr) = self.execute(npm_bin, node_dir, &args, timeout)?;
        // npm outdated 在存在可升级包时按约定返回退出码 1。
        if !matches!(code, Some(0) | Some(1)) {
            return Err(summarize_command_error(&stderr, &stdout, code));
        }
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_str::<Value>(trimmed)
            .map_err(|err| format!("解析 npm outdated 输出失败：{err}"))
    }

    fn run_mutation(
        &self,
        npm_bin: &Path,
        node_dir: Option<&Path>,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, String> {
        let (code, stdout, stderr) = self.execute(npm_bin, node_dir, args, timeout)?;
        if code == Some(0) {
            let line = stdout
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("completed")
                .trim();
            Ok(line.chars().take(200).collect())
        } else {
            Err(summarize_command_error(&stderr, &stdout, code))
        }
    }
}

fn summarize_command_error(stderr: &str, stdout: &str, code: Option<i32>) -> String {
    let pick = |text: &str| {
        text.lines()
            .map(str::trim)
            .find(|line| line.contains("ERR!") || !line.is_empty())
            .map(|line| line.chars().take(240).collect::<String>())
    };
    pick(stderr)
        .or_else(|| pick(stdout))
        .unwrap_or_else(|| format!("npm 退出码 {:?}", code))
}

/// npm 全局包管理 Provider。
#[derive(Clone)]
pub struct NpmProviderPlugin {
    runner: Arc<dyn NpmCommandRunner>,
    config: Arc<RwLock<NpmRuntimeConfig>>,
}

impl Default for NpmProviderPlugin {
    fn default() -> Self {
        Self {
            runner: Arc::new(NoopNpmRunner),
            config: Arc::new(RwLock::new(NpmRuntimeConfig::default())),
        }
    }
}

impl NpmProviderPlugin {
    /// 创建启用真实 [`SystemNpmRunner`] 的 npm Provider。
    pub fn system() -> Self {
        let config = Arc::new(RwLock::new(NpmRuntimeConfig::default()));
        Self {
            runner: Arc::new(SystemNpmRunner::with_config(Arc::clone(&config))),
            config,
        }
    }

    /// 创建使用自定义 [`NpmCommandRunner`] 的 npm Provider（供测试替换）。
    pub fn with_runner(runner: Arc<dyn NpmCommandRunner>) -> Self {
        Self {
            runner,
            config: Arc::new(RwLock::new(NpmRuntimeConfig::default())),
        }
    }

    /// 热更新代理地址与用户指定的额外目录列表。
    pub fn update_runtime_config(&self, proxy: Option<String>, custom_dirs: Vec<String>) {
        if let Ok(mut cfg) = self.config.write() {
            cfg.proxy = proxy;
            cfg.custom_dirs = custom_dirs;
        }
    }
}

#[derive(Clone, Debug)]
struct RuntimeRef {
    id: String,
    version: Option<String>,
    root: Option<String>,
    node_bin: Option<String>,
    npm_bin: Option<String>,
    path_index: Option<u64>,
    active: bool,
    source: String,
}

#[derive(Clone, Debug)]
struct CandidateRoot {
    key: String,
    path: PathBuf,
    path_index: Option<u64>,
    active: bool,
    npm_bin: Option<String>,
    source: String,
}

#[derive(Clone, Debug)]
struct ScannedPackage {
    name: String,
    version: Option<String>,
    install_path: String,
    description: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    bins: Vec<String>,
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
            services: vec![
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_NPM_LIST.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec![
                        "runtime.node.list".to_owned(),
                        "env.path.resolve".to_owned(),
                    ],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_NPM_OUTDATED.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: vec![
                        "runtime.node.list".to_owned(),
                        "env.path.resolve".to_owned(),
                    ],
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_NPM_INSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_NPM_UNINSTALL.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
                ServiceDescriptor {
                    id: SERVICE_PROVIDER_NPM_UPGRADE.to_owned(),
                    version: "1.0.0".to_owned(),
                    permissions: Vec::new(),
                },
            ],
        }
    }

    fn invoke_service(
        &self,
        ctx: &PluginContext,
        params: ServiceInvokeParams,
    ) -> Result<Value, RpcError> {
        match params.service.as_str() {
            SERVICE_PROVIDER_NPM_LIST => self.handle_list(ctx),
            SERVICE_PROVIDER_NPM_OUTDATED => self.handle_outdated(ctx, &params.input),
            SERVICE_PROVIDER_NPM_INSTALL => self.handle_install(&params.input),
            SERVICE_PROVIDER_NPM_UNINSTALL => self.handle_uninstall(&params.input),
            SERVICE_PROVIDER_NPM_UPGRADE => self.handle_upgrade(&params.input),
            _ => Err(RpcError::service_unavailable(params.service)),
        }
    }
}

struct DiscoveredRoots {
    roots_by_key: HashMap<String, CandidateRoot>,
    runtimes_by_root: HashMap<String, Vec<RuntimeRef>>,
    warnings: Vec<String>,
    runtime_service_available: bool,
}

impl NpmProviderPlugin {
    fn discover_roots(&self, ctx: &PluginContext) -> Result<DiscoveredRoots, RpcError> {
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
        let mut known_runtime_dirs: HashSet<String> = HashSet::new();
        let mut known_runtime_npm_bins: HashSet<String> = HashSet::new();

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
                        let node_root = rt.get("root").and_then(Value::as_str).map(str::to_owned);
                        let node_bin = rt
                            .get("node_bin")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let npm_bin = rt.get("npm_bin").and_then(Value::as_str).map(str::to_owned);
                        let source = rt
                            .get("source")
                            .and_then(Value::as_str)
                            .unwrap_or("path")
                            .to_owned();
                        let path_index = rt.get("path_index").and_then(Value::as_u64);
                        let active = rt.get("active").and_then(Value::as_bool).unwrap_or(false);
                        let version = rt
                            .get("version")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned);

                        // 优先询问 `npm root -g` 以精确识别 Windows MSI 分离式前缀（如 %APPDATA%\npm\node_modules）。
                        let mut nm_paths = Vec::new();
                        if let Some(ref npm_raw) = npm_bin {
                            let node_dir = node_root.as_deref().map(Path::new);
                            if let Some(global_nm) =
                                self.runner.global_root(Path::new(npm_raw), node_dir)
                            {
                                nm_paths.push(global_nm);
                            }
                        }
                        if nm_paths.is_empty()
                            && let Some(nm_raw) = rt
                                .get("global_node_modules")
                                .and_then(Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                        {
                            nm_paths.push(PathBuf::from(nm_raw));
                        }

                        if !nm_paths.is_empty() {
                            if let Some(ref root_raw) = node_root {
                                known_runtime_dirs.insert(normalize_path_key(Path::new(root_raw)));
                            }
                            if let Some(ref bin_raw) = node_bin
                                && let Some(parent) = Path::new(bin_raw).parent()
                            {
                                known_runtime_dirs.insert(normalize_path_key(parent));
                            }
                            if let Some(ref npm_raw) = npm_bin {
                                let npm_path = Path::new(npm_raw);
                                known_runtime_npm_bins.insert(normalize_path_key(npm_path));
                                if let Some(parent) = npm_path.parent() {
                                    known_runtime_dirs.insert(normalize_path_key(parent));
                                }
                            }
                        }

                        for nm_path in nm_paths {
                            let key = normalize_path_key(&nm_path);
                            upsert_root(
                                &mut roots_by_key,
                                key.clone(),
                                nm_path,
                                path_index,
                                active,
                                npm_bin.clone(),
                                source.clone(),
                            );
                            runtimes_by_root.entry(key).or_default().push(RuntimeRef {
                                id: id.to_owned(),
                                version: version.clone(),
                                root: node_root.clone(),
                                node_bin: node_bin.clone(),
                                npm_bin: npm_bin.clone(),
                                path_index,
                                active,
                                source: source.clone(),
                            });
                        }
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("runtime_unavailable");
            }
            Err(err) => return Err(err),
        }

        let mut env_service_available = false;
        match ctx.invoke_service("env.path.resolve", "^1.0", json!({ "names": ["npm"] })) {
            Ok(val) => {
                env_service_available = true;
                if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                    for entry in entries {
                        if entry.get("name").and_then(Value::as_str) != Some("npm") {
                            continue;
                        }
                        let Some(dir_raw) = entry.get("dir").and_then(Value::as_str) else {
                            continue;
                        };
                        let npm_path = entry.get("path").and_then(Value::as_str).map(str::to_owned);
                        // 若该目录或 npm 可执行文件已归属某个已知 Node 运行时，跳过将其同级 node_modules 误报为孤儿前缀。
                        let dir_key = normalize_path_key(Path::new(dir_raw));
                        let npm_known = npm_path.as_deref().is_some_and(|p| {
                            known_runtime_npm_bins.contains(&normalize_path_key(Path::new(p)))
                        });
                        if known_runtime_dirs.contains(&dir_key) || npm_known {
                            continue;
                        }
                        let path_index = entry.get("path_index").and_then(Value::as_u64);
                        let active = entry
                            .get("active")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);

                        let Some(nm_path) = resolve_global_node_modules(Path::new(dir_raw)) else {
                            continue;
                        };
                        let key = normalize_path_key(&nm_path);
                        upsert_root(
                            &mut roots_by_key,
                            key,
                            nm_path,
                            path_index,
                            active,
                            npm_path,
                            "path".to_owned(),
                        );
                    }
                }
            }
            Err(err) if err.error_code() == ErrorCode::ServiceUnavailable => {
                push_warning("env_unavailable");
            }
            Err(err) => return Err(err),
        }

        let custom_dirs = self
            .config
            .read()
            .map(|c| c.custom_dirs.clone())
            .unwrap_or_default();
        for raw_dir in custom_dirs {
            let dir = PathBuf::from(raw_dir.trim());
            if !dir.is_dir() {
                continue;
            }
            let npm_bin = find_custom_npm_executable(&dir);
            let nm_path = if let Some(ref bin) = npm_bin {
                self.runner
                    .global_root(bin, Some(&dir))
                    .or_else(|| resolve_custom_npm_modules_dir(&dir))
            } else {
                resolve_custom_npm_modules_dir(&dir)
            };
            let Some(nm_path) = nm_path else {
                continue;
            };
            let key = normalize_path_key(&nm_path);
            if roots_by_key.contains_key(&key) {
                continue;
            }
            upsert_root(
                &mut roots_by_key,
                key,
                nm_path,
                None,
                false,
                npm_bin.map(|p| p.to_string_lossy().into_owned()),
                "custom".to_owned(),
            );
        }

        let runtime_effectively_unavailable =
            !runtime_service_available || (runtime_env_unavailable && runtimes_by_root.is_empty());
        if runtime_effectively_unavailable && !env_service_available && roots_by_key.is_empty() {
            return Err(RpcError::service_unavailable(SERVICE_PROVIDER_NPM_LIST));
        }

        Ok(DiscoveredRoots {
            roots_by_key,
            runtimes_by_root,
            warnings,
            runtime_service_available,
        })
    }

    fn handle_list(&self, ctx: &PluginContext) -> Result<Value, RpcError> {
        let DiscoveredRoots {
            roots_by_key,
            runtimes_by_root,
            mut warnings,
            runtime_service_available,
        } = self.discover_roots(ctx)?;
        let mut seen_warnings: HashSet<String> = warnings.iter().cloned().collect();
        let mut push_warning = |code: &str| {
            if seen_warnings.insert(code.to_owned()) {
                warnings.push(code.to_owned());
            }
        };

        let mut roots: Vec<CandidateRoot> = roots_by_key.into_values().collect();
        roots.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.key.cmp(&b.key))
        });

        let mut used_ids = HashSet::new();
        let mut collected = Vec::new();
        let mut installations = Vec::new();

        for (root_idx, root) in roots.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let matched = runtimes_by_root.get(&root.key);
            let (
                runtime_label,
                runtime_id,
                node_version,
                node_bin,
                eff_npm_bin,
                attribution,
                eff_path_index,
                eff_active,
                eff_source,
            ) = match matched {
                Some(list) if list.len() == 1 => {
                    let rt = &list[0];
                    let label = match rt.version.as_deref() {
                        Some(ver) => format!("node@{ver}"),
                        None => "node@unknown".to_owned(),
                    };
                    (
                        Value::String(label),
                        Value::String(rt.id.clone()),
                        rt.version.clone(),
                        rt.node_bin.clone(),
                        rt.npm_bin.clone().or_else(|| root.npm_bin.clone()),
                        "matched",
                        rt.path_index.or(root.path_index),
                        rt.active || root.active,
                        rt.source.clone(),
                    )
                }
                Some(list) if list.len() > 1 => {
                    push_warning("ambiguous_runtime_root");
                    (
                        Value::Null,
                        Value::Null,
                        None,
                        None,
                        root.npm_bin.clone(),
                        "unknown",
                        root.path_index,
                        root.active,
                        root.source.clone(),
                    )
                }
                _ => {
                    if runtime_service_available && root.source != "custom" {
                        push_warning("orphan_npm_prefix");
                    }
                    (
                        Value::Null,
                        Value::Null,
                        None,
                        None,
                        root.npm_bin.clone(),
                        "unknown",
                        root.path_index,
                        root.active,
                        root.source.clone(),
                    )
                }
            };

            let scope_key = runtime_id
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| unknown_prefix_scope(&root.path, root_idx));

            let skip_bundled = is_bundled_node_modules_root(&root.path, matched);
            let (packages, had_skipped_meta) =
                scan_node_modules_dir(&root.path, skip_bundled, ctx)?;
            if had_skipped_meta {
                push_warning("package_metadata_skipped");
            }

            let prefix = root
                .path
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.path.to_string_lossy().into_owned());
            let global_nm_str = root.path.to_string_lossy().into_owned();
            let display_label = match node_version.as_deref() {
                Some(ver) => format!("Node {ver}"),
                None if eff_source == "custom" => "npm (自定义)".to_owned(),
                None => {
                    if eff_active {
                        "npm (当前 PATH)".to_owned()
                    } else {
                        "npm (独立前缀)".to_owned()
                    }
                }
            };

            installations.push(json!({
                "id": scope_key,
                "label": display_label,
                "node_version": node_version,
                "node_bin": node_bin,
                "npm_bin": eff_npm_bin,
                "prefix": prefix,
                "global_node_modules": global_nm_str,
                "path_index": eff_path_index,
                "active": eff_active,
                "source": eff_source,
                "package_count": packages.len()
            }));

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
                    "installation_id": scope_key.clone(),
                    "npm_bin": eff_npm_bin.clone(),
                    "install_path": pkg.install_path,
                    "description": pkg.description,
                    "license": pkg.license,
                    "homepage": pkg.homepage,
                    "bins": pkg.bins,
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
            "installations": installations,
            "warnings": warnings,
            "next_cursor": null
        }))
    }

    fn handle_outdated(&self, ctx: &PluginContext, input: &Value) -> Result<Value, RpcError> {
        let filter_id = input
            .get("installation_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        let DiscoveredRoots {
            roots_by_key,
            runtimes_by_root,
            mut warnings,
            ..
        } = self.discover_roots(ctx)?;
        let mut updates = Vec::new();
        let mut checked_npm = HashSet::new();

        let mut roots: Vec<CandidateRoot> = roots_by_key.into_values().collect();
        roots.sort_by(|a, b| {
            a.path_index
                .unwrap_or(u64::MAX)
                .cmp(&b.path_index.unwrap_or(u64::MAX))
                .then_with(|| a.key.cmp(&b.key))
        });

        for (root_idx, root) in roots.into_iter().enumerate() {
            if ctx.is_cancelled() {
                return Err(RpcError::cancelled(None));
            }
            let matched = runtimes_by_root.get(&root.key);
            let (inst_id, node_dir, npm_bin) = match matched {
                Some(list) if list.len() == 1 => {
                    let rt = &list[0];
                    (
                        rt.id.clone(),
                        rt.root.clone(),
                        rt.npm_bin.clone().or_else(|| root.npm_bin.clone()),
                    )
                }
                _ => (
                    unknown_prefix_scope(&root.path, root_idx),
                    None,
                    root.npm_bin.clone(),
                ),
            };

            if let Some(target) = filter_id
                && inst_id != target
            {
                continue;
            }
            let Some(npm_raw) = npm_bin else {
                warnings.push(format!("missing_npm_bin:{inst_id}"));
                continue;
            };
            let npm_path = PathBuf::from(&npm_raw);
            let npm_key = normalize_path_key(&npm_path);
            if !checked_npm.insert(npm_key) {
                continue;
            }
            let skip_bundled = is_bundled_node_modules_root(&root.path, matched);
            let node_dir_path = node_dir.as_deref().map(Path::new);
            match self
                .runner
                .outdated_json(&npm_path, node_dir_path, OUTDATED_TIMEOUT)
            {
                Ok(Value::Object(map)) => {
                    for (name, meta) in map {
                        if skip_bundled && is_bundled_package_name(&name) {
                            continue;
                        }
                        let current = meta
                            .get("current")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let wanted = meta
                            .get("wanted")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        let latest = meta
                            .get("latest")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        if latest.is_some() {
                            updates.push(json!({
                                "installation_id": inst_id.clone(),
                                "name": name,
                                "current": current,
                                "wanted": wanted,
                                "latest": latest
                            }));
                        }
                    }
                }
                Ok(_) => warnings.push(format!("outdated_invalid_output:{inst_id}")),
                Err(reason) => warnings.push(format!("outdated_failed:{inst_id}:{reason}")),
            }
        }

        Ok(json!({
            "updates": updates,
            "warnings": warnings
        }))
    }

    fn handle_install(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmation(SERVICE_PROVIDER_NPM_INSTALL, input)?;
        let npm_bin = require_existing_npm_bin(input)?;
        let spec = input
            .get("spec")
            .or_else(|| input.get("name"))
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("缺少安装包名称 spec", Some("spec".into())))?;
        validate_package_spec(spec)?;

        let args = vec![
            "install".to_owned(),
            "-g".to_owned(),
            "--no-audit".to_owned(),
            "--no-fund".to_owned(),
            "--".to_owned(),
            spec.to_owned(),
        ];
        let node_dir = npm_bin.parent();
        let summary = self
            .runner
            .run_mutation(&npm_bin, node_dir, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({
            "ok": true,
            "action": "install",
            "target": spec,
            "summary": summary
        }))
    }

    fn handle_uninstall(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmation(SERVICE_PROVIDER_NPM_UNINSTALL, input)?;
        let npm_bin = require_existing_npm_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("缺少待卸载包名 name", Some("name".into())))?;
        validate_package_name(name)?;

        let args = vec![
            "uninstall".to_owned(),
            "-g".to_owned(),
            "--".to_owned(),
            name.to_owned(),
        ];
        let node_dir = npm_bin.parent();
        let summary = self
            .runner
            .run_mutation(&npm_bin, node_dir, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({
            "ok": true,
            "action": "uninstall",
            "target": name,
            "summary": summary
        }))
    }

    fn handle_upgrade(&self, input: &Value) -> Result<Value, RpcError> {
        require_confirmation(SERVICE_PROVIDER_NPM_UPGRADE, input)?;
        let npm_bin = require_existing_npm_bin(input)?;
        let name = input
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("缺少待升级包名 name", Some("name".into())))?;
        validate_package_name(name)?;

        let target_spec = match input
            .get("target_version")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            Some(ver) => {
                let combined = format!("{name}@{ver}");
                validate_package_spec(&combined)?;
                combined
            }
            None => format!("{name}@latest"),
        };

        let args = vec![
            "install".to_owned(),
            "-g".to_owned(),
            "--no-audit".to_owned(),
            "--no-fund".to_owned(),
            "--".to_owned(),
            target_spec.clone(),
        ];
        let node_dir = npm_bin.parent();
        let summary = self
            .runner
            .run_mutation(&npm_bin, node_dir, &args, MUTATION_TIMEOUT)
            .map_err(RpcError::internal)?;
        Ok(json!({
            "ok": true,
            "action": "upgrade",
            "target": target_spec,
            "summary": summary
        }))
    }
}

fn require_confirmation(service: &str, input: &Value) -> Result<(), RpcError> {
    if input.get("confirmed").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(RpcError::permission_denied(
            Some(service.to_owned()),
            "写操作必须先经用户显式确认",
        ))
    }
}

fn require_existing_npm_bin(input: &Value) -> Result<PathBuf, RpcError> {
    let raw = input
        .get("npm_bin")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            RpcError::invalid_params(
                "缺少目标 npm 可执行文件路径 npm_bin",
                Some("npm_bin".into()),
            )
        })?;
    let path = PathBuf::from(raw);
    if !fs::metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return Err(RpcError::invalid_params(
            "指定的 npm 可执行文件不存在",
            Some("npm_bin".into()),
        ));
    }
    Ok(path)
}

/// 严格校验 npm 包名（支持 `@scope/name`，拒绝选项前缀、空白与 shell 元字符）。
pub fn validate_package_name(name: &str) -> Result<(), RpcError> {
    if name.is_empty() || name.len() > MAX_PACKAGE_NAME_LEN {
        return Err(RpcError::invalid_params(
            "包名长度非法",
            Some("name".into()),
        ));
    }
    if name.starts_with('-') || name.starts_with('.') || name.contains("..") {
        return Err(RpcError::invalid_params(
            "包名禁止以连字符/点开头或包含路径跳转",
            Some("name".into()),
        ));
    }
    if let Some(rest) = name.strip_prefix('@') {
        let Some((scope, pkg)) = rest.split_once('/') else {
            return Err(RpcError::invalid_params(
                "作用域包名必须为 @scope/name 格式",
                Some("name".into()),
            ));
        };
        if pkg.contains('/') || !is_valid_pkg_segment(scope) || !is_valid_pkg_segment(pkg) {
            return Err(RpcError::invalid_params(
                "作用域包名含非法字符",
                Some("name".into()),
            ));
        }
        return Ok(());
    }
    if !is_valid_pkg_segment(name) {
        return Err(RpcError::invalid_params(
            "包名含非法字符",
            Some("name".into()),
        ));
    }
    Ok(())
}

/// 严格校验 npm 包安装规范（`name` 或 `name@version/tag`）。
pub fn validate_package_spec(spec: &str) -> Result<(), RpcError> {
    if spec.is_empty() || spec.len() > MAX_PACKAGE_NAME_LEN + 64 {
        return Err(RpcError::invalid_params(
            "包规范长度非法",
            Some("spec".into()),
        ));
    }
    if spec.starts_with('-') || spec.contains("..") || spec.contains(':') {
        return Err(RpcError::invalid_params(
            "禁止传递选项、协议地址或路径跳转",
            Some("spec".into()),
        ));
    }
    let (name, version) = if let Some(rest) = spec.strip_prefix('@') {
        match rest.find('@') {
            Some(pos) => (&spec[..pos + 1], Some(&rest[pos + 1..])),
            None => (spec, None),
        }
    } else {
        match spec.split_once('@') {
            Some((n, v)) => (n, Some(v)),
            None => (spec, None),
        }
    };
    validate_package_name(name)?;
    if let Some(ver) = version
        && (ver.is_empty()
            || ver.starts_with('-')
            || !ver.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'^' | b'~')
            }))
    {
        return Err(RpcError::invalid_params(
            "版本号或标签含非法字符",
            Some("spec".into()),
        ));
    }
    Ok(())
}

fn is_valid_pkg_segment(seg: &str) -> bool {
    !seg.is_empty()
        && !seg.starts_with('.')
        && !seg.starts_with('-')
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'~'))
}

fn upsert_root(
    map: &mut HashMap<String, CandidateRoot>,
    key: String,
    path: PathBuf,
    path_index: Option<u64>,
    active: bool,
    npm_bin: Option<String>,
    source: String,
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
            if existing.npm_bin.is_none() {
                existing.npm_bin = npm_bin;
            }
        }
        None => {
            map.insert(
                key.clone(),
                CandidateRoot {
                    key,
                    path,
                    path_index,
                    active,
                    npm_bin,
                    source,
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

fn is_bundled_package_name(name: &str) -> bool {
    NODE_BUNDLED_PACKAGES
        .iter()
        .any(|bundled| bundled.eq_ignore_ascii_case(name))
}

fn is_bundled_node_modules_root(root: &Path, matched: Option<&Vec<RuntimeRef>>) -> bool {
    let root_key = normalize_path_key(root);
    if let Some(list) = matched {
        for rt in list {
            if let Some(ref rt_root_raw) = rt.root {
                let rt_root = Path::new(rt_root_raw);
                if normalize_path_key(&rt_root.join("node_modules")) == root_key {
                    return true;
                }
                if let Some(parent) = rt_root.parent()
                    && normalize_path_key(&parent.join("lib").join("node_modules")) == root_key
                {
                    return true;
                }
            }
        }
    }
    if let Some(parent) = root.parent() {
        #[cfg(windows)]
        let node_names = ["node.exe", "node"];
        #[cfg(not(windows))]
        let node_names = ["node"];
        if node_names
            .iter()
            .any(|name| fs::metadata(parent.join(name)).is_ok_and(|meta| meta.is_file()))
        {
            return true;
        }
    }
    false
}

fn scan_node_modules_dir(
    root: &Path,
    skip_bundled_runtime_pkgs: bool,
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
        if skip_bundled_runtime_pkgs && is_bundled_package_name(name_str) {
            continue;
        }
        let entry_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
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
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(240).collect());
    let license = extract_license(obj.get("license"));
    let homepage = obj
        .get("homepage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && (s.starts_with("https://") || s.starts_with("http://")))
        .map(|s| s.chars().take(200).collect());
    let bins = extract_bins(obj.get("bin"), &name);

    ReadMetaOutcome::Found(ScannedPackage {
        name,
        version,
        install_path: pkg_dir.to_string_lossy().into_owned(),
        description,
        license,
        homepage,
        bins,
    })
}

fn extract_license(val: Option<&Value>) -> Option<String> {
    let raw = match val {
        Some(Value::String(s)) => s.trim(),
        Some(Value::Object(map)) => map.get("type").and_then(Value::as_str)?.trim(),
        _ => return None,
    };
    (!raw.is_empty()).then(|| raw.chars().take(48).collect())
}

fn extract_bins(val: Option<&Value>, pkg_name: &str) -> Vec<String> {
    match val {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            let short = pkg_name
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())
                .unwrap_or(pkg_name);
            vec![short.to_owned()]
        }
        Some(Value::Object(map)) => {
            let mut keys: Vec<String> = map
                .keys()
                .map(|k| k.trim())
                .filter(|k| !k.is_empty())
                .map(|k| k.chars().take(48).collect())
                .collect();
            keys.sort();
            keys.truncate(8);
            keys
        }
        _ => Vec::new(),
    }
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

fn find_custom_npm_executable(dir: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["npm.cmd", "npm.CMD", "npm"];
    #[cfg(not(windows))]
    let names = ["npm"];
    for base in [dir.to_path_buf(), dir.join("bin")] {
        for name in names {
            let candidate = base.join(name);
            if fs::metadata(&candidate).is_ok_and(|meta| meta.is_file()) {
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_custom_npm_modules_dir(dir: &Path) -> Option<PathBuf> {
    let direct_nm = dir.join("node_modules");
    if direct_nm.is_dir() {
        return Some(direct_nm);
    }
    let is_nm = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("node_modules"));
    if is_nm && dir.is_dir() {
        return Some(dir.to_path_buf());
    }
    resolve_global_node_modules(dir)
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

    #[test]
    fn validates_package_names_and_specs_strictly() {
        assert!(validate_package_name("typescript").is_ok());
        assert!(validate_package_name("@biomejs/biome").is_ok());
        assert!(validate_package_spec("typescript@5.8.2").is_ok());
        assert!(validate_package_spec("@biomejs/biome@latest").is_ok());

        for bad in [
            "",
            "-g",
            "--registry=https://evil",
            "foo && calc",
            "../evil",
            "file:./local",
            "@scope-only",
            "@a/b/c",
            "typescript@1.0 && echo",
        ] {
            assert!(
                validate_package_spec(bad).is_err(),
                "应拒绝非法包规范：{bad}"
            );
        }
    }

    #[test]
    fn extracts_sanitized_package_details_and_rejects_unsafe_homepage() {
        let dir = std::env::temp_dir().join(format!("nexora-npm-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pkg = json!({
            "name": "@biomejs/biome",
            "version": "1.9.4",
            "description": "  Fast formatter and linter  ",
            "license": { "type": "MIT" },
            "homepage": "javascript:alert(1)",
            "bin": { "biome": "./bin/biome", "b2": "./bin/b2" }
        });
        fs::write(dir.join("package.json"), pkg.to_string()).unwrap();

        let ReadMetaOutcome::Found(meta) = read_package_metadata(&dir, "fallback") else {
            panic!("预期成功读取元数据");
        };
        assert_eq!(
            meta.description.as_deref(),
            Some("Fast formatter and linter")
        );
        assert_eq!(meta.license.as_deref(), Some("MIT"));
        assert_eq!(meta.homepage, None, "禁止接受非 http(s) 主页链接");
        assert_eq!(meta.bins, vec!["b2", "biome"]);

        let pkg_https = json!({
            "name": "typescript",
            "version": "5.8.2",
            "license": "Apache-2.0",
            "homepage": "https://www.typescriptlang.org/",
            "bin": "./bin/tsc"
        });
        fs::write(dir.join("package.json"), pkg_https.to_string()).unwrap();
        let ReadMetaOutcome::Found(meta2) = read_package_metadata(&dir, "fallback") else {
            panic!("预期成功读取元数据");
        };
        assert_eq!(meta2.license.as_deref(), Some("Apache-2.0"));
        assert_eq!(
            meta2.homepage.as_deref(),
            Some("https://www.typescriptlang.org/")
        );
        assert_eq!(meta2.bins, vec!["typescript"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_dir_resolves_modules_and_updates_runtime_config() {
        let dir = std::env::temp_dir().join(format!("nexora-npm-custom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let nm = dir.join("node_modules");
        fs::create_dir_all(&nm).unwrap();

        assert_eq!(resolve_custom_npm_modules_dir(&dir), Some(nm.clone()));
        assert_eq!(resolve_custom_npm_modules_dir(&nm), Some(nm));

        let plugin = NpmProviderPlugin::default();
        plugin.update_runtime_config(
            Some("http://127.0.0.1:7890".to_owned()),
            vec![dir.to_string_lossy().into_owned()],
        );
        let cfg = plugin.config.read().unwrap();
        assert_eq!(cfg.proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(cfg.custom_dirs.len(), 1);
        drop(cfg);

        let _ = fs::remove_dir_all(&dir);
    }
}
