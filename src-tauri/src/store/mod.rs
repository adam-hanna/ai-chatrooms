//! The store: one SQLite database in the app data directory (PRD 5, "Components").
//!
//! The database uses WAL mode and enforces foreign keys. The queries of the hub
//! and of the supervisor will live in this module. The schema of PRD 10 comes in
//! later migrations.
//!
//! Every database change is a migration in `src-tauri/migrations/`. Do not edit a
//! migration that is committed. Add a new one.
//!
//! Do not use the `sqlx::query!` macros. They need a live database or committed
//! offline data at build time. Use `sqlx::query` and `sqlx::query_as`.

use std::path::Path;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::error::Result;

/// The name of the database file in the app data directory.
pub const DATABASE_FILE: &str = "ai-chatrooms.db";

/// The migrations in `src-tauri/migrations/`, embedded at compile time.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// The time that a connection waits for a lock that another connection holds.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The maximum number of open connections. SQLite has one writer at a time. The
/// other connections are for reads.
const MAX_CONNECTIONS: u32 = 4;

/// A handle to the database. Clones share one connection pool.
#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens the database at `path` and runs the migrations that are not applied.
    ///
    /// The function creates the file and its parent directories if they do not
    /// exist. It sets WAL mode, `synchronous = FULL` and foreign keys on.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory or the file cannot be created, when
    /// SQLite cannot open the file, or when a migration fails.
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }

        // `synchronous = FULL` makes each commit durable before the call returns,
        // also after a power loss. A message must be committed before any delivery
        // for it starts (PRD 5, "Rules the implementation must keep").
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT);

        let pool = SqlitePoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            .connect_with(options)
            .await?;

        MIGRATOR.run(&pool).await?;

        Ok(Self { pool })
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
                .fetch_one(&self.pool)
                .await?;
        Ok(version.unwrap_or(0))
    }

    /// Closes all connections. SQLite then merges the WAL file into the database.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn journal_mode(store: &Store) -> String {
        sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(&store.pool)
            .await
            .unwrap()
    }

    async fn foreign_keys(store: &Store) -> i64 {
        sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&store.pool)
            .await
            .unwrap()
    }

    async fn table_exists(store: &Store, table: &str) -> bool {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name = ?",
        )
        .bind(table)
        .fetch_one(&store.pool)
        .await
        .unwrap();
        count == 1
    }

    #[tokio::test]
    async fn open_creates_the_database_in_wal_mode_and_runs_the_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-data").join(DATABASE_FILE);

        let store = Store::open(&path).await.unwrap();

        assert!(path.is_file(), "the database file exists");
        assert_eq!(journal_mode(&store).await, "wal");
        assert_eq!(foreign_keys(&store).await, 1);
        assert!(table_exists(&store, "app_meta").await);
        assert_eq!(store.schema_version().await.unwrap(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn open_again_keeps_the_data_and_applies_no_migration_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DATABASE_FILE);

        let store = Store::open(&path).await.unwrap();
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('probe', 'kept')")
            .execute(&store.pool)
            .await
            .unwrap();
        store.close().await;

        let store = Store::open(&path).await.unwrap();
        let value: String = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'probe'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(value, "kept");
        assert_eq!(journal_mode(&store).await, "wal");
        assert_eq!(store.schema_version().await.unwrap(), 1);
        store.close().await;
    }
}
