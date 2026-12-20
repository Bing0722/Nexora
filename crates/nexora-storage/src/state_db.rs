//! 基于 SQLite（`./state.db`）的便携版快照持久化、版本保护与迁移前一致性备份。
//!
//! 所有者约束：连接仅由 `nexora-io` 单写入者线程独占，不跨线程共享，
//! 事务内绝不等待网络、插件或界面输入。

use crate::local;
use nexora_core::{NpmInstallation, PackageSnapshot, SnapshotStorageError};
use rusqlite::{
    Connection, ErrorCode as SqliteErrorCode, OpenFlags, TransactionBehavior, backup::Backup,
    params,
};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// 当前程序支持的 `./state.db` 最高结构版本。
pub const STATE_DB_SCHEMA_VERSION: u32 = 2;

const MAX_RETAINED_GENERATIONS: i64 = 5;
const BUSY_TIMEOUT_MS: u32 = 3000;

/// 单次顺序迁移定义：`(起始版本, 目标版本, 迁移回调)`。
type MigrationFn = fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>;

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    scope TEXT NOT NULL,
    generation INTEGER NOT NULL,
    collected_at_ms INTEGER NOT NULL,
    warnings_json TEXT NOT NULL,
    UNIQUE(source, scope, generation)
);

CREATE TABLE active_snapshots (
    source TEXT NOT NULL,
    scope TEXT NOT NULL,
    snapshot_id INTEGER NOT NULL,
    PRIMARY KEY(source, scope),
    FOREIGN KEY(snapshot_id) REFERENCES snapshots(id) ON DELETE CASCADE
);

CREATE TABLE package_rows (
    snapshot_id INTEGER NOT NULL,
    row_id TEXT NOT NULL,
    row_order INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    PRIMARY KEY(snapshot_id, row_id),
    FOREIGN KEY(snapshot_id) REFERENCES snapshots(id) ON DELETE CASCADE
);
"#;

const BUILTIN_MIGRATIONS: &[(u32, MigrationFn)] = &[(1, migrate_to_v1), (2, migrate_to_v2)];

fn migrate_to_v1(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(MIGRATION_V1_SQL)
}

fn migrate_to_v2(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "ALTER TABLE snapshots ADD COLUMN installations_json TEXT NOT NULL DEFAULT '[]';",
    )
}

/// 持有便携目录 `./state.db` 连接的惰性 SQLite 存储状态。
pub(crate) struct StateDb {
    root: PathBuf,
    conn: Option<Connection>,
}

impl StateDb {
    /// 创建尚未触碰磁盘的惰性 [`StateDb`] 句柄。
    pub(crate) fn new(root: PathBuf) -> Self {
        Self { root, conn: None }
    }

    fn db_path(&self) -> PathBuf {
        self.root.join("state.db")
    }

    fn check_local_paths(&self) -> Result<(), SnapshotStorageError> {
        for name in ["state.db", "state.db-wal", "state.db-shm", "backups"] {
            let path = self.root.join(name);
            local(&path).map_err(|err| SnapshotStorageError::Io(err.to_string()))?;
        }
        Ok(())
    }

    /// 打开并校验 `./state.db`；若 `create_if_missing` 为 `false` 且库文件不存在则返回 `Ok(false)`。
    fn ensure_open(&mut self, create_if_missing: bool) -> Result<bool, SnapshotStorageError> {
        if self.conn.is_some() {
            return Ok(true);
        }
        self.check_local_paths()?;
        let path = self.db_path();
        let exists = path
            .try_exists()
            .map_err(|err| SnapshotStorageError::Io(err.to_string()))?;
        if !exists && !create_if_missing {
            return Ok(false);
        }
        let conn = open_and_migrate_to(
            &self.root,
            exists,
            STATE_DB_SCHEMA_VERSION,
            BUILTIN_MIGRATIONS,
        )?;
        self.conn = Some(conn);
        Ok(true)
    }

    /// 读取指定 `(source, scope)` 的当前可见已提交快照；无库或无记录时返回 `Ok(None)`。
    pub(crate) fn load_active_snapshot(
        &mut self,
        source: &str,
        scope: &str,
    ) -> Result<Option<PackageSnapshot>, SnapshotStorageError> {
        if source.trim().is_empty() || scope.trim().is_empty() {
            return Err(SnapshotStorageError::Validation(
                "来源与作用域不能为空".to_owned(),
            ));
        }
        if !self.ensure_open(false)? {
            return Ok(None);
        }
        let conn = self
            .conn
            .as_ref()
            .ok_or_else(|| SnapshotStorageError::Io("数据库连接未初始化".to_owned()))?;

        let header: Option<(i64, i64, i64, String, String)> = conn
            .query_row(
                "SELECT s.id, s.generation, s.collected_at_ms, s.warnings_json, s.installations_json
                 FROM active_snapshots a
                 JOIN snapshots s ON s.id = a.snapshot_id
                 WHERE a.source = ?1 AND a.scope = ?2",
                params![source, scope],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(map_sqlite_err)?;

        let Some((snapshot_id, generation, collected_at_ms, warnings_json, installations_json)) =
            header
        else {
            return Ok(None);
        };

        let warnings: Vec<String> = serde_json::from_str(&warnings_json).map_err(|err| {
            SnapshotStorageError::Corrupted(format!("warnings_json 解析失败：{err}"))
        })?;
        let installations: Vec<NpmInstallation> = serde_json::from_str(&installations_json)
            .map_err(|err| {
                SnapshotStorageError::Corrupted(format!("installations_json 解析失败：{err}"))
            })?;

        let mut stmt = conn
            .prepare(
                "SELECT payload_json
                 FROM package_rows
                 WHERE snapshot_id = ?1
                 ORDER BY row_order ASC",
            )
            .map_err(map_sqlite_err)?;
        let rows_iter = stmt
            .query_map(params![snapshot_id], |row| row.get::<_, String>(0))
            .map_err(map_sqlite_err)?;

        let mut rows = Vec::new();
        for item in rows_iter {
            let raw = item.map_err(map_sqlite_err)?;
            let value: Value = serde_json::from_str(&raw).map_err(|err| {
                SnapshotStorageError::Corrupted(format!("package_rows JSON 解析失败：{err}"))
            })?;
            rows.push(value);
        }

        Ok(Some(PackageSnapshot {
            source: source.to_owned(),
            scope: scope.to_owned(),
            generation: generation.max(0) as u64,
            collected_at_ms: collected_at_ms.max(0) as u64,
            rows,
            installations,
            warnings,
        }))
    }

    /// 事务性写入新快照代次并切换可见指针；仅在提交成功后返回确认代次号。
    pub(crate) fn save_snapshot(
        &mut self,
        snapshot: &PackageSnapshot,
    ) -> Result<u64, SnapshotStorageError> {
        validate_snapshot(snapshot)?;
        let _ = self.ensure_open(true)?;
        let conn = self
            .conn
            .as_mut()
            .ok_or_else(|| SnapshotStorageError::Io("数据库连接未初始化".to_owned()))?;

        let warnings_json = serde_json::to_string(&snapshot.warnings)
            .map_err(|err| SnapshotStorageError::Validation(err.to_string()))?;
        let installations_json = serde_json::to_string(&snapshot.installations)
            .map_err(|err| SnapshotStorageError::Validation(err.to_string()))?;

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        let max_gen: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(generation), 0)
                 FROM snapshots
                 WHERE source = ?1 AND scope = ?2",
                params![snapshot.source, snapshot.scope],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;

        let next_gen = (max_gen.max(0) as u64)
            .saturating_add(1)
            .max(snapshot.generation.max(1));

        tx.execute(
            "INSERT INTO snapshots (source, scope, generation, collected_at_ms, warnings_json, installations_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                snapshot.source,
                snapshot.scope,
                next_gen as i64,
                snapshot.collected_at_ms as i64,
                warnings_json,
                installations_json
            ],
        )
        .map_err(map_sqlite_err)?;
        let snapshot_id = tx.last_insert_rowid();

        {
            let mut insert_row = tx
                .prepare(
                    "INSERT INTO package_rows (snapshot_id, row_id, row_order, payload_json)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(map_sqlite_err)?;
            for (idx, row) in snapshot.rows.iter().enumerate() {
                let row_id = row
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| SnapshotStorageError::Validation("数据行缺少 id".to_owned()))?;
                let payload_json = serde_json::to_string(row)
                    .map_err(|err| SnapshotStorageError::Validation(err.to_string()))?;
                insert_row
                    .execute(params![snapshot_id, row_id, idx as i64, payload_json])
                    .map_err(map_sqlite_err)?;
            }
        }

        tx.execute(
            "INSERT INTO active_snapshots (source, scope, snapshot_id)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(source, scope) DO UPDATE SET snapshot_id = excluded.snapshot_id",
            params![snapshot.source, snapshot.scope, snapshot_id],
        )
        .map_err(map_sqlite_err)?;

        // 仅清理超过保留数量的历史非活动代次，当前可见指针指向的代次永远不会被删除。
        tx.execute(
            "DELETE FROM snapshots
             WHERE source = ?1 AND scope = ?2
               AND id NOT IN (SELECT snapshot_id FROM active_snapshots WHERE source = ?1 AND scope = ?2)
               AND id NOT IN (
                   SELECT id FROM snapshots
                   WHERE source = ?1 AND scope = ?2
                   ORDER BY generation DESC
                   LIMIT ?3
               )",
            params![snapshot.source, snapshot.scope, MAX_RETAINED_GENERATIONS],
        )
        .map_err(map_sqlite_err)?;

        tx.commit().map_err(map_sqlite_err)?;
        Ok(next_gen)
    }

    /// 正常退出前尝试回收 WAL 并关闭 SQLite 连接。
    pub(crate) fn close(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            drop(conn);
        }
    }
}

trait OptionalRow<T> {
    fn optional(self) -> rusqlite::Result<Option<T>>;
}

impl<T> OptionalRow<T> for rusqlite::Result<T> {
    fn optional(self) -> rusqlite::Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

fn validate_snapshot(snapshot: &PackageSnapshot) -> Result<(), SnapshotStorageError> {
    if snapshot.source.trim().is_empty() || snapshot.scope.trim().is_empty() {
        return Err(SnapshotStorageError::Validation(
            "快照 source 与 scope 不能为空".to_owned(),
        ));
    }
    let mut seen_ids = HashSet::new();
    for (idx, row) in snapshot.rows.iter().enumerate() {
        let Some(obj) = row.as_object() else {
            return Err(SnapshotStorageError::Validation(format!(
                "rows[{idx}] 必须是 JSON 对象"
            )));
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            return Err(SnapshotStorageError::Validation(format!(
                "rows[{idx}] 缺少字符串 id"
            )));
        };
        if id.trim().is_empty() {
            return Err(SnapshotStorageError::Validation(format!(
                "rows[{idx}].id 不能为空"
            )));
        }
        if !seen_ids.insert(id) {
            return Err(SnapshotStorageError::Validation(format!(
                "rows[{idx}].id 存在重复值 \"{id}\""
            )));
        }
    }
    Ok(())
}

/// 打开数据库、检查 `user_version`、必要时先执行 WAL 一致性备份再顺序迁移。
///
/// 若检测到大版本号高于 `target_version`，立即返回 [`SnapshotStorageError::FutureSchemaVersion`]
/// 且不写入任何字节或变更 PRAGMA。
fn open_and_migrate_to(
    root: &Path,
    existed_before: bool,
    target_version: u32,
    migrations: &[(u32, MigrationFn)],
) -> Result<Connection, SnapshotStorageError> {
    let db_path = root.join("state.db");
    let flags = if existed_before {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    };
    let mut conn = Connection::open_with_flags(&db_path, flags).map_err(map_sqlite_err)?;

    // 先设置只读会话级保护与忙等待，避免在检测未来版本前误改数据库头。
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = ON; PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};"
    ))
    .map_err(map_sqlite_err)?;

    let found_version: u32 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(map_sqlite_err)?;

    if found_version > target_version {
        return Err(SnapshotStorageError::FutureSchemaVersion {
            found: found_version,
            supported: target_version,
        });
    }

    if found_version == 0 {
        let user_tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if user_tables > 0 {
            return Err(SnapshotStorageError::Corrupted(
                "发现未标记 user_version 的既有数据表".to_owned(),
            ));
        }
        enable_wal(&conn)?;
        run_sequential_migrations(&mut conn, 0, target_version, None, migrations)?;
        return Ok(conn);
    }

    if found_version == target_version {
        verify_core_tables(&conn)?;
        enable_wal(&conn)?;
        return Ok(conn);
    }

    // 0 < found_version < target_version：迁移前必须先做在线一致性备份（覆盖 WAL）。
    let backup_path = create_consistent_backup(root, &conn, found_version, target_version)?;
    enable_wal(&conn)?;
    run_sequential_migrations(
        &mut conn,
        found_version,
        target_version,
        Some(backup_path),
        migrations,
    )?;
    Ok(conn)
}

fn enable_wal(conn: &Connection) -> Result<(), SnapshotStorageError> {
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
        .map_err(map_sqlite_err)
}

fn verify_core_tables(conn: &Connection) -> Result<(), SnapshotStorageError> {
    for table in ["snapshots", "active_snapshots", "package_rows"] {
        let present: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if present == 0 {
            return Err(SnapshotStorageError::Corrupted(format!(
                "缺少必需数据表 {table}"
            )));
        }
    }
    Ok(())
}

fn create_consistent_backup(
    root: &Path,
    conn: &Connection,
    from: u32,
    to: u32,
) -> Result<String, SnapshotStorageError> {
    let backups_dir = root.join("backups");
    local(&backups_dir).map_err(|err| SnapshotStorageError::Io(err.to_string()))?;
    fs::create_dir_all(&backups_dir).map_err(|err| SnapshotStorageError::Io(err.to_string()))?;

    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let filename = format!("state-v{from}-to-v{to}-{ms}.db");
    let backup_path = backups_dir.join(&filename);
    local(&backup_path).map_err(|err| SnapshotStorageError::Io(err.to_string()))?;

    let mut dst = Connection::open_with_flags(
        &backup_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .map_err(map_sqlite_err)?;

    let backup = Backup::new(conn, &mut dst).map_err(map_sqlite_err)?;
    backup
        .run_to_completion(100, Duration::from_millis(10), None)
        .map_err(map_sqlite_err)?;

    Ok(format!("backups/{filename}"))
}

fn run_sequential_migrations(
    conn: &mut Connection,
    from: u32,
    to: u32,
    backup_path: Option<String>,
    migrations: &[(u32, MigrationFn)],
) -> Result<(), SnapshotStorageError> {
    for &(ver, step) in migrations {
        if ver <= from || ver > to {
            continue;
        }
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| SnapshotStorageError::MigrationFailed {
                from,
                to: ver,
                backup_path: backup_path.clone(),
                detail: err.to_string(),
            })?;
        if let Err(err) = step(&tx) {
            let _ = tx.rollback();
            return Err(SnapshotStorageError::MigrationFailed {
                from,
                to: ver,
                backup_path,
                detail: err.to_string(),
            });
        }
        if let Err(err) = tx.pragma_update(None, "user_version", ver) {
            let _ = tx.rollback();
            return Err(SnapshotStorageError::MigrationFailed {
                from,
                to: ver,
                backup_path,
                detail: err.to_string(),
            });
        }
        if let Err(err) = tx.commit() {
            return Err(SnapshotStorageError::MigrationFailed {
                from,
                to: ver,
                backup_path,
                detail: err.to_string(),
            });
        }
    }
    Ok(())
}

fn map_sqlite_err(err: rusqlite::Error) -> SnapshotStorageError {
    if let rusqlite::Error::SqliteFailure(ffi_err, msg) = &err {
        let detail = msg.clone().unwrap_or_else(|| format!("{:?}", ffi_err.code));
        return match ffi_err.code {
            SqliteErrorCode::DatabaseBusy | SqliteErrorCode::DatabaseLocked => {
                SnapshotStorageError::RetryableBusy(detail)
            }
            SqliteErrorCode::ReadOnly | SqliteErrorCode::DiskFull => {
                SnapshotStorageError::ReadOnly(detail)
            }
            SqliteErrorCode::DatabaseCorrupt | SqliteErrorCode::NotADatabase => {
                SnapshotStorageError::Corrupted(detail)
            }
            _ => SnapshotStorageError::Io(err.to_string()),
        };
    }
    SnapshotStorageError::Io(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    static DB_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(label: &str) -> Self {
            let seq = DB_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nexora-statedb-{label}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("创建临时目录失败");
            Self(path)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_snapshot(generation: u64, ver: &str) -> PackageSnapshot {
        PackageSnapshot {
            source: "npm".to_owned(),
            scope: "global".to_owned(),
            generation,
            collected_at_ms: 1_700_000_000_000 + generation,
            rows: vec![
                json!({
                    "id": "npm:global:node:20.19.0:node-v20:typescript",
                    "name": "typescript",
                    "version": ver,
                    "source": "npm",
                    "runtime": "node@20.19.0"
                }),
                json!({
                    "id": "npm:global:node:20.19.0:node-v20:pnpm",
                    "name": "pnpm",
                    "version": "10.6.0",
                    "source": "npm",
                    "runtime": "node@20.19.0"
                }),
            ],
            warnings: vec!["orphan_npm_prefix".to_owned()],
            installations: vec![NpmInstallation {
                id: "node:20.19.0:node-v20".to_owned(),
                provider: "npm".to_owned(),
                label: "Node 20.19.0".to_owned(),
                node_version: Some("20.19.0".to_owned()),
                node_bin: Some("C:/node-v20/node.exe".to_owned()),
                npm_bin: Some("C:/node-v20/npm.cmd".to_owned()),
                prefix: "C:/node-v20".to_owned(),
                global_node_modules: "C:/node-v20/node_modules".to_owned(),
                path_index: Some(0),
                active: true,
                source: "path".to_owned(),
                package_count: 2,
            }],
        }
    }

    #[test]
    fn absent_state_db_load_returns_none_without_creating_file() {
        let root = TempRoot::new("absent");
        let mut db = StateDb::new(root.0.clone());
        assert_eq!(db.load_active_snapshot("npm", "global").unwrap(), None);
        assert!(!root.0.join("state.db").exists());
    }

    #[test]
    fn empty_db_initializes_v1_and_persists_snapshot_across_reopen() {
        let root = TempRoot::new("roundtrip");
        let mut db = StateDb::new(root.0.clone());
        let saved_gen = db.save_snapshot(&sample_snapshot(1, "5.8.2")).unwrap();
        assert_eq!(saved_gen, 1);
        db.close();

        let mut reopened = StateDb::new(root.0.clone());
        let loaded = reopened
            .load_active_snapshot("npm", "global")
            .unwrap()
            .expect("重启后应恢复已提交快照");
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.rows.len(), 2);
        assert_eq!(loaded.rows[0]["version"], "5.8.2");
        assert_eq!(loaded.installations.len(), 1);
        assert_eq!(loaded.installations[0].id, "node:20.19.0:node-v20");
        assert_eq!(loaded.warnings, vec!["orphan_npm_prefix"]);
        reopened.close();
    }

    #[test]
    fn future_user_version_refuses_writes_and_preserves_file() {
        let root = TempRoot::new("future");
        let db_path = root.0.join("state.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "user_version", 99_u32).unwrap();
        }
        let before = fs::read(&db_path).unwrap();

        let mut db = StateDb::new(root.0.clone());
        let err = db
            .save_snapshot(&sample_snapshot(1, "5.8.2"))
            .expect_err("未来版本必须拒绝写入");
        assert_eq!(
            err,
            SnapshotStorageError::FutureSchemaVersion {
                found: 99,
                supported: STATE_DB_SCHEMA_VERSION
            }
        );
        let after = fs::read(&db_path).unwrap();
        assert_eq!(before, after, "未来版本数据库内容不得被修改");
    }

    #[test]
    fn corrupted_db_file_is_rejected_and_never_deleted() {
        let root = TempRoot::new("corrupt");
        let db_path = root.0.join("state.db");
        let junk = b"not-a-sqlite-database-file-bytes";
        fs::write(&db_path, junk).unwrap();

        let mut db = StateDb::new(root.0.clone());
        let err = db
            .save_snapshot(&sample_snapshot(1, "5.8.2"))
            .expect_err("损坏文件必须被拒绝");
        assert!(matches!(err, SnapshotStorageError::Corrupted(_)));
        assert_eq!(
            fs::read(&db_path).unwrap(),
            junk,
            "损坏原文件不得被删除或覆盖"
        );
    }

    #[test]
    fn migration_creates_wal_consistent_backup_and_rolls_back_on_failure() {
        let root = TempRoot::new("migrate");
        let mut db = StateDb::new(root.0.clone());
        db.save_snapshot(&sample_snapshot(1, "5.8.2")).unwrap();
        db.close();

        fn failing_v3(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
            tx.execute_batch("CREATE TABLE temp_v3(id INTEGER);")?;
            Err(rusqlite::Error::InvalidQuery)
        }

        let err = open_and_migrate_to(
            &root.0,
            true,
            3,
            &[(1, migrate_to_v1), (2, migrate_to_v2), (3, failing_v3)],
        )
        .expect_err("失败迁移必须回滚并返回错误");
        let SnapshotStorageError::MigrationFailed {
            from,
            to,
            backup_path,
            ..
        } = err
        else {
            panic!("预期 MigrationFailed，实际：{err:?}");
        };
        assert_eq!(from, 2);
        assert_eq!(to, 3);
        let backup_rel = backup_path.expect("迁移前必须生成备份文件");
        let backup_full = root.0.join(&backup_rel);
        assert!(backup_full.is_file(), "备份文件应存在");

        // 原库版本必须保持为 2 且 temp_v3 已回滚，备份库也应完整包含 v2 快照数据。
        let conn = Connection::open(root.0.join("state.db")).unwrap();
        let ver: u32 = conn
            .query_row("PRAGMA user_version;", [], |row| row.get(0))
            .unwrap();
        assert_eq!(ver, 2);
        let temp_count: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'temp_v3'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(temp_count, 0);

        let backup_conn = Connection::open(backup_full).unwrap();
        let row_count: i64 = backup_conn
            .query_row("SELECT count(*) FROM package_rows", [], |row| row.get(0))
            .unwrap();
        assert_eq!(row_count, 2);
    }

    #[test]
    fn v1_database_migrates_to_v2_with_backup_and_preserves_rows() {
        let root = TempRoot::new("v1-to-v2");
        {
            let conn = Connection::open(root.0.join("state.db")).unwrap();
            conn.execute_batch(MIGRATION_V1_SQL).unwrap();
            conn.execute(
                "INSERT INTO snapshots (source, scope, generation, collected_at_ms, warnings_json)
                 VALUES ('npm', 'global', 1, 1700000000000, '[]')",
                [],
            )
            .unwrap();
            let sid = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO package_rows (snapshot_id, row_id, row_order, payload_json)
                 VALUES (?1, 'npm:global:typescript', 0, '{\"id\":\"npm:global:typescript\",\"name\":\"typescript\",\"version\":\"5.8.2\"}')",
                params![sid],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO active_snapshots (source, scope, snapshot_id) VALUES ('npm', 'global', ?1)",
                params![sid],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 1_u32).unwrap();
        }

        let mut db = StateDb::new(root.0.clone());
        let loaded = db
            .load_active_snapshot("npm", "global")
            .unwrap()
            .expect("v1 数据迁移到 v2 后应完整保留");
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.rows.len(), 1);
        assert_eq!(loaded.rows[0]["name"], "typescript");
        assert!(loaded.installations.is_empty());
        db.close();

        assert!(
            root.0.join("backups").is_dir(),
            "v1->v2 迁移应生成 backups 目录"
        );
    }

    #[test]
    fn invalid_or_duplicate_rows_preserve_previous_active_snapshot() {
        let root = TempRoot::new("invalid-rows");
        let mut db = StateDb::new(root.0.clone());
        db.save_snapshot(&sample_snapshot(1, "5.8.2")).unwrap();

        let bad = PackageSnapshot {
            source: "npm".to_owned(),
            scope: "global".to_owned(),
            generation: 2,
            collected_at_ms: 1_700_000_000_999,
            rows: vec![
                json!({ "id": "dup", "name": "a" }),
                json!({ "id": "dup", "name": "b" }),
            ],
            installations: Vec::new(),
            warnings: Vec::new(),
        };
        let err = db.save_snapshot(&bad).expect_err("重复行 ID 必须拒绝");
        assert!(matches!(err, SnapshotStorageError::Validation(_)));

        let loaded = db
            .load_active_snapshot("npm", "global")
            .unwrap()
            .expect("旧可见快照必须完好保留");
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.rows[0]["version"], "5.8.2");
        db.close();
    }
}
