//! 软件包快照数据契约、持久化错误分类及后台插件宿主桥接。
//!
//! UI 仅持有 [`PackagesHost`] 命令句柄与事件接收端，
//! 实际查询与关停运行在独立的 `nexora-host` 后台线程中，避免阻塞界面线程。

use async_channel::{Receiver, Sender, TrySendError};
use serde_json::{Value, json};
use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 默认软件包来源标识。
pub const DEFAULT_PACKAGES_SOURCE: &str = "npm";
/// 默认软件包作用域标识。
pub const DEFAULT_PACKAGES_SCOPE: &str = "global";

const HOST_QUEUE_CAPACITY: usize = 8;
const HOST_EVENTS_CAPACITY: usize = 32;
const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// 单个可持久化的软件包查询快照。
#[derive(Clone, Debug, PartialEq)]
pub struct PackageSnapshot {
    /// 来源标识（如 `"npm"`）。
    pub source: String,
    /// 作用域标识（如 `"global"`）。
    pub scope: String,
    /// 采集代次号（单调递增；落盘成功后以数据库确认代次为准）。
    pub generation: u64,
    /// 采集时刻（UTC 毫秒时间戳）。
    pub collected_at_ms: u64,
    /// 规范化表格行数据（每行必须含页内唯一非空字符串 `id`）。
    pub rows: Vec<Value>,
    /// 局部降级警告列表（如 `"runtime_unavailable"`）。
    pub warnings: Vec<String>,
}

impl PackageSnapshot {
    /// 转换为 `nexora-ui-schema` 所需的分页表格 JSON 结构。
    pub fn to_table_payload_json(&self) -> Value {
        json!({
            "rows": self.rows,
            "warnings": self.warnings,
            "next_cursor": null
        })
    }
}

/// 快照存储层错误分类（区分可重试、只读、损坏、未来版本与迁移失败）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotStorageError {
    /// 数据库 `user_version` 高于当前程序支持的版本；禁止写入与静默重建。
    FutureSchemaVersion { found: u32, supported: u32 },
    /// 数据库文件损坏或结构缺失；保留原文件等待人工恢复。
    Corrupted(String),
    /// 迁移失败并已回滚；若已生成升级前备份则附带备份位置。
    MigrationFailed {
        from: u32,
        to: u32,
        backup_path: Option<String>,
        detail: String,
    },
    /// 数据库忙或锁冲突（可重试）。
    RetryableBusy(String),
    /// 目录只读或空间不足导致无法持久化。
    ReadOnly(String),
    /// 待提交快照不满足约束（如缺少行 ID 或存在重复行 ID）。
    Validation(String),
    /// 其他底层 IO 错误。
    Io(String),
}

impl fmt::Display for SnapshotStorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FutureSchemaVersion { found, supported } => {
                write!(f, "数据库版本过新（v{found} > 支持的 v{supported}）")
            }
            Self::Corrupted(detail) => write!(f, "数据库已损坏或结构异常：{detail}"),
            Self::MigrationFailed {
                from,
                to,
                backup_path,
                detail,
            } => match backup_path {
                Some(path) => {
                    write!(
                        f,
                        "数据库迁移失败（v{from}→v{to}，已备份至 {path}）：{detail}"
                    )
                }
                None => write!(f, "数据库迁移失败（v{from}→v{to}）：{detail}"),
            },
            Self::RetryableBusy(detail) => write!(f, "数据库繁忙：{detail}"),
            Self::ReadOnly(detail) => write!(f, "数据库只读或不可写：{detail}"),
            Self::Validation(detail) => write!(f, "快照校验失败：{detail}"),
            Self::Io(detail) => write!(f, "数据库 IO 错误：{detail}"),
        }
    }
}

impl std::error::Error for SnapshotStorageError {}

/// 后台宿主执行软件包采集时的失败分类。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageQueryError {
    /// 上游服务不可用（如 `-32001`）。
    ServiceUnavailable,
    /// 插件宿主通道已断开。
    Disconnected,
    /// 查询超时。
    Timeout,
    /// 宿主正在关停，停止受理新请求。
    ShuttingDown,
    /// 请求队列已满。
    Busy,
    /// 其他错误说明。
    Failed(String),
}

impl fmt::Display for PackageQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ServiceUnavailable => f.write_str("采集服务不可用"),
            Self::Disconnected => f.write_str("插件宿主连接已断开"),
            Self::Timeout => f.write_str("采集请求超时"),
            Self::ShuttingDown => f.write_str("宿主正在关停"),
            Self::Busy => f.write_str("采集队列已满"),
            Self::Failed(detail) => write!(f, "采集失败：{detail}"),
        }
    }
}

impl std::error::Error for PackageQueryError {}

/// 单次软件包采集回执（携代次号供 UI 丢弃乱序过期结果）。
#[derive(Clone, Debug)]
pub struct PackageQueryResult {
    /// 对应的请求代次号。
    pub generation: u64,
    /// 完成时刻（UTC 毫秒时间戳）。
    pub collected_at_ms: u64,
    /// 查询结果或分类错误。
    pub payload: Result<PackageSnapshot, PackageQueryError>,
}

/// 注入给后台宿主线程的软件包采集执行器契约。
pub trait PackageQueryExecutor: Send + Sync + 'static {
    /// 执行一次只读软件包查询并返回快照。
    fn query_packages(
        &self,
        generation: u64,
        timeout: Duration,
    ) -> Result<PackageSnapshot, PackageQueryError>;

    /// 通知底层宿主停止受理并回收子进程（必须可在查询进行中并发调用）。
    fn shutdown(&self, grace: Duration);
}

/// 交给 UI 线程使用的可克隆宿主命令句柄。
#[derive(Clone)]
pub struct PackagesHost {
    queue: Sender<u64>,
    shutting_down: Arc<AtomicBool>,
}

impl PackagesHost {
    /// 非阻塞提交一次按代次标记的软件包刷新请求。
    pub fn request_refresh(&self, generation: u64) -> Result<(), PackageQueryError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(PackageQueryError::ShuttingDown);
        }
        self.queue.try_send(generation).map_err(|err| match err {
            TrySendError::Full(_) => PackageQueryError::Busy,
            TrySendError::Closed(_) => PackageQueryError::ShuttingDown,
        })
    }
}

/// 由应用入口持有的宿主后台线程所有权句柄。
pub struct PackagesHostWorker {
    queue: Sender<u64>,
    events: Sender<PackageQueryResult>,
    shutting_down: Arc<AtomicBool>,
    executor: Arc<dyn PackageQueryExecutor>,
    handle: thread::JoinHandle<()>,
}

impl PackagesHostWorker {
    /// 停止受理新查询，触发底层宿主有界关停并等待工作线程退出。
    pub fn shutdown(self, grace: Duration) -> thread::Result<()> {
        self.shutting_down.store(true, Ordering::Release);
        self.queue.close();
        // 主动关停底层宿主以立即解除可能正在等待子进程响应的查询调用。
        self.executor.shutdown(grace);
        self.events.close();
        self.handle.join()
    }
}

/// 启动独立 `nexora-host` 后台线程，返回命令句柄、事件接收端及关停句柄。
pub fn start_packages_host(
    executor: impl PackageQueryExecutor,
) -> io::Result<(
    PackagesHost,
    Receiver<PackageQueryResult>,
    PackagesHostWorker,
)> {
    let (queue, requests) = async_channel::bounded::<u64>(HOST_QUEUE_CAPACITY);
    let (events, receiver) = async_channel::bounded::<PackageQueryResult>(HOST_EVENTS_CAPACITY);
    let shutting_down = Arc::new(AtomicBool::new(false));
    let executor: Arc<dyn PackageQueryExecutor> = Arc::new(executor);

    let worker_exec = Arc::clone(&executor);
    let worker_events = events.clone();
    let worker_stopping = Arc::clone(&shutting_down);
    let handle = thread::Builder::new()
        .name("nexora-host".into())
        .spawn(move || {
            while let Ok(generation) = requests.recv_blocking() {
                if worker_stopping.load(Ordering::Acquire) {
                    break;
                }
                let payload = worker_exec.query_packages(generation, DEFAULT_QUERY_TIMEOUT);
                let collected_at_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                let event = PackageQueryResult {
                    generation,
                    collected_at_ms,
                    payload,
                };
                if worker_events.send_blocking(event).is_err() {
                    break;
                }
            }
        })?;

    Ok((
        PackagesHost {
            queue: queue.clone(),
            shutting_down: Arc::clone(&shutting_down),
        },
        receiver,
        PackagesHostWorker {
            queue,
            events,
            shutting_down,
            executor,
            handle,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    struct BlockingExecutor {
        entered_tx: mpsc::Sender<()>,
        release_rx: std::sync::Mutex<Option<mpsc::Receiver<()>>>,
        release_tx: std::sync::Mutex<Option<mpsc::Sender<()>>>,
        shutdown_called: AtomicBool,
        fail_next: AtomicBool,
    }

    impl PackageQueryExecutor for BlockingExecutor {
        fn query_packages(
            &self,
            generation: u64,
            _timeout: Duration,
        ) -> Result<PackageSnapshot, PackageQueryError> {
            if self.fail_next.load(Ordering::Acquire) {
                return Err(PackageQueryError::Disconnected);
            }
            let _ = self.entered_tx.send(());
            if let Ok(mut guard) = self.release_rx.lock()
                && let Some(rx) = guard.take()
            {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            if self.shutdown_called.load(Ordering::Acquire) {
                return Err(PackageQueryError::ShuttingDown);
            }
            Ok(PackageSnapshot {
                source: DEFAULT_PACKAGES_SOURCE.to_owned(),
                scope: DEFAULT_PACKAGES_SCOPE.to_owned(),
                generation,
                collected_at_ms: 42,
                rows: Vec::new(),
                warnings: Vec::new(),
            })
        }

        fn shutdown(&self, _grace: Duration) {
            self.shutdown_called.store(true, Ordering::Release);
            if let Ok(mut guard) = self.release_tx.lock() {
                let _ = guard.take();
            }
        }
    }

    #[test]
    fn host_bridge_reports_busy_and_disconnect_errors_without_blocking() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (host, events, worker) = start_packages_host(BlockingExecutor {
            entered_tx,
            release_rx: std::sync::Mutex::new(Some(release_rx)),
            release_tx: std::sync::Mutex::new(Some(release_tx)),
            shutdown_called: AtomicBool::new(false),
            fail_next: AtomicBool::new(true),
        })
        .unwrap();

        host.request_refresh(1).unwrap();
        let result = events.recv_blocking().unwrap();
        assert_eq!(result.generation, 1);
        assert_eq!(result.payload, Err(PackageQueryError::Disconnected));
        assert!(entered_rx.try_recv().is_err());
        worker.shutdown(Duration::from_millis(200)).unwrap();
        assert_eq!(
            host.request_refresh(2),
            Err(PackageQueryError::ShuttingDown)
        );
    }

    #[test]
    fn host_bridge_rejects_full_queue_and_shuts_down_while_query_in_flight() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (host, _events, worker) = start_packages_host(BlockingExecutor {
            entered_tx,
            release_rx: std::sync::Mutex::new(Some(release_rx)),
            release_tx: std::sync::Mutex::new(Some(release_tx)),
            shutdown_called: AtomicBool::new(false),
            fail_next: AtomicBool::new(false),
        })
        .unwrap();

        host.request_refresh(1).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        for generation in 2..=HOST_QUEUE_CAPACITY as u64 + 1 {
            host.request_refresh(generation).unwrap();
        }
        assert_eq!(host.request_refresh(99), Err(PackageQueryError::Busy));

        let start = Instant::now();
        worker.shutdown(Duration::from_millis(300)).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "关停应在有界时间内结束，实际 {:?}",
            start.elapsed()
        );
    }
}
