//! SQLite storage engine: single writer thread + read-only pool + background `WalCheckpointer`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Transaction, params};
use thiserror::Error;

use crate::atomic_fs::{create_private_file_if_missing, ensure_private_file};
use crate::schema::{SchemaModule, daemon_schema_modules};

/// Busy timeout in milliseconds applied to writer, reader, and checkpointer connections.
pub const BUSY_TIMEOUT_MS: i64 = 5_000;

/// WAL file size ceiling in bytes (`64 MiB`).
pub const JOURNAL_SIZE_LIMIT_BYTES: i64 = 64 * 1024 * 1024;

/// SQLite default auto-checkpoint threshold restored if the off-thread checkpointer exits.
pub const SQLITE_DEFAULT_AUTOCHECKPOINT_PAGES: i64 = 1_000;

/// High auto-checkpoint backstop active while the off-thread `WalCheckpointer` runs.
pub const OFF_THREAD_AUTOCHECKPOINT_BACKSTOP_PAGES: i64 = 10_000;

const CHECKPOINT_INTERVAL_MS: u64 = 1_000;
const CHECKPOINT_MAX_BACKOFF_MS: u64 = 30_000;
const DEFAULT_READ_POOL_SIZE: usize = 4;

/// Snapshot of runtime PRAGMA values on the dedicated writer connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PragmaSnapshot {
    /// `PRAGMA busy_timeout` (ms).
    pub busy_timeout: i64,
    /// `PRAGMA auto_vacuum` (`2` = `INCREMENTAL`).
    pub auto_vacuum: i64,
    /// `PRAGMA journal_mode` (expected `"wal"`).
    pub journal_mode: String,
    /// `PRAGMA synchronous` (`1` = `NORMAL`).
    pub synchronous: i64,
    /// `PRAGMA checkpoint_fullfsync` (`1` = `ON`).
    pub checkpoint_fullfsync: i64,
    /// `PRAGMA foreign_keys` (`1` = `ON`).
    pub foreign_keys: i64,
    /// `PRAGMA temp_store` (`2` = `MEMORY`).
    pub temp_store: i64,
    /// `PRAGMA journal_size_limit` (bytes).
    pub journal_size_limit: i64,
    /// `PRAGMA wal_autocheckpoint` (pages).
    pub wal_autocheckpoint: i64,
}

/// Errors produced by [`DaemonDatabase`].
#[derive(Debug, Error)]
pub enum DatabaseError {
    /// A newer daemon upgraded a module beyond what this binary can safely read.
    #[error(
        "DatabaseSchemaTooNewError: database at {path} requires store '{module}' schema version {min_reader_version}, but this daemon knows version {known_version}"
    )]
    SchemaTooNew {
        /// Path to the database file.
        path: String,
        /// Module name whose `min_reader_version` exceeds `known_version`.
        module: String,
        /// Minimum reader version recorded in `schema_versions`.
        min_reader_version: i64,
        /// Highest migration version compiled into this binary.
        known_version: i64,
    },
    /// Database handle has already been closed.
    #[error("The daemon database is closed")]
    Closed,
    /// Database could not be opened, migrated, or rolled back.
    #[error("Cannot open or run daemon database: {0}")]
    Open(String),
    /// Underlying `rusqlite` error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Filesystem error while securing database or sidecar permissions.
    #[error("Filesystem error securing database: {0}")]
    Io(#[from] std::io::Error),
}

type WriteTask = Box<dyn FnOnce(&Transaction<'_>) -> Result<bool, DatabaseError> + Send>;

enum WriterCommand {
    Write {
        task: WriteTask,
        done: mpsc::Sender<Result<(), DatabaseError>>,
    },
    PragmaSnapshot(mpsc::Sender<Result<PragmaSnapshot, DatabaseError>>),
    CheckpointerExited,
    Close(mpsc::Sender<Result<(), DatabaseError>>),
}

struct ReadPool {
    idle: Mutex<Vec<Connection>>,
    available: Condvar,
    closed: AtomicBool,
}

impl ReadPool {
    fn open(path: &Path, size: usize) -> Result<Self, DatabaseError> {
        let mut conns = Vec::with_capacity(size);
        for _ in 0..size {
            let conn = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.execute_batch(&format!(
                "PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};
                 PRAGMA query_only = ON;
                 PRAGMA foreign_keys = ON;
                 PRAGMA temp_store = MEMORY;"
            ))?;
            conns.push(conn);
        }
        Ok(Self {
            idle: Mutex::new(conns),
            available: Condvar::new(),
            closed: AtomicBool::new(false),
        })
    }

    fn acquire(&self) -> Result<Connection, DatabaseError> {
        let mut guard = self
            .idle
            .lock()
            .map_err(|_| DatabaseError::Open("read pool mutex poisoned".to_owned()))?;
        loop {
            if self.closed.load(Ordering::Acquire) {
                return Err(DatabaseError::Closed);
            }
            if let Some(conn) = guard.pop() {
                return Ok(conn);
            }
            guard = self
                .available
                .wait(guard)
                .map_err(|_| DatabaseError::Open("read pool mutex poisoned".to_owned()))?;
        }
    }

    fn release(&self, conn: Connection) {
        if let Ok(mut guard) = self.idle.lock()
            && !self.closed.load(Ordering::Acquire)
        {
            guard.push(conn);
            self.available.notify_one();
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut guard) = self.idle.lock() {
            guard.clear();
            self.available.notify_all();
        }
    }
}

struct CheckpointerControl {
    stopping: AtomicBool,
    unexpected_exit: AtomicBool,
    cv: Condvar,
    lock: Mutex<()>,
}

struct WalCheckpointer {
    control: Arc<CheckpointerControl>,
    running: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl WalCheckpointer {
    fn start(path: PathBuf, writer_tx: mpsc::Sender<WriterCommand>) -> Self {
        let control = Arc::new(CheckpointerControl {
            stopping: AtomicBool::new(false),
            unexpected_exit: AtomicBool::new(false),
            cv: Condvar::new(),
            lock: Mutex::new(()),
        });
        let running = Arc::new(AtomicBool::new(true));
        let ctrl_clone = Arc::clone(&control);
        let running_clone = Arc::clone(&running);

        let join = thread::Builder::new()
            .name("lyrel-wal-checkpointer".to_owned())
            .spawn(move || {
                run_checkpointer_loop(&path, &ctrl_clone, &writer_tx);
                running_clone.store(false, Ordering::Release);
            })
            .expect("spawn lyrel-wal-checkpointer thread");

        Self {
            control,
            running,
            join: Some(join),
        }
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    /// Triggers the checkpointer thread to exit without marking the database as closing,
    /// causing the writer connection to restore `PRAGMA wal_autocheckpoint = 1000`.
    fn halt_unexpected(&self) {
        self.control.unexpected_exit.store(true, Ordering::Release);
        self.control.cv.notify_all();
    }

    fn stop(&mut self) {
        self.control.stopping.store(true, Ordering::Release);
        self.control.cv.notify_all();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn run_checkpointer_loop(
    path: &Path,
    control: &CheckpointerControl,
    writer_tx: &mpsc::Sender<WriterCommand>,
) {
    let conn = match Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(c) => c,
        Err(_) => {
            let _ = writer_tx.send(WriterCommand::CheckpointerExited);
            return;
        }
    };
    let _ = conn.execute_batch(&format!(
        "PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};
         PRAGMA synchronous = NORMAL;
         PRAGMA checkpoint_fullfsync = ON;"
    ));

    let mut consecutive_failures = 0u32;
    let mut wait = Duration::from_millis(CHECKPOINT_INTERVAL_MS);

    loop {
        {
            let guard = control.lock.lock().unwrap_or_else(|e| e.into_inner());
            if control.stopping.load(Ordering::Acquire) {
                return;
            }
            if control.unexpected_exit.load(Ordering::Acquire) {
                drop(conn);
                let _ = writer_tx.send(WriterCommand::CheckpointerExited);
                return;
            }
            let _ = control.cv.wait_timeout(guard, wait);
        }

        if control.stopping.load(Ordering::Acquire) {
            return;
        }
        if control.unexpected_exit.load(Ordering::Acquire) {
            drop(conn);
            let _ = writer_tx.send(WriterCommand::CheckpointerExited);
            return;
        }

        match conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_row| Ok(())) {
            Ok(()) => {
                consecutive_failures = 0;
                wait = Duration::from_millis(CHECKPOINT_INTERVAL_MS);
            }
            Err(_) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                let factor = 1u64
                    .checked_shl(consecutive_failures.min(10))
                    .unwrap_or(1024);
                let next_ms = CHECKPOINT_INTERVAL_MS
                    .saturating_mul(factor)
                    .min(CHECKPOINT_MAX_BACKOFF_MS);
                wait = Duration::from_millis(next_ms);
            }
        }
    }
}

/// Thread-safe daemon SQLite database handle.
pub struct DaemonDatabase {
    path: PathBuf,
    writer_tx: mpsc::Sender<WriterCommand>,
    writer_join: Mutex<Option<JoinHandle<()>>>,
    read_pool: Arc<ReadPool>,
    checkpointer: Mutex<Option<WalCheckpointer>>,
    closed: AtomicBool,
}

impl DaemonDatabase {
    /// Opens `path`, verifies schema compatibility read-only first, secures permissions,
    /// applies required PRAGMAs, migrates all 11 modules / 28 tables, and starts the
    /// reader pool and background `WalCheckpointer`.
    pub fn open(path: &Path) -> Result<Self, DatabaseError> {
        Self::open_with_modules(path, daemon_schema_modules(), DEFAULT_READ_POOL_SIZE)
    }

    /// Opens `path` with explicit schema modules and read-pool size.
    pub fn open_with_modules(
        path: &Path,
        modules: &'static [SchemaModule],
        read_pool_size: usize,
    ) -> Result<Self, DatabaseError> {
        // 1. Read-only pre-flight schema check BEFORE any mutating open or WAL sidecar creation.
        if path.exists() && std::fs::metadata(path)?.len() > 0 {
            assert_compatible_schema_readonly(path, modules)?;
        }

        // 2. Ensure file exists privately (O_CREAT | O_EXCL) and tighten before WAL sidecars inherit mode.
        create_private_file_if_missing(path)?;
        ensure_private_database_files(path)?;

        let (writer_tx, writer_rx) = mpsc::channel::<WriterCommand>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), DatabaseError>>();
        let writer_path = path.to_path_buf();

        let writer_join = thread::Builder::new()
            .name("lyrel-db-writer".to_owned())
            .spawn(move || {
                let conn = match open_and_migrate_writer(&writer_path, modules) {
                    Ok(c) => c,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                if let Err(err) = ensure_private_database_files(&writer_path) {
                    let _ = init_tx.send(Err(DatabaseError::Io(err)));
                    return;
                }
                if let Err(err) = conn.execute_batch(&format!(
                    "PRAGMA wal_autocheckpoint = {OFF_THREAD_AUTOCHECKPOINT_BACKSTOP_PAGES};"
                )) {
                    let _ = init_tx.send(Err(DatabaseError::Sqlite(err)));
                    return;
                }
                let _ = init_tx.send(Ok(()));

                run_writer_loop(conn, writer_rx);
            })
            .map_err(|err| DatabaseError::Open(err.to_string()))?;

        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = writer_join.join();
                return Err(err);
            }
            Err(_) => {
                let _ = writer_join.join();
                return Err(DatabaseError::Open(
                    "writer thread exited during initialization".to_owned(),
                ));
            }
        }

        let read_pool = Arc::new(ReadPool::open(path, read_pool_size.max(1))?);
        let checkpointer = WalCheckpointer::start(path.to_path_buf(), writer_tx.clone());

        Ok(Self {
            path: path.to_path_buf(),
            writer_tx,
            writer_join: Mutex::new(Some(writer_join)),
            read_pool,
            checkpointer: Mutex::new(Some(checkpointer)),
            closed: AtomicBool::new(false),
        })
    }

    /// Returns the database file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Executes a synchronous write transaction on the dedicated writer thread.
    /// Returns `Err` rolls back the transaction.
    pub fn write<T, F>(&self, f: F) -> Result<T, DatabaseError>
    where
        F: FnOnce(&Transaction<'_>) -> Result<T, DatabaseError> + Send + 'static,
        T: Send + 'static,
    {
        if self.closed.load(Ordering::Acquire) {
            return Err(DatabaseError::Closed);
        }
        let outcome = Arc::new(Mutex::new(None::<Result<T, DatabaseError>>));
        let outcome_clone = Arc::clone(&outcome);
        let (done_tx, done_rx) = mpsc::channel();
        let task: WriteTask = Box::new(move |sql_tx| {
            let res = f(sql_tx);
            let should_commit = res.is_ok();
            if let Ok(mut slot) = outcome_clone.lock() {
                *slot = Some(res);
            }
            Ok(should_commit)
        });
        self.writer_tx
            .send(WriterCommand::Write {
                task,
                done: done_tx,
            })
            .map_err(|_| DatabaseError::Closed)?;
        let commit_res = done_rx.recv().map_err(|_| DatabaseError::Closed)?;
        commit_res?;
        outcome
            .lock()
            .map_err(|_| DatabaseError::Open("write outcome mutex poisoned".to_owned()))?
            .take()
            .unwrap_or(Err(DatabaseError::Closed))
    }

    /// Executes a read query on a strictly read-only connection from the pool (`query_only = ON`).
    pub fn read<T, F>(&self, f: F) -> Result<T, DatabaseError>
    where
        F: FnOnce(&Connection) -> Result<T, DatabaseError>,
    {
        if self.closed.load(Ordering::Acquire) {
            return Err(DatabaseError::Closed);
        }
        let conn = self.read_pool.acquire()?;
        let res = f(&conn);
        self.read_pool.release(conn);
        res
    }

    /// Reads current runtime PRAGMA values from the dedicated writer connection.
    pub fn writer_pragma_snapshot(&self) -> Result<PragmaSnapshot, DatabaseError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(DatabaseError::Closed);
        }
        let (tx, rx) = mpsc::channel();
        self.writer_tx
            .send(WriterCommand::PragmaSnapshot(tx))
            .map_err(|_| DatabaseError::Closed)?;
        rx.recv().map_err(|_| DatabaseError::Closed)?
    }

    /// Returns whether the background `WalCheckpointer` thread is still running.
    pub fn is_checkpointer_running(&self) -> bool {
        self.checkpointer
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(WalCheckpointer::is_running))
            .unwrap_or(false)
    }

    /// Halts the off-thread checkpointer as an unexpected exit so the writer restores
    /// `PRAGMA wal_autocheckpoint = 1000`.
    pub fn halt_checkpointer(&self) {
        if let Ok(guard) = self.checkpointer.lock()
            && let Some(cp) = guard.as_ref()
        {
            cp.halt_unexpected();
        }
    }

    /// Stops the checkpointer, runs `PRAGMA wal_checkpoint(TRUNCATE)`, and closes all connections.
    pub fn close(&self) -> Result<(), DatabaseError> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.read_pool.close();
        if let Ok(mut guard) = self.checkpointer.lock()
            && let Some(mut cp) = guard.take()
        {
            cp.stop();
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.writer_tx.send(WriterCommand::Close(tx));
        let close_res = rx.recv().unwrap_or(Ok(()));
        if let Ok(mut join_guard) = self.writer_join.lock()
            && let Some(handle) = join_guard.take()
        {
            let _ = handle.join();
        }
        close_res
    }
}

impl Drop for DaemonDatabase {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl std::fmt::Debug for DaemonDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonDatabase")
            .field("path", &self.path)
            .field("closed", &self.closed.load(Ordering::Relaxed))
            .finish()
    }
}

fn assert_compatible_schema_readonly(
    path: &Path,
    modules: &[SchemaModule],
) -> Result<(), DatabaseError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch(&format!(
        "PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};
         PRAGMA query_only = ON;"
    ))?;

    let has_versions: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_versions'",
            [],
            |row| row.get(0),
        )
        .ok();
    if has_versions.is_none() {
        return Ok(());
    }

    let mut stmt =
        conn.prepare("SELECT min_reader_version FROM schema_versions WHERE module = ?1")?;
    for module in modules {
        let stored: Option<i64> = stmt.query_row([module.name], |row| row.get(0)).ok();
        let known = module.migrations.len() as i64;
        if let Some(min_reader_version) = stored
            && min_reader_version > known
        {
            return Err(DatabaseError::SchemaTooNew {
                path: path.display().to_string(),
                module: module.name.to_owned(),
                min_reader_version,
                known_version: known,
            });
        }
    }
    Ok(())
}

fn open_and_migrate_writer(
    path: &Path,
    modules: &[SchemaModule],
) -> Result<Connection, DatabaseError> {
    let mut conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch(&format!("PRAGMA busy_timeout = {BUSY_TIMEOUT_MS};"))?;

    let page_count: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    if page_count == 0 {
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")?;
    }

    let _journal_mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    conn.execute_batch(&format!(
        "PRAGMA synchronous = NORMAL;
         PRAGMA checkpoint_fullfsync = ON;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA journal_size_limit = {JOURNAL_SIZE_LIMIT_BYTES};"
    ))?;

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_versions (
           module TEXT PRIMARY KEY,
           version INTEGER NOT NULL,
           min_reader_version INTEGER NOT NULL
         );",
    )?;
    let mut seen = HashSet::new();
    for module in modules {
        if !seen.insert(module.name) {
            return Err(DatabaseError::Open(format!(
                "Schema module '{}' is listed twice",
                module.name
            )));
        }
        migrate_module(&tx, path, module)?;
    }
    tx.commit()?;
    Ok(conn)
}

fn migrate_module(
    tx: &Transaction<'_>,
    path: &Path,
    module: &SchemaModule,
) -> Result<(), DatabaseError> {
    let known = module.migrations.len() as i64;
    let stored: Option<(i64, i64)> = tx
        .query_row(
            "SELECT version, min_reader_version FROM schema_versions WHERE module = ?1",
            [module.name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();
    if let Some((_version, min_reader_version)) = stored
        && min_reader_version > known
    {
        return Err(DatabaseError::SchemaTooNew {
            path: path.display().to_string(),
            module: module.name.to_owned(),
            min_reader_version,
            known_version: known,
        });
    }
    let from = stored.map_or(0, |(v, _)| v);
    if from >= known {
        return Ok(());
    }
    let mut min_reader_version = stored.map_or(0, |(_, m)| m).max(1);
    for (idx, migration) in module.migrations.iter().enumerate().skip(from as usize) {
        (migration.up)(tx)?;
        if migration.breaking {
            min_reader_version = (idx as i64) + 1;
        }
    }
    tx.execute(
        "INSERT INTO schema_versions (module, version, min_reader_version) VALUES (?1, ?2, ?3)
         ON CONFLICT (module) DO UPDATE SET
           version = excluded.version,
           min_reader_version = excluded.min_reader_version",
        params![module.name, known, min_reader_version],
    )?;
    Ok(())
}

fn run_writer_loop(mut conn: Connection, rx: mpsc::Receiver<WriterCommand>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCommand::Write { task, done } => {
                let res = match conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                {
                    Ok(tx) => match task(&tx) {
                        Ok(true) => tx.commit().map_err(DatabaseError::Sqlite),
                        Ok(false) => {
                            let _ = tx.rollback();
                            Ok(())
                        }
                        Err(err) => {
                            let _ = tx.rollback();
                            Err(err)
                        }
                    },
                    Err(err) => Err(DatabaseError::Sqlite(err)),
                };
                let _ = done.send(res);
            }
            WriterCommand::PragmaSnapshot(reply) => {
                let _ = reply.send(read_pragma_snapshot(&conn));
            }
            WriterCommand::CheckpointerExited => {
                let _ = conn.execute_batch(&format!(
                    "PRAGMA wal_autocheckpoint = {SQLITE_DEFAULT_AUTOCHECKPOINT_PAGES};"
                ));
            }
            WriterCommand::Close(reply) => {
                let res = conn
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_row| Ok(()))
                    .map_err(DatabaseError::Sqlite);
                drop(conn);
                let _ = reply.send(res);
                return;
            }
        }
    }
}

fn read_pragma_snapshot(conn: &Connection) -> Result<PragmaSnapshot, DatabaseError> {
    Ok(PragmaSnapshot {
        busy_timeout: conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?,
        auto_vacuum: conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?,
        journal_mode: conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
        synchronous: conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?,
        checkpoint_fullfsync: conn.query_row("PRAGMA checkpoint_fullfsync", [], |r| r.get(0))?,
        foreign_keys: conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?,
        temp_store: conn.query_row("PRAGMA temp_store", [], |r| r.get(0))?,
        journal_size_limit: conn.query_row("PRAGMA journal_size_limit", [], |r| r.get(0))?,
        wal_autocheckpoint: conn.query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))?,
    })
}

fn ensure_private_database_files(db_path: &Path) -> std::io::Result<()> {
    let wal = PathBuf::from(format!("{}-wal", db_path.display()));
    let shm = PathBuf::from(format!("{}-shm", db_path.display()));
    for candidate in [db_path, wal.as_path(), shm.as_path()] {
        ensure_private_file(candidate)?;
    }
    Ok(())
}
