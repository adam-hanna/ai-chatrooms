//! `ProcessLog`: the record of each child process in `child_processes`, and
//! the heartbeat in `app_meta` (`docs/design.md`, sections 3.3 and 4.5).
//!
//! Each write is one transaction on the write pool. Each read is one read on
//! the read pool.

use sqlx::SqlitePool;
use sqlx::sqlite::SqliteRow;

use super::rows;
use super::{StoreError, StoreResult};
use crate::model::{EndReason, UnixMillis};
use crate::process::ProcessIdentity;

/// The key of the heartbeat time in `app_meta`. The value is the time in
/// milliseconds since the Unix epoch, as decimal text.
const HEARTBEAT_KEY: &str = "process.heartbeat";

/// The writer of `child_processes`. Clones share the pools.
#[derive(Debug, Clone)]
pub struct ProcessLog {
    writer: SqlitePool,
    reader: SqlitePool,
}

/// A row of `child_processes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildRow {
    pub id: String,
    /// A member ID, or `provider:<provider id>`.
    pub owner: String,
    pub marker: String,
    /// `None` between the marker write and the start.
    pub pid: Option<u32>,
    pub pgid: Option<u32>,
    pub started_at_us: Option<i64>,
    /// For the log only.
    pub executable: Option<String>,
    pub descendants: Vec<ProcessIdentity>,
    pub recorded_at: UnixMillis,
    /// `None` while the child lives, and after a crash of the core.
    pub ended_at: Option<UnixMillis>,
    pub end_reason: Option<EndReason>,
}

fn child_from_row(row: &SqliteRow) -> StoreResult<ChildRow> {
    Ok(ChildRow {
        id: rows::get_text(row, "id")?,
        owner: rows::get_text(row, "owner")?,
        marker: rows::get_text(row, "marker")?,
        pid: rows::get_opt_u32(row, "pid")?,
        pgid: rows::get_opt_u32(row, "pgid")?,
        started_at_us: rows::get_opt_i64(row, "started_at_us")?,
        executable: rows::get_opt_text(row, "executable")?,
        descendants: rows::parse_json(
            &rows::get_text(row, "descendants_json")?,
            "descendants_json",
        )?,
        recorded_at: rows::get_i64(row, "recorded_at")?,
        ended_at: rows::get_opt_i64(row, "ended_at")?,
        end_reason: rows::get_opt_enum(row, "end_reason")?,
    })
}

/// [`StoreError::NotFound`] when an update changed no row.
fn found(rows_affected: u64, id: &str) -> StoreResult<()> {
    if rows_affected == 0 {
        return Err(StoreError::NotFound(format!("child process {id}")));
    }
    Ok(())
}

impl ProcessLog {
    pub(super) fn new(writer: SqlitePool, reader: SqlitePool) -> Self {
        Self { writer, reader }
    }

    /// Writes a row with the marker, before the start. Returns the row ID.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn record_spawning(&self, owner: &str, marker: &str) -> StoreResult<String> {
        let id = uuid::Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO child_processes (id, owner, marker, recorded_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(owner)
        .bind(marker)
        .bind(rows::now_millis())
        .execute(&self.writer)
        .await?;
        Ok(id)
    }

    /// Writes the pid, the process group, the start time and the executable,
    /// directly after the start.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row does not exist.
    pub async fn record_started(
        &self,
        id: &str,
        pid: u32,
        pgid: u32,
        started_at_us: i64,
        executable: &str,
    ) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE child_processes SET pid = ?, pgid = ?, started_at_us = ?, executable = ? \
             WHERE id = ?",
        )
        .bind(i64::from(pid))
        .bind(i64::from(pgid))
        .bind(started_at_us)
        .bind(executable)
        .bind(id)
        .execute(&self.writer)
        .await?;
        found(result.rows_affected(), id)
    }

    /// Writes the descendants of a live child. The list replaces the last
    /// list.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row does not exist.
    pub async fn record_descendants(
        &self,
        id: &str,
        descendants: &[ProcessIdentity],
    ) -> StoreResult<()> {
        let result = sqlx::query("UPDATE child_processes SET descendants_json = ? WHERE id = ?")
            .bind(rows::to_json(descendants, "descendants_json")?)
            .bind(id)
            .execute(&self.writer)
            .await?;
        found(result.rows_affected(), id)
    }

    /// Writes `ended_at` and the reason. A row that already ended keeps its
    /// first time and reason: the first end that the core saw is the true
    /// one.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::NotFound`] when the row does not exist.
    pub async fn record_ended(&self, id: &str, reason: EndReason) -> StoreResult<()> {
        let result = sqlx::query(
            "UPDATE child_processes SET \
               end_reason = CASE WHEN ended_at IS NULL THEN ?1 ELSE end_reason END, \
               ended_at = COALESCE(ended_at, ?2) \
             WHERE id = ?3",
        )
        .bind(reason.as_str())
        .bind(rows::now_millis())
        .bind(id)
        .execute(&self.writer)
        .await?;
        found(result.rows_affected(), id)
    }

    /// Each row with no `ended_at`, in the order of the records.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn open_children(&self) -> StoreResult<Vec<ChildRow>> {
        let rows = sqlx::query(
            "SELECT id, owner, marker, pid, pgid, started_at_us, executable, descendants_json, \
               recorded_at, ended_at, end_reason \
             FROM child_processes WHERE ended_at IS NULL ORDER BY recorded_at, rowid",
        )
        .fetch_all(&self.reader)
        .await?;
        // A row that does not decode is skipped and logged, so that one bad
        // row does not stop the startup sweep for each other row (#131).
        Ok(rows
            .iter()
            .filter_map(|row| match child_from_row(row) {
                Ok(child) => Some(child),
                Err(error) => {
                    let id = rows::get_text(row, "id").unwrap_or_default();
                    tracing::warn!(%error, row = %id, "a child_processes row does not decode: skipped");
                    None
                }
            })
            .collect())
    }

    /// Deletes each row that ended before `before` (issue #169). A row with
    /// no `ended_at` (a live child, or a child of a core that crashed) stays:
    /// the sweep needs it. Returns the count of deleted rows.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn prune_ended(&self, before: UnixMillis) -> StoreResult<u64> {
        let result =
            sqlx::query("DELETE FROM child_processes WHERE ended_at IS NOT NULL AND ended_at < ?")
                .bind(before)
                .execute(&self.writer)
                .await?;
        Ok(result.rows_affected())
    }

    /// Sets `ended_at` of a row. Tests of the prune make an old row with it.
    #[cfg(test)]
    pub(crate) async fn set_ended_at(&self, id: &str, ended_at: UnixMillis) -> StoreResult<()> {
        let result = sqlx::query("UPDATE child_processes SET ended_at = ? WHERE id = ?")
            .bind(ended_at)
            .bind(id)
            .execute(&self.writer)
            .await?;
        found(result.rows_affected(), id)
    }

    /// Each row, open or ended, in the order of the records.
    #[cfg(test)]
    pub(crate) async fn all_children(&self) -> StoreResult<Vec<ChildRow>> {
        let rows = sqlx::query(
            "SELECT id, owner, marker, pid, pgid, started_at_us, executable, descendants_json, \
               recorded_at, ended_at, end_reason \
             FROM child_processes ORDER BY recorded_at, rowid",
        )
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(child_from_row).collect()
    }

    /// The ID of each row, open or ended, in the order of the records.
    #[cfg(test)]
    pub(crate) async fn all_ids(&self) -> StoreResult<Vec<String>> {
        Ok(self
            .all_children()
            .await?
            .into_iter()
            .map(|row| row.id)
            .collect())
    }

    /// Writes the heartbeat time to `app_meta`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`].
    pub async fn heartbeat(&self, now: UnixMillis) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO app_meta (key, value) VALUES (?, ?) \
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(HEARTBEAT_KEY)
        .bind(now.to_string())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    /// The last heartbeat time.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Corrupt`] when the value is not an integer.
    pub async fn last_heartbeat(&self) -> StoreResult<Option<UnixMillis>> {
        let value: Option<String> = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(HEARTBEAT_KEY)
            .fetch_optional(&self.reader)
            .await?;
        value
            .map(|text| {
                text.parse().map_err(|error| {
                    StoreError::Corrupt(format!("app_meta {HEARTBEAT_KEY}: {error}"))
                })
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{DATABASE_FILE, Store, StoreError};
    use super::*;

    async fn open() -> (tempfile::TempDir, Store, ProcessLog) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
        let log = store.process_log();
        (dir, store, log)
    }

    #[tokio::test]
    async fn a_row_lives_from_spawning_to_ended() {
        let (_dir, _store, log) = open().await;
        let id = log.record_spawning("member-1", "marker-1").await.unwrap();

        let rows = log.open_children().await.unwrap();
        assert_eq!(rows.len(), 1);
        let spawning = rows[0].clone();
        assert!(spawning.recorded_at > 0);
        assert_eq!(
            spawning,
            ChildRow {
                id: id.clone(),
                owner: "member-1".to_owned(),
                marker: "marker-1".to_owned(),
                pid: None,
                pgid: None,
                started_at_us: None,
                executable: None,
                descendants: vec![],
                recorded_at: spawning.recorded_at,
                ended_at: None,
                end_reason: None,
            }
        );

        log.record_started(
            &id,
            4_000_000_000,
            4321,
            1_700_000_000_123_456,
            "/bin/agent",
        )
        .await
        .unwrap();
        let descendants = vec![
            ProcessIdentity {
                pid: 5000,
                started_at_us: 1_700_000_000_200_000,
            },
            ProcessIdentity {
                pid: 5001,
                started_at_us: 1_700_000_000_300_000,
            },
        ];
        log.record_descendants(&id, &descendants).await.unwrap();
        let started = log.open_children().await.unwrap().remove(0);
        assert_eq!(
            started,
            ChildRow {
                pid: Some(4_000_000_000),
                pgid: Some(4321),
                started_at_us: Some(1_700_000_000_123_456),
                executable: Some("/bin/agent".to_owned()),
                descendants: descendants.clone(),
                ..spawning.clone()
            }
        );
        // A new list replaces the old one.
        log.record_descendants(&id, &descendants[1..])
            .await
            .unwrap();
        assert_eq!(
            log.open_children().await.unwrap()[0].descendants,
            descendants[1..].to_vec()
        );

        log.record_ended(&id, EndReason::Stopped).await.unwrap();
        assert_eq!(log.open_children().await.unwrap(), vec![]);
        // The first end stays.
        log.record_ended(&id, EndReason::Swept).await.unwrap();
        let reason: Option<String> =
            sqlx::query_scalar("SELECT end_reason FROM child_processes WHERE id = ?")
                .bind(&id)
                .fetch_one(&log.reader)
                .await
                .unwrap();
        assert_eq!(reason.as_deref(), Some(EndReason::Stopped.as_str()));

        for result in [
            log.record_started("none", 1, 1, 1, "x").await,
            log.record_descendants("none", &[]).await,
            log.record_ended("none", EndReason::Exited).await,
        ] {
            assert!(matches!(result, Err(StoreError::NotFound(_))), "{result:?}");
        }
    }

    #[tokio::test]
    async fn open_children_skips_a_row_that_does_not_decode() {
        let (_dir, _store, log) = open().await;
        let bad = log.record_spawning("member-1", "m1").await.unwrap();
        let good = log.record_spawning("member-2", "m2").await.unwrap();
        sqlx::query("UPDATE child_processes SET descendants_json = 'not json' WHERE id = ?")
            .bind(&bad)
            .execute(&log.writer)
            .await
            .unwrap();
        let open: Vec<String> = log
            .open_children()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(open, vec![good]);
    }

    #[tokio::test]
    async fn open_children_returns_only_the_rows_with_no_ended_at() {
        let (_dir, _store, log) = open().await;
        let first = log.record_spawning("member-1", "m1").await.unwrap();
        let second = log.record_spawning("provider:fake", "m2").await.unwrap();
        let third = log.record_spawning("member-2", "m3").await.unwrap();
        log.record_ended(&second, EndReason::Exited).await.unwrap();

        let open: Vec<String> = log
            .open_children()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(open, vec![first.clone(), third.clone()]);

        log.record_ended(&first, EndReason::Swept).await.unwrap();
        log.record_ended(&third, EndReason::Swept).await.unwrap();
        assert_eq!(log.open_children().await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn the_heartbeat_round_trips_and_the_last_write_wins() {
        let (_dir, store, log) = open().await;
        assert_eq!(log.last_heartbeat().await.unwrap(), None);
        log.heartbeat(1_700_000_000_000).await.unwrap();
        assert_eq!(log.last_heartbeat().await.unwrap(), Some(1_700_000_000_000));
        log.heartbeat(1_700_000_005_000).await.unwrap();
        assert_eq!(log.last_heartbeat().await.unwrap(), Some(1_700_000_005_000));
        // A clone shares the database.
        assert_eq!(
            store.process_log().last_heartbeat().await.unwrap(),
            Some(1_700_000_005_000)
        );

        sqlx::query("UPDATE app_meta SET value = 'soon' WHERE key = ?")
            .bind(HEARTBEAT_KEY)
            .execute(&log.writer)
            .await
            .unwrap();
        assert!(matches!(
            log.last_heartbeat().await,
            Err(StoreError::Corrupt(_))
        ));
    }

    #[tokio::test]
    async fn record_ended_keeps_the_first_time_and_reason() {
        let (_dir, _store, log) = open().await;
        let id = log.record_spawning("member-1", "marker").await.unwrap();
        log.record_ended(&id, EndReason::Exited).await.unwrap();
        let read = |log: ProcessLog, id: String| async move {
            let row: (Option<i64>, Option<String>) =
                sqlx::query_as("SELECT ended_at, end_reason FROM child_processes WHERE id = ?")
                    .bind(id)
                    .fetch_one(&log.reader)
                    .await
                    .unwrap();
            row
        };
        let first = read(log.clone(), id.clone()).await;
        assert!(first.0.is_some());
        std::thread::sleep(std::time::Duration::from_millis(5));
        log.record_ended(&id, EndReason::Swept).await.unwrap();
        assert_eq!(read(log.clone(), id.clone()).await, first);
        assert_eq!(first.1.as_deref(), Some(EndReason::Exited.as_str()));
    }

    #[tokio::test]
    async fn each_update_changes_only_its_own_row() {
        let (_dir, _store, log) = open().await;
        let first = log.record_spawning("member-1", "m1").await.unwrap();
        let second = log.record_spawning("member-2", "m2").await.unwrap();
        log.record_started(&first, 10, 10, 100, "/bin/a")
            .await
            .unwrap();
        log.record_descendants(
            &first,
            &[ProcessIdentity {
                pid: 11,
                started_at_us: 101,
            }],
        )
        .await
        .unwrap();
        let rows = log.open_children().await.unwrap();
        assert_eq!(rows[1].id, second);
        assert_eq!(
            (
                rows[1].pid,
                rows[1].executable.as_deref(),
                rows[1].descendants.len()
            ),
            (None, None, 0)
        );
        log.record_ended(&first, EndReason::Stopped).await.unwrap();
        let open: Vec<String> = log
            .open_children()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(open, vec![second]);
    }

    #[tokio::test]
    async fn open_children_with_one_time_come_in_the_order_of_the_records() {
        let (_dir, _store, log) = open().await;
        let mut ids = Vec::new();
        for n in 0..3 {
            ids.push(
                log.record_spawning("owner", &format!("m{n}"))
                    .await
                    .unwrap(),
            );
        }
        // The same record time for each row, so that only the order of the
        // records decides.
        sqlx::query("UPDATE child_processes SET recorded_at = 7")
            .execute(&log.writer)
            .await
            .unwrap();
        let open: Vec<String> = log
            .open_children()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(open, ids);
    }

    #[tokio::test]
    async fn last_heartbeat_reads_only_its_own_key() {
        let (_dir, _store, log) = open().await;
        sqlx::query("INSERT INTO app_meta (key, value) VALUES ('cli.path.fake', '42')")
            .execute(&log.writer)
            .await
            .unwrap();
        assert_eq!(log.last_heartbeat().await.unwrap(), None);
        log.heartbeat(1_000).await.unwrap();
        assert_eq!(log.last_heartbeat().await.unwrap(), Some(1_000));
    }

    #[tokio::test]
    async fn open_children_sort_by_the_record_time_and_not_by_the_order_of_insertion() {
        let (_dir, _store, log) = open().await;
        let mut ids = Vec::new();
        for recorded_at in [30, 10, 20] {
            let id = log.record_spawning("owner", "marker").await.unwrap();
            sqlx::query("UPDATE child_processes SET recorded_at = ? WHERE id = ?")
                .bind(recorded_at)
                .bind(&id)
                .execute(&log.writer)
                .await
                .unwrap();
            ids.push(id);
        }
        let open: Vec<String> = log
            .open_children()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(open, vec![ids[1].clone(), ids[2].clone(), ids[0].clone()]);
    }

    /// Issue #169: the prune deletes only the rows that ended before the
    /// time it gets. An open row stays.
    #[tokio::test]
    async fn the_prune_deletes_only_the_rows_that_ended_before_the_time() {
        let (_dir, _store, log) = open().await;
        let ended = log.record_spawning("provider:p", "m-1").await.unwrap();
        log.record_ended(&ended, EndReason::Exited).await.unwrap();
        let open = log.record_spawning("member-1", "m-2").await.unwrap();
        // The row ended after the time 0: it stays.
        assert_eq!(log.prune_ended(0).await.unwrap(), 0);
        assert_eq!(
            log.all_ids().await.unwrap(),
            vec![ended.clone(), open.clone()]
        );
        let later = rows::now_millis() + 1;
        assert_eq!(log.prune_ended(later).await.unwrap(), 1);
        assert_eq!(log.all_ids().await.unwrap(), vec![open]);
    }
}
