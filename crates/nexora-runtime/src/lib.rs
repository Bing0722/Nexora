//! Nexora 插件运行时抽象契约。
//!
//! 本 crate 仅依赖 [`nexora_protocol`] 与标准库，不绑定 Tokio、操作系统进程 API 或界面库。
//! 具体运行时适配器（如 `runtimes/process`）实现 [`PluginRuntime`] 与 [`RuntimeSession`]，
//! 使宿主、微内核与无窗口测试可以统一管理会话启动、收发、超时与回收。

use nexora_protocol::{IncomingFrameClass, MAX_FRAME_BYTES, Message, RpcError};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

/// 跨线程异步 Future 别名，供运行时 trait 在不绑定特定执行器的前提下返回异步结果。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 运行时资源与队列边界配置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeLimits {
    /// 单条协议帧最大字节数（默认 1 MiB）。
    pub max_frame_bytes: usize,
    /// 出站写入通道容量。
    pub outbound_queue_capacity: usize,
    /// 入站事件通道容量。
    pub inbound_queue_capacity: usize,
    /// 单行 `stderr` 脱敏诊断保留的最大字节数。
    pub stderr_line_limit: usize,
    /// `stderr` 尾部环形缓冲区保留的最大行数。
    pub stderr_ring_capacity: usize,
    /// 停用或退出时的默认宽限等待时长。
    pub shutdown_grace: Duration,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            max_frame_bytes: MAX_FRAME_BYTES,
            outbound_queue_capacity: 32,
            inbound_queue_capacity: 64,
            stderr_line_limit: 4096,
            stderr_ring_capacity: 64,
            shutdown_grace: Duration::from_secs(3),
        }
    }
}

/// 启动单个插件会话所需的描述。
///
/// 宿主应只传递明确指定的可信可执行文件、参数列表与最小必要环境变量，禁止拼接 shell 命令。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSpec {
    /// 期望的插件稳定标识（握手时会核对返回值，防止身份冒充）。
    pub plugin_id: String,
    /// 宿主为本次运行分配的唯一会话标识。
    pub session_id: String,
    /// 插件可执行文件绝对或可解析路径（必须为已存在的普通文件）。
    pub executable: PathBuf,
    /// 直接传递给子进程的参数列表。
    pub args: Vec<String>,
    /// 可选工作目录（若指定则必须为已存在目录）。
    pub working_dir: Option<PathBuf>,
    /// 显式注入的最小环境变量键值对。
    pub env: Vec<(String, String)>,
    /// 帧大小、通道容量与 `stderr` 预算。
    pub limits: RuntimeLimits,
}

impl LaunchSpec {
    /// 构造带默认限制的启动描述。
    pub fn new(
        plugin_id: impl Into<String>,
        session_id: impl Into<String>,
        executable: impl Into<PathBuf>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            session_id: session_id.into(),
            executable: executable.into(),
            args: Vec::new(),
            working_dir: None,
            env: Vec::new(),
            limits: RuntimeLimits::default(),
        }
    }

    /// 在拉起进程前校验启动描述的完整性与路径存在性。
    pub fn validate(&self) -> Result<(), RuntimeError> {
        if self.plugin_id.trim().is_empty() {
            return Err(RuntimeError::InvalidLaunchSpec(
                "插件 ID 不能为空".to_owned(),
            ));
        }
        if self.session_id.trim().is_empty() {
            return Err(RuntimeError::InvalidLaunchSpec(
                "会话 ID 不能为空".to_owned(),
            ));
        }
        if self.executable.as_os_str().is_empty() {
            return Err(RuntimeError::InvalidLaunchSpec(
                "可执行文件路径不能为空".to_owned(),
            ));
        }
        if !self.executable.is_file() {
            return Err(RuntimeError::InvalidLaunchSpec(
                "插件可执行文件不存在或不是普通文件".to_owned(),
            ));
        }
        if let Some(dir) = &self.working_dir
            && !dir.is_dir()
        {
            return Err(RuntimeError::InvalidLaunchSpec(
                "指定的工作目录不存在或不是目录".to_owned(),
            ));
        }
        Ok(())
    }
}

/// 子进程退出后的回收事实与脱敏诊断摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessExitInfo {
    /// 操作系统返回的退出码（被强制终止或无退出码时为 `None`）。
    pub exit_code: Option<i32>,
    /// 是否由宿主主动强杀回收（超时或协议故障）。
    pub terminated_by_host: bool,
    /// 因环形缓冲区满而丢弃的 `stderr` 行数。
    pub stderr_lines_dropped: u64,
    /// 脱敏且限长后的最后若干行 `stderr` 摘要。
    pub stderr_tail: Vec<String>,
}

/// 运行时向宿主上报的异步会话事件。
#[derive(Clone, Debug, PartialEq)]
pub enum RuntimeEvent {
    /// 从协议通道解码出的一帧分类结果。
    Frame(IncomingFrameClass),
    /// 检测到不可恢复的协议故障（如 stdout 混入日志、超长帧、截断帧）。
    ProtocolFault {
        /// 脱敏原因说明。
        reason: String,
    },
    /// 来自 `stderr` 的单行脱敏诊断（仅供观测，不参与协议）。
    StderrLine(String),
    /// 子进程已退出并完成回收。
    Exited(ProcessExitInfo),
}

/// 运行时启动、通信与回收阶段的错误类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    /// 启动参数非法或路径校验未通过。
    InvalidLaunchSpec(String),
    /// 启动子进程失败。
    SpawnFailed(String),
    /// 写入协议通道失败（队列满、已关闭或超出帧上限）。
    SendFailed(String),
    /// 对端违反协议约束（如 stdout 混入非 JSON 日志或超长帧）。
    ProtocolViolation(String),
    /// 握手返回的插件 ID 与启动描述不一致。
    IdentityMismatch {
        /// 宿主期望的插件 ID。
        expected: String,
        /// 插件自报的插件 ID。
        actual: String,
    },
    /// 协议或 UI Schema 版本不兼容。
    VersionIncompatible(String),
    /// 对端返回的 JSON-RPC 错误。
    Rpc(RpcError),
    /// 指定阶段超出期限预算。
    Timeout {
        /// 超时阶段标识。
        stage: &'static str,
    },
    /// 子进程在操作完成前意外退出。
    ProcessExited(ProcessExitInfo),
    /// 关闭或回收进程失败。
    ShutdownFailed(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLaunchSpec(reason) => write!(f, "启动配置无效：{reason}"),
            Self::SpawnFailed(reason) => write!(f, "启动插件进程失败：{reason}"),
            Self::SendFailed(reason) => write!(f, "发送协议消息失败：{reason}"),
            Self::ProtocolViolation(reason) => write!(f, "插件协议故障：{reason}"),
            Self::IdentityMismatch { expected, actual } => {
                write!(f, "插件身份不匹配：期望 {expected}，实际 {actual}")
            }
            Self::VersionIncompatible(reason) => write!(f, "协议版本不兼容：{reason}"),
            Self::Rpc(err) => write!(f, "插件返回错误：{err}"),
            Self::Timeout { stage } => write!(f, "等待插件响应超时（阶段：{stage}）"),
            Self::ProcessExited(info) => {
                write!(f, "插件进程已退出（退出码：{:?}）", info.exit_code)
            }
            Self::ShutdownFailed(reason) => write!(f, "回收插件进程失败：{reason}"),
        }
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rpc(err) => Some(err),
            _ => None,
        }
    }
}

impl From<RpcError> for RuntimeError {
    fn from(value: RpcError) -> Self {
        Self::Rpc(value)
    }
}

/// 单个正在运行或已退出的插件会话句柄。
///
/// 实现须确保 `send` 可在只读引用下串行投递消息，`terminate` 幂等且回收所有后台任务。
pub trait RuntimeSession: Send + Sync {
    /// 返回本次会话标识。
    fn session_id(&self) -> &str;
    /// 返回本会话期望的插件标识。
    fn plugin_id(&self) -> &str;
    /// 返回子进程 PID（非进程运行时或已回收时可为 `None`）。
    fn process_id(&self) -> Option<u32>;
    /// 将消息投递到协议写入通道。
    fn send(&self, message: Message) -> BoxFuture<'_, Result<(), RuntimeError>>;
    /// 异步接收下一条运行时事件；所有事件与退出事实均已排空后返回 `None`。
    fn recv(&mut self) -> BoxFuture<'_, Option<RuntimeEvent>>;
    /// 关闭写入端并在宽限期内等待退出，超时后强制终止并回收全部子任务。
    fn terminate(
        &mut self,
        grace: Duration,
    ) -> BoxFuture<'_, Result<ProcessExitInfo, RuntimeError>>;
}

/// 插件运行时工厂契约。
pub trait PluginRuntime: Send + Sync {
    /// 按 [`LaunchSpec`] 启动一个全新的独立会话。
    fn spawn(
        &self,
        spec: LaunchSpec,
    ) -> BoxFuture<'_, Result<Box<dyn RuntimeSession>, RuntimeError>>;
}

/// 清洗并按 UTF-8 字符边界截断单行 `stderr` 诊断文本。
///
/// 剥离 `\r`、`\n` 及除制表符外的 ASCII 控制字符，防止终端转义注入或破坏诊断行格式。
pub fn sanitize_stderr_line(raw: &[u8], max_bytes: usize) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::new();
    for ch in text.chars() {
        if ch == '\r' || ch == '\n' {
            continue;
        }
        if ch.is_ascii_control() && ch != '\t' {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_spec_rejects_empty_and_missing_paths() {
        let missing = LaunchSpec::new("nexora.sample", "s1", "nonexistent-plugin-bin.exe");
        assert!(matches!(
            missing.validate(),
            Err(RuntimeError::InvalidLaunchSpec(_))
        ));

        let empty_id = LaunchSpec::new("", "s1", std::env::current_exe().unwrap());
        assert!(matches!(
            empty_id.validate(),
            Err(RuntimeError::InvalidLaunchSpec(_))
        ));

        let empty_session =
            LaunchSpec::new("nexora.sample", "  ", std::env::current_exe().unwrap());
        assert!(matches!(
            empty_session.validate(),
            Err(RuntimeError::InvalidLaunchSpec(_))
        ));

        let mut bad_dir = LaunchSpec::new("nexora.sample", "s1", std::env::current_exe().unwrap());
        bad_dir.working_dir = Some(PathBuf::from("nonexistent-working-dir-12345"));
        assert!(matches!(
            bad_dir.validate(),
            Err(RuntimeError::InvalidLaunchSpec(_))
        ));

        let valid = LaunchSpec::new("nexora.sample", "s1", std::env::current_exe().unwrap());
        assert!(valid.validate().is_ok());
    }

    #[test]
    fn sanitize_stderr_strips_control_chars_and_preserves_utf8_boundary() {
        let dirty = b"\x1b[31m\x00hello\tworld\r\n";
        assert_eq!(sanitize_stderr_line(dirty, 64), "[31mhello\tworld");

        // 每个中文字符 3 字节；上限 5 字节时只能安全保留前 1 个汉字。
        let utf8 = "你好世界".as_bytes();
        assert_eq!(sanitize_stderr_line(utf8, 5), "你");
        assert_eq!(sanitize_stderr_line(utf8, 6), "你好");
    }
}
