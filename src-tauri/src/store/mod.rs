//! The store: one SQLite database in the data directory (PRD 5, "Components").
//! `crate::data_dir` selects the directory.
//!
//! The database uses WAL mode, `synchronous = FULL` and foreign keys. This
//! module is the only module that holds SQL. `0002_m1_core.sql` creates the
//! M1 schema of PRD 10 (`docs/design.md`, section 3.1).
//!
//! # The store API
//!
//! `docs/design.md`, section 3.3. Each method is one transaction on the write
//! pool, or one read on the read pool.
//!
//! - `read.rs`: the reads of [`Store`]. Any task can call them.
//! - `hub.rs`: [`HubWriter`], each write to `rooms`, `members`, `messages`,
//!   `deliveries`, `routing_decisions` and `room_events`.
//!   [`Store::take_hub_writer`] gives it one time. Only the hub task holds
//!   it.
//! - `templates.rs`: the reads and writes of `templates`. It is not a hub
//!   table (`docs/design-m2.md`, section 10).
//! - `supervisor.rs`: [`SupervisorStore`], the writes to `sessions`, `turns`
//!   and `turn_events`.
//! - `process.rs`: [`ProcessLog`], the writes to `child_processes` and the
//!   heartbeat.
//! - `approvals.rs`: the reads and writes of `approvals`, a supervisor table
//!   (`docs/design-m3.md`, section 4.2).
//! - `settings.rs`: the defaults for new agents in `app_meta` (section 12),
//!   and the M4 keys of `docs/design-m4.md`, section 4.3.
//! - `trust.rs`: the trust records of the repositories, `trusted_repos`
//!   (issue #370, `docs/design-m4.md`, section 20).
//! - `copy.rs`: the database copy before an update, in `backups/` of the
//!   data directory (`docs/design-updater.md`, section 8). [`Store::open`]
//!   makes it before the migrator runs, and [`Store::complete_start`]
//!   removes the older copies after a complete start.
//!
//! No M1 method returns [`StoreError::NotImplemented`], and a test in
//! `read.rs` proves it. The M2 methods of wave 0 (#213) that are stubs return
//! it until issue #215 writes them. The M3 methods of wave 0 (#270) that are
//! stubs return it until issue #273 writes them. The M4 methods of wave 0
//! (#314, `docs/design-m4.md`, section 4.2) return it until the issue that
//! owns each one writes it: `claim_urgent_deliveries` and `delete_room`
//! (issue 2.1), `room_export` and `room_transcript_page` (issue 4.1),
//! `drop_handoff_note` (issue 1.3). The M5 methods of issue 0.1a
//! (`docs/design-m5.md`, section 8.2) return it until the M5 issue that owns
//! each one writes it: `Store::{waiting_of, undecided_of, refused_of}`
//! (issue 1.1), `HubWriter::{decide_gate, escalate}` (issue 2.1),
//! `HubWriter::set_moderator` (issue 3.1), and
//! `Store::{waiting_count, open_session_replace_count}` (issue 0.1b).
//!
//! M5 (`docs/design-m5.md`, section 8.2): the store rules of the gate have
//! no switch. Issue 4.1 removed the switch of the build time (section 9.5).
//!
//! # Writes and reads
//!
//! The store has two pools (docs/design.md, section 3.2). Both are private:
//! this module is the only module that holds SQL.
//!
//! - The write pool has one connection. All writes use it, so writes never run
//!   at the same time, and the hub task, the supervisor and the process
//!   manager wait for each other here and not on a lock of SQLite. A test
//!   checks the count. Each write transaction starts with `BEGIN IMMEDIATE`
//!   (`rows::begin_write`, `docs/design.md`, section 3.3). That, not the
//!   count of connections, is why a transaction that reads first cannot fail
//!   with `SQLITE_BUSY_SNAPSHOT`: it holds the write lock from its start, also
//!   when a second process opens the file. `busy_timeout` covers the wait for
//!   that lock. Only the hub task writes messages, deliveries and routing
//!   rows (PRD 5).
//! - The read pool has read-only connections. A write through it fails.
//!
//! # Migrations
//!
//! Every database change is a migration in `src-tauri/migrations/`. The rules:
//!
//! - Name a new file `<YYYYMMDDHHMMSS>_<name>.sql`, with the UTC time as the
//!   version. Run `pnpm migration:new <name>` to make one. Two branches thus
//!   cannot take the same version.
//! - Two short versions are reserved: `0001_app_meta.sql` (the scaffold) and
//!   `0002_m1_core.sql` (the M1 schema, docs/design.md, section 3.1). They sort
//!   before each timestamp, so each later migration can depend on them.
//! - Do not edit a migration after it is merged into `develop`. Add a new one.
//!   Before the merge, you can rename your own migration to a new timestamp.
//! - The migrator applies each missing migration, also one with a version lower
//!   than the last applied one. Thus branches can merge out of timestamp order.
//!   A new database applies the migrations in version order. If your migration
//!   needs a migration that is now on `develop` and has a later version, rename
//!   yours to a new timestamp before the merge.
//! - sqlx runs each migration in a transaction. `PRAGMA foreign_keys` has no
//!   effect in a transaction. A migration that rebuilds a table must start with
//!   the line `-- no-transaction` and manage its own transaction.
//! - Do not use the `sqlx::query!` macros. They need a live database or
//!   committed offline data at build time. Use `sqlx::query` and
//!   `sqlx::query_as`.
//!
//! The tests in this module check the names and versions of the migration files.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::clock::{SystemClock, WallClock};
use crate::error::Result;
use crate::model::UnixMillis;

mod approvals;
pub mod copy;
pub mod hub;
pub mod process;
mod read;
mod rows;
mod settings;
pub mod supervisor;
mod templates;
mod trust;

pub use hub::{
    Decided, DeletedRoom, HubWriter, InputOutcome, NewDelivery, NewMessage, RecoveryReport,
};
pub use process::{ChildRow, ProcessLog};
pub use read::{RoomExport, RoomRows, TurnCursor, TurnExport, TurnPage};
pub use settings::{NOTIFICATION_SETTINGS_KEY, PROVIDER_SETTINGS_KEY, ROOM_DEFAULTS_KEY};
pub use supervisor::{
    NewTurn, OpenSessionFacts, SessionRow, StartFacts, SupervisorStore, TurnEventRow, TurnRow,
    TurnUsage,
};

/// The result of a store method.
pub type StoreResult<T> = std::result::Result<T, StoreError>;

/// An error of the store (`docs/design.md`, section 7). The caller gets it. A
/// failed write changes nothing: each method is one transaction.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// A row that the call needs does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// A unique constraint failed, for example a second room with one name.
    /// Also a value of the call that does not agree with another value of the
    /// call, for example a member of `create_room` with another room ID.
    #[error("conflict: {0}")]
    Conflict(String),
    /// [`Store::take_hub_writer`] was already called on this store.
    #[error("the hub writer is already taken")]
    HubWriterTaken,
    /// A row holds a value that the code cannot read.
    #[error("the database holds a value that is not valid: {0}")]
    Corrupt(String),
    /// The body of the method is not written. The stubs of wave 0 return it:
    /// #56 in M1, #213 in M2. The variant is permanent, so that each later
    /// issue finishes in the files that it owns.
    #[error("the store method is not implemented")]
    NotImplemented,
}

/// The name of the database file in the data directory.
pub const DATABASE_FILE: &str = "ai-chatrooms.db";

/// The migrations in `src-tauri/migrations/`, embedded at compile time.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// The time that a connection waits for a lock that another connection holds.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The maximum number of read-only connections.
const MAX_READERS: u32 = 4;

/// The version of this binary: the target version of a database copy, and
/// the value of `app.lastStartedVersion` after a complete start
/// (`docs/design-updater.md`, section 8.1).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A handle to the database. Clones share the connection pools, the flag of
/// the hub writer and the clock.
#[derive(Debug, Clone)]
pub struct Store {
    writer: SqlitePool,
    reader: SqlitePool,
    hub_writer_taken: Arc<AtomicBool>,
    clock: StoreClock,
    place: Arc<Place>,
}

/// The data directory of the database and the version of the binary that
/// opened it (`docs/design-updater.md`, section 8).
#[derive(Debug)]
struct Place {
    data_dir: PathBuf,
    version: String,
}

/// What [`Store::open_with`] uses besides the path and the clock. The app
/// uses [`OpenPlan::app`]. Tests give another version, another migrator, or
/// a hook that fails a step of the copy.
pub(crate) struct OpenPlan<'a> {
    /// The version of the binary.
    pub version: &'a str,
    /// The migrations of the binary.
    pub migrator: &'a Migrator,
    /// Runs after each step of the database copy. `None` in the app.
    pub copy_hook: Option<&'a copy::CopyHook>,
}

impl OpenPlan<'static> {
    /// The plan of the app: [`APP_VERSION`] and [`MIGRATOR`].
    pub(crate) fn app() -> Self {
        Self {
            version: APP_VERSION,
            migrator: &MIGRATOR,
            copy_hook: None,
        }
    }
}

/// The wall clock that stamps the time columns of the hub writer and of the
/// supervisor store: `created_at` of a message and `started_at` of a turn,
/// among others. The hub compares these values with the time of its own
/// clock (the duplicate check, the turn rate, the routing timeout), so a test
/// gives both the same clock (`docs/design-m2.md`, section 5.2; issue #262).
#[derive(Clone)]
pub(crate) struct StoreClock(Arc<dyn WallClock>);

impl StoreClock {
    pub(crate) fn now(&self) -> UnixMillis {
        self.0.now()
    }
}

impl std::fmt::Debug for StoreClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreClock")
    }
}

impl Store {
    /// Opens the database at `path` and runs the migrations that are not applied.
    ///
    /// The function creates the file and its parent directories if they do not
    /// exist. Before the migrator runs, it makes the database copy of
    /// `docs/design-updater.md`, section 8.1, when the database needs one
    /// (`copy.rs`): in `backups/` next to the file.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory or the file cannot be created, when
    /// SQLite cannot open the file, or when a migration fails. A database with a
    /// migration that this binary does not have is an error. A failed copy is
    /// [`crate::error::Error::Startup`] with the text of [`copy::CopyError`]:
    /// then no migration ran, and the database did not change.
    pub async fn open(path: &Path) -> Result<Self> {
        Self::open_with_clock(path, Arc::new(SystemClock)).await
    }

    /// [`Self::open`] with the wall clock that stamps the rows. The app uses
    /// the system time ([`Self::open`]). A test gives the `ManualClock` of its
    /// hub, so that the hub and the store have one time source.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub async fn open_with_clock(path: &Path, clock: Arc<dyn WallClock>) -> Result<Self> {
        Self::open_with(path, clock, OpenPlan::app()).await
    }

    /// [`Self::open_with_clock`] with the version and the migrator of
    /// `plan`.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub(crate) async fn open_with(
        path: &Path,
        clock: Arc<dyn WallClock>,
        plan: OpenPlan<'_>,
    ) -> Result<Self> {
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        // Issue #361 (PRD 12): the transcripts must not depend only on the
        // mode of the folder. The database file gets mode 0600 before SQLite
        // opens it, and SQLite gives each `-wal` and `-shm` that it makes the
        // mode of the database file. An older wider mode is tightened.
        let owned = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            crate::process::platform::prepare_private_database(&owned).map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!(
                        "cannot give the database file {} mode 0600: {error}",
                        owned.display()
                    ),
                )
            })
        })
        .await
        .map_err(std::io::Error::other)??;

        // `synchronous = FULL` makes each commit durable before the call returns,
        // also after a power loss. A message must be committed before any delivery
        // for it starts (PRD 5, "Rules the implementation must keep").
        let options = SqliteConnectOptions::new()
            .filename(path)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);

        // `secure_delete` on the write connection: a delete overwrites the
        // deleted content with zeros, so that the text of a deleted room
        // does not stay in the file (`docs/design-m4.md`, section 8.3). Each
        // write goes through this one connection.
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                options
                    .clone()
                    .create_if_missing(true)
                    .pragma("secure_delete", "ON"),
            )
            .await?;

        // The updater (`docs/design-updater.md`, sections 8.1 and 8.2): the
        // copy before the migrator changes the database. The single-instance
        // lock of the data directory (`instance.rs`) is taken before this
        // open, so no second copy of the app reads or copies at the same
        // time.
        match copy::need(&writer, plan.version, plan.migrator).await {
            Ok(copy::Need::Copy(source)) => {
                let made = copy::make_copy(
                    &writer,
                    path,
                    plan.version,
                    &source,
                    clock.now(),
                    plan.copy_hook,
                )
                .await;
                if let Err(error) = made {
                    writer.close().await;
                    return Err(error.into());
                }
            }
            Ok(copy::Need::Refused) => {
                tracing::warn!(
                    "the database is from another version of the app; no database copy, and the migrator decides"
                );
            }
            Ok(copy::Need::New | copy::Need::Nothing) => {}
            Err(error) => {
                writer.close().await;
                return Err(error.into());
            }
        }

        // A failed migration closes the write connection before the error
        // returns: SQLite then merges the WAL file, and on Windows no handle
        // of the files stays open.
        if let Err(error) = plan.migrator.run(&writer).await {
            writer.close().await;
            return Err(error.into());
        }

        let reader = SqlitePoolOptions::new()
            .max_connections(MAX_READERS)
            .connect_with(options.read_only(true))
            .await?;

        Ok(Self {
            writer,
            reader,
            hub_writer_taken: Arc::new(AtomicBool::new(false)),
            clock: StoreClock(clock),
            place: Arc::new(Place {
                data_dir: copy::data_dir_of(path),
                version: plan.version.to_owned(),
            }),
        })
    }

    /// The updater (`docs/design-updater.md`, sections 8.1 and 8.3): the
    /// start of the core is complete (`core://ready`). Reads the version of
    /// the complete start before this one, writes `app.lastStartedVersion`
    /// with the version of this binary and a new random `app.completeStartId`, then removes the copies by the rules
    /// of [`copy::remove_after_start`]: each partial copy, each copy older
    /// than 30 days, and after a change of the version each copy but the way
    /// back. Returns what it removed.
    ///
    /// # Errors
    ///
    /// Returns an error when the key cannot be read or written, or when a
    /// file cannot be deleted. When the read fails, nothing is removed. The
    /// removal still tries each file after a failed write of the key: the
    /// start is complete in both cases.
    pub async fn complete_start(&self) -> Result<copy::Removed> {
        // The version of the complete start before this one: the way back
        // of section 8.3 holds its state.
        let last_started: Option<String> =
            sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
                .bind(copy::LAST_STARTED_KEY)
                .fetch_optional(&self.reader)
                .await?;
        // One statement: the version and the random value of this complete
        // start change together (section 8.1).
        let mut id = [0_u8; 16];
        getrandom::fill(&mut id).map_err(|error| std::io::Error::other(error.to_string()))?;
        let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let written = sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?, ?), (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(copy::LAST_STARTED_KEY)
        .bind(&self.place.version)
        .bind(copy::COMPLETE_START_KEY)
        .bind(id)
        .execute(&self.writer)
        .await;
        let removed = copy::remove_after_start(
            &self.place.data_dir,
            &self.place.version,
            last_started.as_deref(),
            self.clock.now(),
        )
        .await;
        written?;
        Ok(removed?)
    }

    /// Returns the one [`HubWriter`] of this store. Only the hub task holds it.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::HubWriterTaken`] on each call after the first.
    pub fn take_hub_writer(&self) -> StoreResult<HubWriter> {
        if self.hub_writer_taken.swap(true, Ordering::SeqCst) {
            return Err(StoreError::HubWriterTaken);
        }
        Ok(HubWriter::new(self.writer.clone(), self.clock.clone()))
    }

    /// Returns the writer of the supervisor tables.
    pub fn supervisor(&self) -> SupervisorStore {
        SupervisorStore::new(self.writer.clone(), self.reader.clone(), self.clock.clone())
    }

    /// Returns the writer of `child_processes` and of the heartbeat.
    pub fn process_log(&self) -> ProcessLog {
        ProcessLog::new(self.writer.clone(), self.reader.clone())
    }

    /// Returns the version of the last migration that is applied, or 0 when no
    /// migration is applied.
    ///
    /// # Errors
    ///
    /// Returns an error when the query fails.
    pub async fn schema_version(&self) -> Result<i64> {
        let version: Option<i64> =
            sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations WHERE success = 1")
                .fetch_one(&self.reader)
                .await?;
        Ok(version.unwrap_or(0))
    }

    /// Closes all connections. SQLite then merges the WAL file into the database.
    pub async fn close(&self) {
        self.reader.close().await;
        self.writer.close().await;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use sqlx::migrate::MigrationType;

    use super::*;

    /// The reserved short versions and the only name that each may have.
    const RESERVED: &[(&str, i64, &str)] = &[("0001", 1, "app_meta"), ("0002", 2, "m1_core")];

    async fn journal_mode(pool: &SqlitePool) -> String {
        sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn foreign_keys(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn table_exists(store: &Store, table: &str) -> bool {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = ?",
        )
        .bind(table)
        .fetch_one(&store.reader)
        .await
        .unwrap();
        count == 1
    }

    fn last_embedded_version() -> i64 {
        MIGRATOR.iter().map(|m| m.version).max().unwrap()
    }

    #[tokio::test]
    async fn open_creates_the_database_in_wal_mode_and_runs_the_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-data").join(DATABASE_FILE);

        let store = Store::open(&path).await.unwrap();

        assert!(path.is_file(), "the database file exists");
        for pool in [&store.writer, &store.reader] {
            assert_eq!(journal_mode(pool).await, "wal");
            assert_eq!(foreign_keys(pool).await, 1);
        }
        assert!(table_exists(&store, "app_meta").await);
        assert_eq!(
            store.schema_version().await.unwrap(),
            last_embedded_version()
        );
        store.close().await;
    }

    /// Issue #361 (PRD 12, F5 of the review): the database file, the WAL
    /// file and the shared memory file have mode 0600, in a folder with mode
    /// 0755, also after a checkpoint and after a close and an open. An older
    /// file with a wider mode gets mode 0600 at the open.
    #[tokio::test]
    async fn the_database_files_have_mode_0600_in_a_folder_that_others_can_read() {
        use crate::process::platform::{mode_of, set_mode};

        let dir = tempfile::tempdir().unwrap();
        set_mode(dir.path(), 0o755).unwrap();
        let path = dir.path().join(DATABASE_FILE);
        let side = |suffix: &str| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            std::path::PathBuf::from(name)
        };
        let (wal, shm) = (side("-wal"), side("-shm"));
        let write = |store: &Store, value: &'static str| {
            let pool = store.writer.clone();
            async move {
                sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES ('probe', ?)")
                    .bind(value)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        let assert_private = |when: &str| {
            for file in [&path, &wal, &shm] {
                assert_eq!(mode_of(file).unwrap(), 0o600, "{when}: {}", file.display());
            }
        };

        let store = Store::open(&path).await.unwrap();
        write(&store, "one").await;
        assert_private("a new database");

        // A checkpoint that empties the WAL file, then a new write.
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&store.writer)
            .await
            .unwrap();
        write(&store, "two").await;
        assert_private("after a checkpoint");
        store.close().await;

        // SQLite removes the WAL file at the last close and makes it again.
        let store = Store::open(&path).await.unwrap();
        write(&store, "three").await;
        assert_private("a WAL file that SQLite made again");

        // Review of PR #362, P2-1: the files of an older run with mode 0644
        // and a WAL file with content, as a crash leaves them. SQLite keeps
        // the mode of a file with content, so only the open tightens it.
        // The copy is taken while the store is open: its WAL holds the
        // writes that no checkpoint moved yet.
        let older = tempfile::tempdir().unwrap();
        set_mode(older.path(), 0o755).unwrap();
        let copy = older.path().join(DATABASE_FILE);
        for (from, suffix) in [(&path, ""), (&wal, "-wal"), (&shm, "-shm")] {
            let mut name = copy.as_os_str().to_owned();
            name.push(suffix);
            let to = std::path::PathBuf::from(name);
            std::fs::copy(from, &to).unwrap();
            set_mode(&to, 0o644).unwrap();
        }
        store.close().await;
        let copy_side = |suffix: &str| {
            let mut name = copy.as_os_str().to_owned();
            name.push(suffix);
            std::path::PathBuf::from(name)
        };
        assert!(std::fs::metadata(copy_side("-wal")).unwrap().len() > 0);
        let store = Store::open(&copy).await.unwrap();
        for file in [copy.clone(), copy_side("-wal"), copy_side("-shm")] {
            assert_eq!(mode_of(&file).unwrap(), 0o600, "{}", file.display());
        }
        let value: String = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'probe'")
            .fetch_one(&store.reader)
            .await
            .unwrap();
        assert_eq!(value, "three", "the WAL of the copy holds the last write");
        store.close().await;
    }

    /// Review of PR #362, P3-4: a data directory that is a symbolic link to
    /// a folder works as any folder, and a database file that is a link is
    /// followed, as SQLite follows it: the target and the `-wal` and `-shm`
    /// next to it get mode 0600.
    #[tokio::test]
    async fn a_linked_data_directory_and_a_linked_database_file_work() {
        use crate::process::platform::{mode_of, set_mode, symlink};

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        set_mode(&real, 0o755).unwrap();
        let linked = dir.path().join("linked");
        if let Err(error) = symlink(&real, &linked) {
            if crate::process::platform::UNIX_PATHS {
                panic!("{error}");
            }
            eprintln!("skipped: Windows cannot make a symbolic link here: {error}");
            return;
        }
        let store = Store::open(&linked.join(DATABASE_FILE)).await.unwrap();
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('probe', 'x')")
            .execute(&store.writer)
            .await
            .unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let file = real.join(format!("{DATABASE_FILE}{suffix}"));
            assert_eq!(mode_of(&file).unwrap(), 0o600, "{}", file.display());
        }
        store.close().await;

        // A database file that is a link to a file in another folder, with
        // mode 0644 from an older run.
        let other = dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let target = other.join("kept.db");
        std::fs::copy(real.join(DATABASE_FILE), &target).unwrap();
        set_mode(&target, 0o644).unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let link = data.join(DATABASE_FILE);
        symlink(&target, &link).unwrap();
        let store = Store::open(&link).await.unwrap();
        let value: String = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'probe'")
            .fetch_one(&store.reader)
            .await
            .unwrap();
        assert_eq!(value, "x");
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('probe-2', 'y')")
            .execute(&store.writer)
            .await
            .unwrap();
        for file in [target.clone(), other.join("kept.db-wal")] {
            assert_eq!(mode_of(&file).unwrap(), 0o600, "{}", file.display());
        }
        assert!(mode_of(&link).is_ok(), "the link stays a link");
        store.close().await;
    }

    #[tokio::test]
    async fn open_again_keeps_the_data_and_applies_no_migration_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);

        let store = Store::open(&path).await.unwrap();
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('probe', 'kept')")
            .execute(&store.writer)
            .await
            .unwrap();
        store.close().await;

        let store = Store::open(&path).await.unwrap();
        let value: String = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'probe'")
            .fetch_one(&store.reader)
            .await
            .unwrap();
        assert_eq!(value, "kept");
        assert_eq!(
            store.schema_version().await.unwrap(),
            last_embedded_version()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_reader_rejects_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();

        let result = sqlx::query("INSERT INTO app_meta (key, value) VALUES ('k', 'v')")
            .execute(&store.reader)
            .await;

        let error = result.unwrap_err().to_string();
        assert!(error.contains("readonly"), "{error}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_database_from_a_newer_branch_is_an_error() {
        // The migrator stays strict: data_dir.rs gives each tree its own database
        // so that this case does not occur between worktrees.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);
        let store = Store::open(&path).await.unwrap();
        sqlx::query(
            "INSERT INTO _sqlx_migrations \
             (version, description, success, checksum, execution_time) \
             VALUES (99991231235959, 'from another branch', 1, x'00', 0)",
        )
        .execute(&store.writer)
        .await
        .unwrap();
        store.close().await;

        let error = Store::open(&path).await.unwrap_err().to_string();
        assert!(error.contains("99991231235959"), "{error}");
    }

    /// The version and the name of a migration file, from its file name.
    fn parse_file_name(file_name: &str) -> std::result::Result<(i64, &str), String> {
        let stem = file_name
            .strip_suffix(".sql")
            .ok_or_else(|| format!("{file_name}: the extension must be .sql"))?;
        if stem.ends_with(".up") || stem.ends_with(".down") {
            return Err(format!("{file_name}: reversible migrations are not used"));
        }
        let (version, name) = stem
            .split_once('_')
            .ok_or_else(|| format!("{file_name}: the name must be <version>_<name>.sql"))?;
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(format!(
                "{file_name}: the name must use a-z, 0-9 and _ only"
            ));
        }
        if let Some(&(_, number, reserved_name)) =
            RESERVED.iter().find(|(short, _, _)| *short == version)
        {
            if name != reserved_name {
                return Err(format!(
                    "{file_name}: version {version} is reserved for {version}_{reserved_name}.sql"
                ));
            }
            return Ok((number, name));
        }
        if !is_timestamp(version) {
            return Err(format!(
                "{file_name}: the version must be a UTC time YYYYMMDDHHMMSS. Run `pnpm migration:new <name>`"
            ));
        }
        let version = version
            .parse()
            .map_err(|error| format!("{file_name}: {error}"))?;
        Ok((version, name))
    }

    fn is_timestamp(version: &str) -> bool {
        if version.len() != 14 || !version.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let field = |range: std::ops::Range<usize>| version[range].parse::<u32>().unwrap_or(0);
        (2026..=2100).contains(&field(0..4))
            && (1..=12).contains(&field(4..6))
            && (1..=31).contains(&field(6..8))
            && field(8..10) <= 23
            && field(10..12) <= 59
            && field(12..14) <= 59
    }

    fn migration_files() -> BTreeMap<i64, Vec<String>> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut versions: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        let mut errors = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let file_name = entry.unwrap().file_name().to_string_lossy().into_owned();
            // sqlx ignores each file that does not end in `.sql`. Skip hidden
            // files such as `.DS_Store` here too, and check every other name.
            if file_name.starts_with('.') {
                continue;
            }
            match parse_file_name(&file_name) {
                Ok((version, _)) => versions.entry(version).or_default().push(file_name),
                Err(error) => errors.push(error),
            }
        }
        assert!(
            errors.is_empty(),
            "bad migration files:\n{}",
            errors.join("\n")
        );
        versions
    }

    #[test]
    fn each_migration_file_has_a_unique_version() {
        // sqlx accepts two files with one version. A new database then fails with
        // "UNIQUE constraint failed: _sqlx_migrations.version". Two branches that
        // both add a migration merge without a git conflict, so this test is the
        // check.
        let duplicates: Vec<_> = migration_files()
            .into_values()
            .filter(|files| files.len() > 1)
            .collect();
        assert!(
            duplicates.is_empty(),
            "migrations with the same version: {duplicates:?}. Give one of them a new timestamp with `pnpm migration:new`."
        );
    }

    #[test]
    fn the_embedded_migrations_equal_the_files() {
        let files: Vec<i64> = migration_files().into_keys().collect();
        let mut embedded: Vec<i64> = MIGRATOR.iter().map(|m| m.version).collect();
        // A duplicate version is the subject of its own test.
        embedded.dedup();
        assert_eq!(
            embedded, files,
            "the embedded migrations differ from the files in migrations/. Run `cargo clean -p ai-chatrooms` and build again."
        );
    }

    #[test]
    fn each_migration_is_a_simple_migration() {
        for migration in MIGRATOR.iter() {
            assert_eq!(
                migration.migration_type,
                MigrationType::Simple,
                "migration {} must be a simple .sql migration",
                migration.version
            );
        }
    }

    /// The columns of a table, in order.
    async fn columns(store: &Store, table: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT name FROM pragma_table_info(?) ORDER BY cid")
            .bind(table)
            .fetch_all(&store.reader)
            .await
            .unwrap()
    }

    /// The M1 tables with each column of PRD 10 and of docs/design.md,
    /// section 3.1.
    const M1_SCHEMA: &[(&str, &[&str])] = &[
        (
            "rooms",
            &[
                "id",
                "name",
                "brief",
                "repo_path",
                "base_branch",
                "state",
                "settings_json",
                "next_seq",
                "created_at",
            ],
        ),
        (
            "members",
            &[
                "id",
                "room_id",
                "name",
                "kind",
                "role",
                "is_moderator",
                "provider",
                "model",
                "effort",
                "prompt",
                "permission_preset",
                "launch_env",
                "cwd",
                "worktree_path",
                "branch",
                "context_policy",
                "compact_threshold",
                "state",
                "status_json",
                "token_hash",
                "card_reinject_due",
                "joined_seq",
                "removed_at",
            ],
        ),
        (
            "sessions",
            &[
                "id",
                "member_id",
                "vendor_session_id",
                "origin",
                "route",
                "handoff_note",
                "started_at",
                "ended_at",
            ],
        ),
        (
            "messages",
            &[
                "room_id",
                "seq",
                "from_member",
                "to_json",
                "kind",
                "body",
                "reply_to",
                "depth",
                "urgent",
                "routing_state",
                "sent_in_turn",
                "created_at",
            ],
        ),
        (
            "deliveries",
            &[
                "room_id",
                "seq",
                "recipient",
                "state",
                "needs_routing",
                "routed_by",
                "route_note",
                "attempts",
                "input_id",
                "turn_id",
            ],
        ),
        (
            "turns",
            &[
                "id",
                "member_id",
                "session_id",
                "trigger",
                "state",
                "input",
                "context_tokens",
                "context_window",
                "input_tokens",
                "output_tokens",
                "started_at",
                "ended_at",
            ],
        ),
        ("turn_events", &["turn_id", "idx", "type", "payload_json"]),
        (
            "child_processes",
            &[
                "id",
                "owner",
                "marker",
                "pid",
                "pgid",
                "started_at_us",
                "executable",
                "descendants_json",
                "recorded_at",
                "ended_at",
                "end_reason",
            ],
        ),
    ];

    #[tokio::test]
    async fn the_m1_migration_creates_each_table_and_column_of_the_design() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        for (table, expected) in M1_SCHEMA {
            assert!(table_exists(&store, table).await, "table {table} exists");
            // A later migration adds columns at the end only.
            let columns = columns(&store, table).await;
            assert_eq!(
                &columns[..expected.len().min(columns.len())],
                *expected,
                "the columns of {table}"
            );
        }
        store.close().await;
    }

    /// The columns that the M2 migration adds (`docs/design-m2.md`, section
    /// 4.1), after the M1 columns of each table.
    const M2_COLUMNS: &[(&str, &[&str])] = &[
        (
            "rooms",
            &[
                "pause_reason",
                "quiet",
                "read_seq",
                "turns_used",
                "roster_rev",
                "brief_rev",
                "close_proposal_seq",
            ],
        ),
        ("members", &["catch_up_json", "seen_json"]),
        ("deliveries", &["reflagged"]),
    ];

    /// The M2 tables with each column of `docs/design-m2.md`, section 4.1.
    const M2_TABLES: &[(&str, &[&str])] = &[
        (
            "routing_decisions",
            &[
                "room_id",
                "seq",
                "decided_by",
                "action",
                "to_json",
                "note",
                "decided_at",
            ],
        ),
        (
            "room_events",
            &[
                "id",
                "room_id",
                "at_seq",
                "type",
                "payload_json",
                "created_at",
            ],
        ),
        (
            "templates",
            &["id", "name", "spec_json", "created_at", "updated_at"],
        ),
    ];

    #[tokio::test]
    async fn a_template_name_is_unique_with_the_ascii_case_folded() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let insert = "INSERT INTO templates (id, name, spec_json, created_at, updated_at) \
                      VALUES (?, ?, '{}', 1, 1)";
        sqlx::query(insert)
            .bind("t1")
            .bind("Review loop")
            .execute(&store.writer)
            .await
            .unwrap();
        let again = sqlx::query(insert)
            .bind("t2")
            .bind("REVIEW LOOP")
            .execute(&store.writer)
            .await;
        assert!(again.is_err(), "{again:?}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_m2_migration_creates_each_table_and_column_of_the_design() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        for (table, added) in M2_COLUMNS {
            let m1 = M1_SCHEMA
                .iter()
                .find(|(name, _)| name == table)
                .map(|(_, columns)| *columns)
                .unwrap();
            let expected: Vec<&str> = m1.iter().chain(added.iter()).copied().collect();
            // A later migration adds columns at the end only (M3).
            let columns = columns(&store, table).await;
            assert_eq!(
                &columns[..expected.len().min(columns.len())],
                expected,
                "the columns of {table}"
            );
        }
        for (table, expected) in M2_TABLES {
            assert!(table_exists(&store, table).await, "table {table} exists");
            // A later migration adds columns at the end only (M5:
            // `routing_decisions.notice_seq`).
            let columns = columns(&store, table).await;
            assert_eq!(
                &columns[..expected.len().min(columns.len())],
                *expected,
                "the columns of {table}"
            );
        }
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE type = 'index' AND name IN \
             ('messages_undecided', 'deliveries_in_turn', 'turns_by_member', \
              'room_events_by_room', 'messages_by_sender') ORDER BY name",
        )
        .fetch_all(&store.reader)
        .await
        .unwrap();
        assert_eq!(
            indexes,
            [
                "deliveries_in_turn",
                "messages_by_sender",
                "messages_undecided",
                "room_events_by_room",
                "turns_by_member"
            ]
        );
        store.close().await;
    }

    /// The M3 columns (`docs/design-m3.md`, section 4.1).
    const M3_COLUMNS: &[(&str, &[&str])] = &[
        ("members", &["prompt_rev", "adopt_session"]),
        ("sessions", &["ready_at"]),
    ];

    /// The M3 table of `docs/design-m3.md`, section 4.1.
    const M3_APPROVALS: &[&str] = &[
        "id",
        "member_id",
        "room_id",
        "turn_id",
        "permission_id",
        "tool",
        "input_json",
        "match_key",
        "note",
        "state",
        "remember",
        "reason",
        "created_at",
        "answered_at",
        "revoked_at",
    ];

    #[tokio::test]
    async fn the_m3_migration_creates_each_table_column_and_index_of_the_design() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        for (table, added) in M3_COLUMNS {
            // The M3 columns are one run; a later migration adds columns
            // after them (M5: `roster_at`, `replace_count`).
            let columns = columns(&store, table).await;
            let first = columns
                .iter()
                .position(|column| column == added[0])
                .unwrap_or_else(|| panic!("{table} has no column {}", added[0]));
            assert_eq!(
                &columns[first..(first + added.len()).min(columns.len())],
                *added,
                "the M3 columns of {table}"
            );
        }
        assert!(table_exists(&store, "approvals").await);
        // #499 adds `shell_line`, `unsandboxed` and `rule_starts` after the
        // M3 columns.
        let approvals = columns(&store, "approvals").await;
        assert_eq!(&approvals[..M3_APPROVALS.len()], M3_APPROVALS);
        assert_eq!(
            &approvals[M3_APPROVALS.len()..],
            ["shell_line", "unsandboxed", "rule_starts"]
        );
        let indexes: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE type = 'index' AND name IN \
             ('one_adopter', 'approvals_open', 'approval_rules', 'sessions_by_vendor') \
             ORDER BY name",
        )
        .fetch_all(&store.reader)
        .await
        .unwrap();
        assert_eq!(
            indexes,
            [
                "approval_rules",
                "approvals_open",
                "one_adopter",
                "sessions_by_vendor"
            ]
        );
        store.close().await;
    }

    /// The M5 columns (`docs/design-m5.md`, section 8.1), at the end of each
    /// table, (issue #428) `members.about` after them, and (issue #500)
    /// `rooms.full_auto`.
    const M5_COLUMNS: &[(&str, &[&str])] = &[
        ("routing_decisions", &["notice_seq"]),
        ("members", &["roster_at", "replace_count", "about"]),
        ("sessions", &["replace_count"]),
        ("rooms", &["moderator_turns", "full_auto"]),
    ];

    #[tokio::test]
    async fn the_m5_migration_adds_each_column_of_the_design() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        for (table, added) in M5_COLUMNS {
            let columns = columns(&store, table).await;
            let tail = &columns[columns.len() - added.len()..];
            assert_eq!(tail, *added, "the M5 columns of {table}");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn take_hub_writer_succeeds_one_time_for_all_clones() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let clone = store.clone();
        assert!(store.take_hub_writer().is_ok());
        assert!(matches!(
            store.take_hub_writer(),
            Err(StoreError::HubWriterTaken)
        ));
        assert!(matches!(
            clone.take_hub_writer(),
            Err(StoreError::HubWriterTaken)
        ));
        // A store that opens the file again has its own writer: the property
        // test of the hub opens the file again after a simulated crash.
        let again = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        assert!(again.take_hub_writer().is_ok());
        again.close().await;
        store.close().await;
    }

    #[test]
    fn the_file_name_rule_accepts_and_rejects_the_right_names() {
        assert_eq!(parse_file_name("0001_app_meta.sql"), Ok((1, "app_meta")));
        assert_eq!(parse_file_name("0002_m1_core.sql"), Ok((2, "m1_core")));
        assert_eq!(
            parse_file_name("20261204093000_rooms.sql"),
            Ok((20_261_204_093_000, "rooms"))
        );
        for bad in [
            "0002_rooms.sql",
            "0003_rooms.sql",
            "2026120409_rooms.sql",
            "20261304093000_rooms.sql",
            "20261204093000_Rooms.sql",
            "20261204093000_rooms.up.sql",
            "20261204093000.sql",
            "20261204093000_rooms.txt",
        ] {
            assert!(parse_file_name(bad).is_err(), "{bad} must be rejected");
        }
    }

    #[tokio::test]
    async fn the_write_pool_has_one_connection() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let tx = rows::begin_write(&store.writer).await.unwrap();
        // While the transaction holds the one connection, a second statement
        // on the write pool waits. With a second connection, this read would
        // run at once: WAL mode lets it read beside the open transaction.
        let second = tokio::time::timeout(
            Duration::from_millis(200),
            sqlx::query_scalar::<_, i64>("SELECT 1").fetch_one(&store.writer),
        )
        .await;
        assert!(second.is_err(), "the second statement must wait");
        tx.rollback().await.unwrap();
        let after: i64 = sqlx::query_scalar("SELECT 1")
            .fetch_one(&store.writer)
            .await
            .unwrap();
        assert_eq!(after, 1);
        store.close().await;
    }
}
