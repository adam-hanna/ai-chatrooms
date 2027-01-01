//! The database copy before an update (`docs/design-updater.md`, section 8).
//!
//! A migration goes one way: an earlier version of the app refuses the
//! database after it. So before the first migration of a new version, and at
//! each change of the version, the store makes one copy of the database for
//! that version (its target version). The user can put the copy back by hand
//! and start the earlier version again (section 8.4).
//!
//! # When (section 8.1)
//!
//! `Store::open_with_clock` asks [`need`] before the migrator runs. A copy is
//! needed when the database has an applied migration, the migrator accepts
//! it, and the binary has a migration that the database does not have, or
//! the key [`LAST_STARTED_KEY`] is not the version of the binary. A new
//! database gets no copy. A database that the migrator refuses (a migration
//! that the binary does not know, a changed or a failed migration: a newer
//! version of the app) gets no copy, and the store changes no file in
//! [`BACKUPS_DIR`]: the migrator then stops the start.
//!
//! When a copy for the target version exists, the start makes no second one
//! and keeps it. It still holds the state before the first migration of that
//! version, also after a start in which migration 1 of 2 passed.
//!
//! # How (section 8.2)
//!
//! 1. The folder `backups/` (private: mode 0700, or the private access
//!    control list on Windows), and the new empty file
//!    `before-<version>-<UTC time>.db.partial`, private from its creation. A
//!    link at either place is refused.
//! 2. `VACUUM INTO` that file on the write connection. It reads one snapshot
//!    of the database with the content of the WAL file, and writes only the
//!    used pages. It does not change the database.
//! 3. A `quick_check` of the copy and a check of its last migration, then a
//!    sync of the file, the rename to the name without `.partial`, and a
//!    sync of the folder (where the system permits it).
//! 4. Each other partial file (of a start that stopped) is deleted.
//!
//! `VACUUM INTO` also makes the side file `<partial>-journal` while it
//! writes. The code treats each SQLite side file of a partial name
//! (`-journal`, `-wal`, `-shm`) as a partial file: the failure path, the next
//! copy, the complete start, "Delete" and Delete room delete it.
//!
//! A file without `.partial` is thus always a complete, checked copy. A crash
//! or a kill in the middle leaves only partial files, which the list ignores
//! and the next copy or the next complete start deletes. When a step fails,
//! the store deletes the partial files, runs no migration, and the start
//! stops with [`CopyError`]. The database did not change.
//!
//! # Only one start at a time
//!
//! The store relies on the single-instance lock of the data directory
//! (`instance.rs`): `Core::start_with` takes it before the store opens, and
//! a second copy of the app stops at the lock. So only one process reads the
//! need and makes the copy. Without the lock (a test that opens a store two
//! times at once), two copies for one target are possible; they would have
//! two names, and nothing is lost.
//!
//! # Removal (section 8.3)
//!
//! Only after a complete start (`core://ready`, [`super::Store::complete_start`]),
//! by the rules of [`remove_after_start`]: each partial file, each copy older
//! than [`KEEP_DAYS`] days, and, at the first complete start after a change
//! of the version, each copy but the way back (the copy with the state of
//! the last complete start, chosen by its content: [`way_back`]). "Delete" in the settings group
//! "Data" and Delete room call [`delete_copies`].
//!
//! # Links and names
//!
//! The code never follows a link at `backups/` or at a file in it. It lists
//! and deletes only regular files with the name form of a copy (or of a
//! partial copy) in `backups/`. No function takes a name or a path from the
//! UI. A copy holds the room texts: no log line holds a row of it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection};

use crate::model::{DatabaseCopy, UnixMillis};
use crate::process::platform;

/// The folder of the copies in the data directory (section 8.2), private.
pub const BACKUPS_DIR: &str = "backups";

/// The `app_meta` key with the version of the last complete start
/// (`core://ready`, section 8.1). Plain text, for example `0.2.0`.
pub const LAST_STARTED_KEY: &str = "app.lastStartedVersion";

/// The `app_meta` key with a random value of 128 bits (32 hex digits) that
/// each complete start writes again (section 8.1). `v0.1.0` does not write
/// it. A copy holds the value of the database at the time of the copy, so
/// another value in the database shows a complete start after the copy.
pub const COMPLETE_START_KEY: &str = "app.completeStartId";

/// A copy of the running version is removed at the first complete start
/// after this count of days (section 8.3).
pub const KEEP_DAYS: i64 = 30;

/// [`KEEP_DAYS`] in milliseconds.
const KEEP_MILLIS: UnixMillis = KEEP_DAYS * 24 * 60 * 60 * 1000;

/// The start of the name of each copy.
const PREFIX: &str = "before-";

/// The end of the name of a complete copy.
const SUFFIX: &str = ".db";

/// The end of the name of a copy that is not complete.
const PARTIAL: &str = ".partial";

/// The length of the time in a name: `YYYYMMDDTHHMMSSZ`.
const TIME_LEN: usize = 16;

/// The text of a link or a file at the place of `backups/`. The user can
/// fix it.
pub(crate) const LINKED_BACKUPS: &str = "the folder \"backups\" in the data folder is a link or a file; \
     move it away, then start the app again";

/// The longest version text in a name.
const MAX_VERSION_LEN: usize = 64;

/// The step of a copy after which a [`CopyHook`] runs. Tests make a step
/// fail with it, for example with a full disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyStep {
    /// The partial file exists and is empty.
    Created,
    /// `VACUUM INTO` wrote the partial file.
    Written,
    /// The checks of the partial file passed. The rename comes next.
    Checked,
}

/// A function that runs after each [`CopyStep`]. An error fails the copy at
/// that step. The app gives none.
pub(crate) type CopyHook = dyn Fn(CopyStep) -> std::io::Result<()> + Send + Sync;

/// The error of a copy that failed (section 8.3). The start stops, and no
/// migration ran. The texts are for the user: they name the folder (with
/// the home folder as `~`) and the space, and no room text.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    /// The disk is full.
    #[error(
        "The app needs a copy of your database before it updates it, and there is not enough \
         space. It needs about {needed_mb} MB in {folder}. Your data did not change."
    )]
    NoSpace {
        /// The space that the copy needs at most, in MB (rounded up).
        needed_mb: u64,
        /// The folder of the copies, as the UI shows it.
        folder: String,
    },
    /// Another failure, for example a folder that the app cannot write.
    #[error(
        "The app needs a copy of your database before it updates it, and the copy failed: \
         {reason}. It needs about {needed_mb} MB in {folder}. Your data did not change."
    )]
    Failed {
        /// The kind of the failure. It holds no path and no room text.
        reason: String,
        /// The space that the copy needs at most, in MB (rounded up).
        needed_mb: u64,
        /// The folder of the copies, as the UI shows it.
        folder: String,
    },
}

/// What the database needs at this start (section 8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Source {
    /// The last applied migration, which the copy must have too.
    pub last_migration: i64,
    /// The versions of the applied migrations.
    applied: BTreeSet<i64>,
    /// The value of [`COMPLETE_START_KEY`], `None` when it is missing.
    start_id: Option<String>,
}

/// What [`need`] found.
pub(super) enum Need {
    /// A new database: no applied migration. No copy.
    New,
    /// The migrator refuses the database (a newer version of the app, or a
    /// changed or failed migration). No copy, and no change in `backups/`.
    Refused,
    /// The same version started completely before, with each migration. No
    /// copy.
    Nothing,
    /// A copy, unless a copy for the target version holds this state
    /// ([`Source`]).
    Copy(Source),
}

/// Reads what the database at `writer` needs before `migrator` runs, for
/// the binary version `version`. It only reads.
///
/// The rules of the migrator (sqlx 0.9, `Migrator::run`): a failed
/// migration row is "dirty", an applied version that the migrator does not
/// have is "missing", and an applied version with another checksum is a
/// "mismatch". Each one stops the migrator, so each one is [`Need::Refused`].
pub(super) async fn need(
    writer: &SqlitePool,
    version: &str,
    migrator: &Migrator,
) -> Result<Need, sqlx::Error> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE type = 'table' \
         AND name IN ('_sqlx_migrations', 'app_meta')",
    )
    .fetch_all(writer)
    .await?;
    if !tables.iter().any(|name| name == "_sqlx_migrations") {
        return Ok(Need::New);
    }
    let applied: Vec<(i64, Vec<u8>, bool)> =
        sqlx::query_as("SELECT version, checksum, success FROM _sqlx_migrations")
            .fetch_all(writer)
            .await?;
    let mut last_migration = None;
    for (number, checksum, success) in &applied {
        if !success {
            return Ok(Need::Refused);
        }
        match migrator.iter().find(|known| known.version == *number) {
            Some(known) if known.checksum.as_ref() == checksum.as_slice() => {}
            _ => return Ok(Need::Refused),
        }
        last_migration = last_migration.max(Some(*number));
    }
    let Some(last_migration) = last_migration else {
        return Ok(Need::New);
    };
    let pending = migrator.iter().any(|known| {
        !applied
            .iter()
            .any(|(number, _, _)| *number == known.version)
    });
    let has_meta = tables.iter().any(|name| name == "app_meta");
    let last_started = meta_value(writer, has_meta, LAST_STARTED_KEY).await?;
    if pending || last_started.as_deref() != Some(version) {
        let start_id = meta_value(writer, has_meta, COMPLETE_START_KEY).await?;
        Ok(Need::Copy(Source {
            last_migration,
            applied: applied.iter().map(|(number, _, _)| *number).collect(),
            start_id,
        }))
    } else {
        Ok(Need::Nothing)
    }
}

/// The value of the `app_meta` key `key`, `None` when the table or the key
/// is missing.
async fn meta_value(
    writer: &SqlitePool,
    has_meta: bool,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    if !has_meta {
        return Ok(None);
    }
    sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
        .bind(key)
        .fetch_optional(writer)
        .await
}

/// Makes the copy of the database `database` for the target `version` at
/// the time `now`, unless the newest copy for `version` holds the state of
/// `source` ([`holds_the_state`], section 8.1). When a new copy has the same
/// bytes as that newest copy, the new copy is deleted before its rename
/// (section 8.2). Returns the path of the new copy, or `None` when no copy
/// was needed.
///
/// # Errors
///
/// Returns a [`CopyError`]. Then no new file is left in `backups/`, and the
/// database did not change.
pub(super) async fn make_copy(
    writer: &SqlitePool,
    database: &Path,
    version: &str,
    source: &Source,
    now: UnixMillis,
    hook: Option<&CopyHook>,
) -> Result<Option<PathBuf>, CopyError> {
    let last_migration = source.last_migration;
    let data_dir = data_dir_of(database);
    let backups = data_dir.join(BACKUPS_DIR);
    let needed = needed_bytes(database);
    let failure = |error: StepError| error.into_copy_error(needed, &backups);

    if !valid_version(version) {
        return Err(failure(StepError::Other(
            "the version of the app is not a valid file name".to_owned(),
        )));
    }
    let dir = data_dir.clone();
    let existing = blocking(move || copies_by_name(&dir))
        .await
        .map_err(&failure)?;
    // The list is newest first.
    let same_target = existing
        .iter()
        .map(|(copy, _)| copy)
        .find(|copy| copy.target_version == version);
    let mut at = now;
    let mut same_as = None;
    if let Some(copy) = same_target {
        let path = backups.join(copy_file_name(version, copy.made_at).unwrap_or_default());
        if holds_the_state(&path, source).await {
            tracing::info!(
                version,
                "a database copy for this version holds this state; no second copy"
            );
            return Ok(None);
        }
        // The new copy of the same target gets a later name time, also when
        // the clock moved back: the keep rule takes the newest of a set.
        at = at.max(copy.made_at.saturating_add(1000));
        same_as = Some(path);
    }
    let Some(name) = copy_file_name(version, at) else {
        return Err(failure(StepError::Other(
            "the version of the app is not a valid file name".to_owned(),
        )));
    };

    let target = backups.join(&name);
    let partial = backups.join(format!("{name}{PARTIAL}"));
    let made = write_copy(
        writer,
        &backups,
        &partial,
        &target,
        last_migration,
        same_as,
        hook,
    )
    .await;
    match made {
        Ok(Written::Renamed) => {}
        Ok(Written::Same) => {
            tracing::info!(
                version,
                "the new database copy has the same bytes as the copy for this version; no second copy"
            );
            return Ok(None);
        }
        Err(error) => {
            // The partial file and its side files: each can be missing.
            let files = partial_files(&partial);
            let removed = blocking(move || {
                let mut first = None;
                for file in files {
                    if let Err(error) = remove_if_present(&file) {
                        first.get_or_insert(error);
                    }
                }
                first.map_or(Ok(()), Err)
            })
            .await;
            if let Err(remove) = removed {
                tracing::warn!(error = %remove, "the partial database copy could not be deleted");
            }
            let error = failure(error);
            tracing::error!(%error, "the database copy failed; no migration runs");
            return Err(error);
        }
    }
    match blocking(move || remove_partials(&backups)).await {
        Ok(removed) if removed > 0 => {
            tracing::info!(
                removed,
                "the partial database copies of earlier starts are deleted"
            );
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "a partial database copy could not be deleted"),
    }
    tracing::info!(version, "the database copy is made");
    Ok(Some(target))
}

/// What [`write_copy`] did with the checked partial file.
enum Written {
    /// It is the new copy.
    Renamed,
    /// It had the same bytes as the copy `same_as`, and it is deleted.
    Same,
}

/// The steps 1 to 3 of section 8.2. When `same_as` is a copy with the same
/// bytes as the checked partial file, the partial file is deleted and not
/// renamed.
async fn write_copy(
    writer: &SqlitePool,
    backups: &Path,
    partial: &Path,
    target: &Path,
    last_migration: i64,
    same_as: Option<PathBuf>,
    hook: Option<&CopyHook>,
) -> Result<Written, StepError> {
    let run_hook = |step: CopyStep| match hook {
        Some(hook) => hook(step).map_err(StepError::Io),
        None => Ok(()),
    };
    let (dir, file) = (backups.to_path_buf(), partial.to_path_buf());
    blocking(move || {
        ensure_backups_dir(&dir)?;
        drop(platform::create_private_file(&file)?);
        Ok(())
    })
    .await?;
    run_hook(CopyStep::Created)?;

    let Some(text) = partial.to_str() else {
        return Err(StepError::Other(
            "the path of the data directory is not valid text".to_owned(),
        ));
    };
    sqlx::query("VACUUM INTO ?")
        .bind(text.to_owned())
        .execute(writer)
        .await
        .map_err(StepError::Sql)?;
    run_hook(CopyStep::Written)?;

    check_copy(partial, last_migration).await?;
    run_hook(CopyStep::Checked)?;

    if let Some(old) = same_as {
        let new = partial.to_path_buf();
        // Each handle is closed when `same_bytes` returns, so Windows can
        // delete the file.
        match blocking(move || same_bytes(&new, &old)).await {
            Ok(true) => {
                let files = partial_files(partial);
                let removed = blocking(move || {
                    let mut first = None;
                    for file in files {
                        if let Err(error) = remove_if_present(&file) {
                            first.get_or_insert(error);
                        }
                    }
                    first.map_or(Ok(()), Err)
                })
                .await;
                // A good copy for the target exists, so the start goes on
                // (for example when a virus scanner holds the new file on
                // Windows). The next copy or the next complete start
                // deletes the partial file.
                if let Err(error) = removed {
                    tracing::warn!(%error, "the partial database copy with the same bytes could not be deleted; the start goes on");
                }
                return Ok(Written::Same);
            }
            Ok(false) => {}
            // A compare that fails keeps both copies.
            Err(error) => {
                tracing::warn!(%error, "cannot compare the database copies; both stay");
            }
        }
    }

    let (from, to) = (partial.to_path_buf(), target.to_path_buf());
    blocking(move || {
        // Windows: `sync_all` needs a handle with write access.
        std::fs::OpenOptions::new()
            .write(true)
            .open(&from)?
            .sync_all()?;
        if std::fs::symlink_metadata(&to).is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "a file with the name of the copy exists",
            ));
        }
        std::fs::rename(&from, &to)?;
        sync_dir(to.parent());
        Ok(Written::Renamed)
    })
    .await
}

/// True when the files `left` and `right` have the same size and the same
/// bytes. Reads blocks of 64 KiB, so no file is in memory as a whole. Links
/// are not followed.
fn same_bytes(left: &Path, right: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (left_meta, right_meta) = (
        std::fs::symlink_metadata(left)?,
        std::fs::symlink_metadata(right)?,
    );
    if !left_meta.is_file() || !right_meta.is_file() || left_meta.len() != right_meta.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (std::fs::File::open(left)?, std::fs::File::open(right)?);
    let mut remaining = left_meta.len();
    let (mut a, mut b) = (vec![0_u8; 65_536], vec![0_u8; 65_536]);
    while remaining > 0 {
        let size = usize::try_from(remaining.min(65_536)).unwrap_or(65_536);
        left.read_exact(&mut a[..size])?;
        right.read_exact(&mut b[..size])?;
        if a[..size] != b[..size] {
            return Ok(false);
        }
        remaining -= size as u64;
    }
    Ok(true)
}

/// Opens the copy without a lock, a WAL file or a write (`immutable`), and
/// checks it: `quick_check` gives only `ok`, and the last migration is the
/// one of the database.
async fn check_copy(partial: &Path, last_migration: i64) -> Result<(), StepError> {
    let options = SqliteConnectOptions::new()
        .filename(partial)
        .read_only(true)
        .immutable(true)
        .disable_statement_logging();
    let mut connection = SqliteConnection::connect_with(&options)
        .await
        .map_err(StepError::Sql)?;
    let checked = async {
        let rows: Vec<String> = sqlx::query_scalar("PRAGMA quick_check")
            .fetch_all(&mut connection)
            .await
            .map_err(StepError::Sql)?;
        if rows != ["ok"] {
            return Err(StepError::Other(
                "the check of the copy found an error".to_owned(),
            ));
        }
        let copied: Option<i64> =
            sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations WHERE success = 1")
                .fetch_one(&mut connection)
                .await
                .map_err(StepError::Sql)?;
        if copied != Some(last_migration) {
            return Err(StepError::Other(
                "the copy does not have the last migration of the database".to_owned(),
            ));
        }
        Ok(())
    }
    .await;
    // Windows: the file must be closed before the rename or the delete.
    let closed = connection.close().await.map_err(StepError::Sql);
    checked.and(closed)
}

/// The time limit of the read of the base version of one copy in
/// [`list_copies`] (issue #574). The read opens a local file; a copy that
/// does not answer in this time shows no base version.
const BASE_READ_LIMIT: Duration = Duration::from_secs(2);

/// The time limit of all the reads of the base versions in one
/// [`list_copies`] (review of PR #580, P3-6): many slow copies cannot hold
/// the settings page longer. A copy after the limit gets no read.
const BASE_READS_TOTAL_LIMIT: Duration = Duration::from_secs(5);

/// Each database copy in the data directory `data_dir`, newest first
/// (`DataInfo.copies`). Only regular files with the name form
/// `before-<version>-<YYYYMMDDTHHMMSSZ>.db` count. A partial copy does not.
///
/// The base version of each copy (`DatabaseCopy::base_version`, issue #574)
/// comes from one read of the copy with [`facts_of`]: read-only and
/// `immutable`, so the read changes no file and makes no side file. Each
/// read has the time limit [`BASE_READ_LIMIT`], and all the reads together
/// [`BASE_READS_TOTAL_LIMIT`]. A copy that cannot be read in time gets
/// `None`, and the list goes on.
///
/// # Errors
///
/// Returns an I/O error when `backups/` is a link or not a folder, or when
/// the folder cannot be read. No `backups/` gives an empty list.
pub async fn list_copies(data_dir: &Path) -> std::io::Result<Vec<DatabaseCopy>> {
    let dir = data_dir.to_path_buf();
    let found = tokio::task::spawn_blocking(move || copies_by_name(&dir))
        .await
        .map_err(std::io::Error::other)??;
    let mut copies = Vec::with_capacity(found.len());
    let end = tokio::time::Instant::now() + BASE_READS_TOTAL_LIMIT;
    for (mut copy, path) in found {
        let limit = BASE_READ_LIMIT.min(end.saturating_duration_since(tokio::time::Instant::now()));
        if limit.is_zero() {
            tracing::warn!("the reads of the base versions of the database copies took too long");
            copies.push(copy);
            continue;
        }
        copy.base_version = match tokio::time::timeout(limit, facts_of(&path)).await {
            Ok(Ok(facts)) => facts.base,
            Ok(Err(error)) => {
                tracing::warn!(error = %StepError::Sql(error), "cannot read the base version of a database copy");
                None
            }
            Err(_) => {
                tracing::warn!("the read of the base version of a database copy took too long");
                None
            }
        };
        copies.push(copy);
    }
    Ok(copies)
}

/// [`list_copies`] from the names alone, with the path of each copy, and
/// with no base version.
fn copies_by_name(data_dir: &Path) -> std::io::Result<Vec<(DatabaseCopy, PathBuf)>> {
    let mut copies = Vec::new();
    for (name, path) in entries(data_dir)? {
        let Some((target_version, made_at)) = parse_copy_name(&name) else {
            continue;
        };
        let bytes = std::fs::symlink_metadata(&path)?.len();
        let copy = DatabaseCopy {
            target_version,
            made_at,
            bytes,
            base_version: None,
        };
        copies.push((copy, path));
    }
    copies.sort_by(|(a, _), (b, _)| {
        b.made_at
            .cmp(&a.made_at)
            .then_with(|| b.target_version.cmp(&a.target_version))
    });
    Ok(copies)
}

/// Deletes each database copy and each partial copy in the data directory
/// `data_dir` (`delete_database_copies`, Delete room; section 8.3). It
/// takes no name and no path from the UI, and deletes only regular files
/// with the name form of a copy in `backups/`.
///
/// # Errors
///
/// Returns the first I/O error, after it tried each file. Then at least one
/// copy can still exist.
pub fn delete_copies(data_dir: &Path) -> std::io::Result<()> {
    let mut first = None;
    let mut removed = 0_usize;
    for (name, path) in entries(data_dir)? {
        if parse_copy_name(&name).is_none() && parse_partial_name(&name).is_none() {
            continue;
        }
        match remove_if_present(&path) {
            Ok(()) => removed += 1,
            Err(error) => {
                tracing::warn!(%error, "a database copy could not be deleted");
                first.get_or_insert(error);
            }
        }
    }
    if removed > 0 {
        tracing::info!(removed, "the database copies are deleted");
    }
    first.map_or(Ok(()), Err)
}

/// What a complete start removed (section 8.3).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    /// The copies that are not the way back (rule 3 of
    /// [`remove_after_start`]).
    pub older: usize,
    /// The copies older than [`KEEP_DAYS`] days (rule 2).
    pub expired: usize,
    /// The partial copies and their SQLite side files (rule 1).
    pub partial: usize,
}

/// The removal after a complete start of `version` at the time `now`
/// (section 8.3). `last_started` is the version of the complete start
/// before this one: the key [`LAST_STARTED_KEY`] before this start writes
/// it (`None` for `v0.1.0`, which does not write it). The base of a copy is
/// the same key in the copy itself: the version of the last complete start
/// before the copy was made.
///
/// 1. Each partial copy and each SQLite side file of a partial copy goes.
/// 2. Each copy made [`KEEP_DAYS`] days ago or earlier goes.
/// 3. When `last_started` is not `version` (the first complete start after
///    a change of the version): [`way_back`] chooses the copy with the
///    state of the last complete start. When it finds one, each other copy
///    goes. Else no other copy goes.
///
/// A start that never became complete thus never causes the delete of the
/// way back to the last version that ran.
///
/// # Errors
///
/// Returns the first I/O error, after it tried each file.
pub(super) async fn remove_after_start(
    data_dir: &Path,
    version: &str,
    last_started: Option<&str>,
    now: UnixMillis,
) -> std::io::Result<Removed> {
    let dir = data_dir.to_path_buf();
    let found = tokio::task::spawn_blocking(move || entries(&dir))
        .await
        .map_err(std::io::Error::other)??;
    let mut removed = Removed::default();
    let mut gone: Vec<(PathBuf, Rule)> = Vec::new();
    let mut kept: Vec<(UnixMillis, PathBuf)> = Vec::new();
    for (name, path) in found {
        match parse_copy_name(&name) {
            Some((_, made_at)) if now.saturating_sub(made_at) >= KEEP_MILLIS => {
                gone.push((path, Rule::Expired));
            }
            Some((_, made_at)) => kept.push((made_at, path)),
            None if parse_partial_name(&name).is_some() => gone.push((path, Rule::Partial)),
            None => {}
        }
    }
    if last_started != Some(version)
        && let Some(way_back) = way_back(&kept, last_started).await
    {
        for (index, (_, path)) in kept.into_iter().enumerate() {
            if index != way_back {
                gone.push((path, Rule::Older));
            }
        }
    }
    tokio::task::spawn_blocking(move || {
        let mut first = None;
        for (path, rule) in gone {
            match remove_if_present(&path) {
                Ok(()) => match rule {
                    Rule::Older => removed.older += 1,
                    Rule::Expired => removed.expired += 1,
                    Rule::Partial => removed.partial += 1,
                },
                Err(error) => {
                    first.get_or_insert(error);
                }
            }
        }
        first.map_or(Ok(removed), Err)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// The rule of [`remove_after_start`] that removes a file.
#[derive(Debug, Clone, Copy)]
enum Rule {
    Older,
    Expired,
    Partial,
}

/// True when the copy `path` holds the state of the database `source`, so
/// that no second copy for the same target is needed (section 8.1):
///
/// - Both have [`COMPLETE_START_KEY`], with the same value: no complete
///   start came after the copy. Only starts that did not complete changed
///   the database (for example migration 1 of 2).
/// - Neither has it (the last complete start was by `v0.1.0`, which
///   writes no value), and the database has each migration of the copy and
///   more: a start that did not complete applied them, and `v0.1.0` cannot
///   open such a database, so it did not run after the copy.
///
/// Else (also when the copy cannot be read, or it has no migration) a new
/// copy is made. With a database of `v0.1.0` and the same migrations, the
/// app cannot know if `v0.1.0` ran after the copy, so it makes a new copy;
/// [`write_copy`] deletes it again when it has the same bytes.
async fn holds_the_state(path: &Path, source: &Source) -> bool {
    match facts_of(path).await {
        Ok(copy) if !copy.applied.is_empty() => match (copy.start_id, &source.start_id) {
            (Some(copy), Some(database)) => copy == *database,
            (None, None) => {
                source.applied.is_superset(&copy.applied) && source.applied != copy.applied
            }
            _ => false,
        },
        Ok(_) => false,
        Err(error) => {
            tracing::warn!(error = %StepError::Sql(error), "cannot read the database copy of this version; a new copy");
            false
        }
    }
}

/// The facts of a copy that the keep rule and [`holds_the_state`] read.
struct CopyFacts {
    /// The key [`LAST_STARTED_KEY`] in the copy, `None` when it is missing.
    base: Option<String>,
    /// The versions of the applied migrations.
    applied: BTreeSet<i64>,
    /// The key [`COMPLETE_START_KEY`] in the copy, `None` when it is
    /// missing.
    start_id: Option<String>,
}

/// The index in `copies` (the time in the name and the path of each copy)
/// of the way back of rule 3 of [`remove_after_start`], or `None` when no
/// copy may go (section 8.3).
///
/// - The candidates are the copies whose base is `last_started`.
/// - The state of the last complete start is in each candidate: after it,
///   a start that did not complete only adds migration rows, and the
///   version `last_started` cannot open a database with a migration that
///   it does not have. So the way back has the smallest set of applied
///   migrations, and that set is in the set of each candidate. The code
///   compares the sets, not the last migration version: migrations can
///   merge out of timestamp order, so a partly migrated copy can have the
///   same last version.
/// - Of the candidates with that set, the newest name time wins (then the
///   later name). They differ only in the rows that `last_started` (or a
///   start that did not complete) wrote between them. A clock that moved
///   back can thus choose an older one of them, but never a partly
///   migrated copy.
///
/// `None` when a copy cannot be read or has no migration (the app never
/// makes such a copy), when no copy is a candidate, or when no candidate
/// set is in each other candidate set.
async fn way_back(copies: &[(UnixMillis, PathBuf)], last_started: Option<&str>) -> Option<usize> {
    let mut candidates: Vec<(usize, BTreeSet<i64>)> = Vec::new();
    for (index, (_, path)) in copies.iter().enumerate() {
        match facts_of(path).await {
            Ok(facts) if facts.applied.is_empty() => {
                tracing::warn!("a database copy has no migration; no copy goes");
                return None;
            }
            Ok(facts) => {
                if facts.base.as_deref() == last_started {
                    candidates.push((index, facts.applied));
                }
            }
            Err(error) => {
                tracing::warn!(error = %StepError::Sql(error), "cannot read a database copy; no copy goes");
                return None;
            }
        }
    }
    let smallest = candidates
        .iter()
        .map(|(_, applied)| applied)
        .min_by_key(|applied| applied.len())?
        .clone();
    if !candidates
        .iter()
        .all(|(_, applied)| applied.is_superset(&smallest))
    {
        tracing::warn!("the database copies have no common state; no copy goes");
        return None;
    }
    candidates
        .into_iter()
        .filter(|(_, applied)| *applied == smallest)
        .map(|(index, _)| index)
        .max_by(|left, right| copies[*left].cmp(&copies[*right]))
}

/// The [`CopyFacts`] of the copy `path`. The copy is opened read-only and
/// `immutable`: no lock, no side file.
async fn facts_of(path: &Path) -> Result<CopyFacts, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .immutable(true)
        .disable_statement_logging();
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let base = sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
        .bind(LAST_STARTED_KEY)
        .fetch_optional(&mut connection)
        .await;
    let start_id: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(COMPLETE_START_KEY)
            .fetch_optional(&mut connection)
            .await;
    let applied = sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success = 1")
        .fetch_all(&mut connection)
        .await;
    // Windows: the file must be closed before a delete.
    let closed = connection.close().await;
    let base = base?;
    let start_id = start_id?;
    let applied: Vec<i64> = applied?;
    closed?;
    Ok(CopyFacts {
        base,
        applied: applied.into_iter().collect(),
        start_id,
    })
}

/// The name of the copy of `version` made at `at`, or `None` when the
/// version is not a safe part of a file name.
pub(crate) fn copy_file_name(version: &str, at: UnixMillis) -> Option<String> {
    valid_version(version).then(|| format!("{PREFIX}{version}-{}{SUFFIX}", time_text(at)))
}

/// The target version and the time of the copy name `name`, or `None` when
/// `name` does not have the form of a complete copy.
pub(crate) fn parse_copy_name(name: &str) -> Option<(String, UnixMillis)> {
    let stem = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let (version, time) = stem.rsplit_once('-')?;
    if !valid_version(version) {
        return None;
    }
    Some((version.to_owned(), parse_time(time)?))
}

/// The side files that SQLite can make next to a database file. `VACUUM
/// INTO` makes `<partial>-journal` while it writes, and a crash, a kill or
/// a full disk can leave it.
const SIDE_SUFFIXES: [&str; 3] = ["-journal", "-wal", "-shm"];

/// [`parse_copy_name`] for the name of a partial copy or of a SQLite side
/// file of a partial copy.
fn parse_partial_name(name: &str) -> Option<(String, UnixMillis)> {
    let base = SIDE_SUFFIXES
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    parse_copy_name(base.strip_suffix(PARTIAL)?)
}

/// The partial file `partial` and each of its SQLite side files.
fn partial_files(partial: &Path) -> Vec<PathBuf> {
    let mut files = vec![partial.to_path_buf()];
    for suffix in SIDE_SUFFIXES {
        let mut name = partial.as_os_str().to_owned();
        name.push(suffix);
        files.push(PathBuf::from(name));
    }
    files
}

/// A version is safe in a file name when it is not empty, has at most
/// [`MAX_VERSION_LEN`] characters, and has only ASCII letters, digits, `.`,
/// `+` and `-`. A SemVer version has only these.
fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= MAX_VERSION_LEN
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'))
}

/// The UTC time `at` as `YYYYMMDDTHHMMSSZ` (whole seconds).
fn time_text(at: UnixMillis) -> String {
    let seconds = at.div_euclid(1000);
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// The time of `YYYYMMDDTHHMMSSZ`, in milliseconds.
fn parse_time(text: &str) -> Option<UnixMillis> {
    let bytes = text.as_bytes();
    if text.len() != TIME_LEN || bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    let (hour, minute, second) = (number(9..11)?, number(11..13)?, number(13..15)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if civil_from_days(days) != (year, month, day) {
        return None;
    }
    Some((days * 86_400 + hour * 3600 + minute * 60 + second) * 1000)
}

/// The count of days since 1970-01-01 of a date (the algorithm of Howard
/// Hinnant, "chrono-Compatible Low-Level Date Algorithms").
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a count of days since 1970-01-01 (the same algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The data directory of the database file `database`.
pub(super) fn data_dir_of(database: &Path) -> PathBuf {
    match database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// `backups/` of `data_dir`: `None` when it does not exist. A link or a
/// file at its place is an error: the code never follows it.
fn backups_of(data_dir: &Path) -> std::io::Result<Option<PathBuf>> {
    let backups = data_dir.join(BACKUPS_DIR);
    match std::fs::symlink_metadata(&backups) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(Some(backups)),
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            LINKED_BACKUPS,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The name and the path of each regular file in `backups/` (not a link,
/// not a folder). No `backups/` gives none.
fn entries(data_dir: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let Some(backups) = backups_of(data_dir)? else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&backups)? {
        let entry = entry?;
        // `file_type` does not follow a link.
        let kind = entry.file_type()?;
        if !kind.is_file() || kind.is_symlink() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str() {
            found.push((name.to_owned(), entry.path()));
        }
    }
    Ok(found)
}

/// Makes `backups/` private when it does not exist. A folder that exists
/// gets the private mode (best effort). A link or a file is an error.
fn ensure_backups_dir(backups: &Path) -> std::io::Result<()> {
    let data_dir = backups.parent().unwrap_or(backups);
    match backups_of(data_dir)? {
        Some(dir) => {
            platform::restrict_own_dir(&dir);
            Ok(())
        }
        None => match platform::create_private_dir(backups) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                backups_of(data_dir).map(|_| ())
            }
            other => other,
        },
    }
}

/// Deletes each partial copy in `backups`. Returns the count.
fn remove_partials(backups: &Path) -> std::io::Result<usize> {
    let data_dir = backups.parent().unwrap_or(backups);
    let mut removed = 0;
    for (name, path) in entries(data_dir)? {
        if parse_partial_name(&name).is_none() {
            continue;
        }
        remove_if_present(&path)?;
        removed += 1;
    }
    Ok(removed)
}

/// Deletes the file `path`. A missing file is not an error.
fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Syncs the folder `dir`, so that a rename in it stays after a power loss.
/// Windows cannot open a folder as a file: there the call does nothing, and
/// NTFS keeps the rename in its own journal.
fn sync_dir(dir: Option<&Path>) {
    if let Some(dir) = dir
        && let Ok(handle) = std::fs::File::open(dir)
    {
        let _ = handle.sync_all();
    }
}

/// The most bytes that a copy needs: the database file and its WAL file.
/// `VACUUM INTO` leaves out the free pages, so a copy is usually smaller.
fn needed_bytes(database: &Path) -> u64 {
    let mut wal = database.as_os_str().to_owned();
    wal.push("-wal");
    [database.to_path_buf(), PathBuf::from(wal)]
        .iter()
        .filter_map(|file| std::fs::metadata(file).ok())
        .map(|meta| meta.len())
        .fold(0, u64::saturating_add)
}

/// Runs `work` off the async runtime.
async fn blocking<T, F>(work: F) -> Result<T, StepError>
where
    T: Send + 'static,
    F: FnOnce() -> std::io::Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| StepError::Other(format!("the task of the copy stopped: {error}")))?
        .map_err(StepError::Io)
}

/// The failure of one step of a copy.
#[derive(Debug)]
enum StepError {
    Io(std::io::Error),
    Sql(sqlx::Error),
    Other(String),
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason())
    }
}

impl From<std::io::Error> for StepError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// The text of an I/O error with no path. An error that this file makes
/// (for example [`LINKED_BACKUPS`]) has its own text with no path; an error
/// of the system gives its kind.
pub(crate) fn io_reason(error: &std::io::Error) -> String {
    if error.raw_os_error().is_none()
        && let Some(inner) = error.get_ref()
    {
        return inner.to_string();
    }
    error.kind().to_string()
}

/// The text of a SQLite result code: the code and a fixed text.
fn sqlite_reason(code: Option<&str>) -> String {
    let Some(code) = code else {
        return "a SQLite error".to_owned();
    };
    let meaning = match code.parse::<i64>().map(|code| code & 0xff) {
        Ok(10) => " (disk I/O error)",
        Ok(11) => " (the file is damaged)",
        Ok(14) => " (cannot open the file)",
        Ok(23) => " (no access)",
        Ok(26) => " (not a database)",
        _ => "",
    };
    format!("SQLite error {code}{meaning}")
}

/// The primary result code `SQLITE_FULL`. sqlx gives the extended code,
/// whose low byte is the primary code.
const SQLITE_FULL: i64 = 13;

impl StepError {
    /// True when the disk is full.
    fn is_full(&self) -> bool {
        match self {
            Self::Io(error) => error.kind() == std::io::ErrorKind::StorageFull,
            Self::Sql(sqlx::Error::Io(error)) => error.kind() == std::io::ErrorKind::StorageFull,
            Self::Sql(sqlx::Error::Database(error)) => error.code().is_some_and(|code| {
                code.parse::<i64>()
                    .is_ok_and(|code| code & 0xff == SQLITE_FULL)
            }),
            Self::Sql(_) | Self::Other(_) => false,
        }
    }

    /// A text with no path and no room text (section 8.3). The text of an
    /// error of the system is its kind. The text of an error that this file
    /// makes is its message. A SQLite error gives its result code and a
    /// fixed text: the message of SQLite can hold the path of the file.
    fn reason(&self) -> String {
        match self {
            Self::Io(error) => io_reason(error),
            Self::Sql(sqlx::Error::Io(error)) => error.kind().to_string(),
            Self::Sql(sqlx::Error::Database(error)) => sqlite_reason(error.code().as_deref()),
            Self::Sql(_) => "a database error".to_owned(),
            Self::Other(text) => text.clone(),
        }
    }

    fn into_copy_error(self, needed: u64, backups: &Path) -> CopyError {
        let needed_mb = needed.div_ceil(1_000_000).max(1);
        let folder = crate::logging::shown_path(backups);
        tracing::debug!(error = ?self, "the step of the database copy failed");
        if self.is_full() {
            CopyError::NoSpace { needed_mb, folder }
        } else {
            CopyError::Failed {
                reason: self.reason(),
                needed_mb,
                folder,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::SqlSafeStr;
    use sqlx::migrate::{Migration, MigrationType};

    use super::*;
    use crate::clock::ManualClock;
    use crate::process::platform::{dir_link, mode_of, symlink_if_possible};
    use crate::store::{DATABASE_FILE, MIGRATOR, OpenPlan, Store};

    /// The last migration of the published release `v0.1.0` (tag `v0.1.0`).
    const V010_LAST: i64 = 20_261_229_014_739;

    /// The versions of the added test migrations. They sort after each
    /// real one.
    const ADDED_1: i64 = 99_990_101_000_001;
    const ADDED_2: i64 = 99_990_101_000_002;
    const ADDED_3: i64 = 99_990_101_000_003;
    /// A migration with a version below the last migration of `v0.1.0`: a
    /// branch that merged out of timestamp order.
    const LOW: i64 = 20_000_101_000_001;
    const DAY: i64 = 86_400_000;

    /// 29 December 2026, 10:15:30 UTC.
    fn t0() -> UnixMillis {
        (days_from_civil(2026, 12, 29) * 86_400 + 10 * 3600 + 15 * 60 + 30) * 1000
    }

    /// The migrations of `v0.1.0`.
    fn v010() -> Migrator {
        let migrations: Vec<Migration> = MIGRATOR
            .iter()
            .filter(|migration| migration.version <= V010_LAST)
            .cloned()
            .collect();
        assert_eq!(
            migrations.last().map(|migration| migration.version),
            Some(V010_LAST)
        );
        Migrator::with_migrations(migrations)
    }

    /// The migrations of `v0.1.0` and the added migrations `added`.
    fn v010_and(added: &[(i64, &'static str)]) -> Migrator {
        let mut migrations: Vec<Migration> = v010().iter().cloned().collect();
        for (version, sql) in added {
            migrations.push(Migration::new(
                *version,
                "added for a test".into(),
                MigrationType::Simple,
                sql.into_sql_str(),
                false,
            ));
        }
        Migrator::with_migrations(migrations)
    }

    /// One good added migration.
    fn one_added() -> Migrator {
        v010_and(&[(ADDED_1, "CREATE TABLE upd_one (x INTEGER);")])
    }

    struct Rig {
        dir: tempfile::TempDir,
        clock: Arc<ManualClock>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
                clock: Arc::new(ManualClock::new(t0())),
            }
        }

        fn data(&self) -> &Path {
            self.dir.path()
        }

        fn database(&self) -> PathBuf {
            self.data().join(DATABASE_FILE)
        }

        fn backups(&self) -> PathBuf {
            self.data().join(BACKUPS_DIR)
        }

        async fn open_with_hook(
            &self,
            version: &str,
            migrator: &Migrator,
            hook: Option<&CopyHook>,
        ) -> crate::error::Result<Store> {
            Store::open_with(
                &self.database(),
                self.clock.clone(),
                OpenPlan {
                    version,
                    migrator,
                    copy_hook: hook,
                },
            )
            .await
        }

        async fn open(&self, version: &str, migrator: &Migrator) -> crate::error::Result<Store> {
            self.open_with_hook(version, migrator, None).await
        }

        /// [`Rig::open`] with a clock of its own at `at`: a clock that
        /// moved back ([`ManualClock::set`] does not go back).
        async fn open_at(
            &self,
            version: &str,
            migrator: &Migrator,
            at: UnixMillis,
        ) -> crate::error::Result<Store> {
            Store::open_with(
                &self.database(),
                Arc::new(ManualClock::new(at)),
                OpenPlan {
                    version,
                    migrator,
                    copy_hook: None,
                },
            )
            .await
        }

        /// A complete start of `version`: open, `complete_start`, close.
        async fn start(&self, version: &str, migrator: &Migrator) -> Removed {
            let store = self.open(version, migrator).await.unwrap();
            let removed = store.complete_start().await.unwrap();
            store.close().await;
            removed
        }

        /// The copies by their names, with no base version.
        fn copies(&self) -> Vec<DatabaseCopy> {
            copies_by_name(self.data())
                .unwrap()
                .into_iter()
                .map(|(copy, _)| copy)
                .collect()
        }

        /// The names of each entry in `backups/`, sorted.
        fn backup_names(&self) -> Vec<String> {
            let Ok(entries) = std::fs::read_dir(self.backups()) else {
                return Vec::new();
            };
            let mut names: Vec<String> = entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }

        fn copy_path(&self, copy: &DatabaseCopy) -> PathBuf {
            self.backups()
                .join(copy_file_name(&copy.target_version, copy.made_at).unwrap())
        }
    }

    async fn write_probe(store: &Store, value: &str) {
        sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES ('probe', ?)")
            .bind(value.to_owned())
            .execute(&store.writer)
            .await
            .unwrap();
    }

    /// Opens a database file without a lock, a WAL file or a write.
    async fn read_only(path: &Path) -> SqliteConnection {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .immutable(true);
        SqliteConnection::connect_with(&options).await.unwrap()
    }

    /// The last applied migration and the probe value of a closed database
    /// file.
    async fn facts(path: &Path) -> (i64, Option<String>) {
        let mut connection = read_only(path).await;
        let last: Option<i64> =
            sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations WHERE success = 1")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        let probe: Option<String> =
            sqlx::query_scalar("SELECT value FROM app_meta WHERE key = 'probe'")
                .fetch_optional(&mut connection)
                .await
                .unwrap();
        connection.close().await.unwrap();
        (last.unwrap(), probe)
    }

    #[tokio::test]
    async fn a_new_database_gets_no_copy() {
        let rig = Rig::new();
        let store = rig.open("0.2.0", &v010()).await.unwrap();
        store.close().await;
        assert!(!rig.backups().exists());
        // The same for a database with an empty migration table.
        let other = Rig::new();
        std::fs::write(other.database(), b"").unwrap();
        let store = other.open("0.2.0", &v010()).await.unwrap();
        store.close().await;
        assert!(!other.backups().exists());
    }

    #[tokio::test]
    async fn a_change_of_the_version_with_no_migration_makes_one_copy() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        // The same version again: no copy.
        rig.start("0.1.0", &v010()).await;
        assert!(!rig.backups().exists());

        let store = rig.open("0.2.0", &v010()).await.unwrap();
        store.close().await;
        let copies = rig.copies();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].target_version, "0.2.0");
        assert_eq!(copies[0].made_at, t0());
        assert!(copies[0].bytes > 0);

        // A second start of 0.2.0 that did not complete: the copy for this
        // target exists, so no second one.
        rig.clock.advance(5_000);
        let store = rig.open("0.2.0", &v010()).await.unwrap();
        store.close().await;
        assert_eq!(rig.copies(), copies);

        // The complete start keeps the copy of the running version.
        assert_eq!(rig.start("0.2.0", &v010()).await, Removed::default());
        assert_eq!(rig.copies(), copies);
        // Then the key is 0.2.0: no copy at the next start.
        rig.start("0.2.0", &v010()).await;
        assert_eq!(rig.copies(), copies);
    }

    /// The copy comes before the migration, with the rows of the WAL file,
    /// and it is private (mode 0600 in a folder with mode 0700, or the
    /// private access control list on Windows).
    #[tokio::test]
    async fn a_copy_before_a_migration_holds_the_wal_and_is_private() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        // An open store with a row that only its WAL file holds.
        let running = rig.open("0.1.0", &v010()).await.unwrap();
        write_probe(&running, "in the wal").await;
        let mut wal = rig.database().into_os_string();
        wal.push("-wal");
        assert!(std::fs::metadata(&wal).unwrap().len() > 0);

        let updated = rig.open("0.2.0", &one_added()).await.unwrap();
        assert_eq!(updated.schema_version().await.unwrap(), ADDED_1);
        updated.close().await;
        running.close().await;

        let copies = rig.copies();
        assert_eq!(copies.len(), 1);
        let file = rig.copy_path(&copies[0]);
        assert_eq!(
            facts(&file).await,
            (V010_LAST, Some("in the wal".to_owned()))
        );
        assert_eq!(mode_of(&file).unwrap(), 0o600);
        assert_eq!(mode_of(&rig.backups()).unwrap(), 0o700);
        // Only the copy is in the folder: no partial file and no WAL file
        // of the check.
        assert_eq!(rig.backup_names(), [copy_file_name("0.2.0", t0()).unwrap()]);
    }

    /// A full disk at each step: the partial file goes, no migration runs,
    /// and the database keeps its version and its rows. The next start with
    /// space makes the copy and runs the migration.
    #[tokio::test]
    async fn a_failed_copy_runs_no_migration_and_leaves_no_file() {
        for step in [CopyStep::Created, CopyStep::Written, CopyStep::Checked] {
            let rig = Rig::new();
            let store = rig.open("0.1.0", &v010()).await.unwrap();
            write_probe(&store, "kept").await;
            store.complete_start().await.unwrap();
            store.close().await;

            let full = move |at: CopyStep| {
                if at == step {
                    Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
                } else {
                    Ok(())
                }
            };
            let error = rig
                .open_with_hook("0.2.0", &one_added(), Some(&full))
                .await
                .unwrap_err();
            let text = error.to_string();
            assert!(
                text.contains("there is not enough space")
                    && text.contains("Your data did not change"),
                "{step:?}: {text}"
            );
            assert!(text.contains(" MB in "), "{step:?}: {text}");
            assert!(matches!(error, crate::error::Error::Startup(_)), "{step:?}");
            assert!(
                rig.backup_names().is_empty(),
                "{step:?}: {:?}",
                rig.backup_names()
            );
            assert_eq!(
                facts(&rig.database()).await,
                (V010_LAST, Some("kept".to_owned())),
                "{step:?}"
            );

            let store = rig.open("0.2.0", &one_added()).await.unwrap();
            assert_eq!(store.schema_version().await.unwrap(), ADDED_1);
            store.close().await;
            assert_eq!(rig.copies().len(), 1, "{step:?}");
        }

        // Another failure: the text names the kind, not the space.
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let denied = |_: CopyStep| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        let text = rig
            .open_with_hook("0.2.0", &one_added(), Some(&denied))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            text.contains("the copy failed: permission denied"),
            "{text}"
        );
        assert!(rig.backup_names().is_empty());
    }

    /// The partial file in `backups/`.
    fn partial_in(backups: &Path) -> PathBuf {
        std::fs::read_dir(backups)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.to_string_lossy().ends_with(PARTIAL))
            .unwrap()
    }

    /// Runs `work` on the runtime of the test from the sync hook.
    fn in_hook<T>(work: impl std::future::Future<Output = T>) -> T {
        tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(work))
    }

    /// A start that must fail at the check of the copy: the error names the
    /// failure, no file is left in `backups/`, the database keeps its version
    /// and its rows, and the next start with a good copy works.
    async fn assert_check_refuses(rig: &Rig, hook: &CopyHook, expected: &str) {
        let store = rig.open("0.1.0", &v010()).await.unwrap();
        write_probe(&store, "kept").await;
        store.complete_start().await.unwrap();
        store.close().await;
        let text = rig
            .open_with_hook("0.2.0", &one_added(), Some(hook))
            .await
            .unwrap_err()
            .to_string();
        assert!(text.contains("the copy failed"), "{text}");
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("before-0.2.0"), "{text}");
        assert!(rig.backup_names().is_empty(), "{:?}", rig.backup_names());
        assert_eq!(
            facts(&rig.database()).await,
            (V010_LAST, Some("kept".to_owned()))
        );
        rig.open("0.2.0", &one_added()).await.unwrap().close().await;
        assert_eq!(rig.copies().len(), 1);
    }

    /// P1 of the review of PR #543: the check of the copy finds a damaged
    /// file. The hook writes 0xA5 over each page after page 1 of the partial
    /// file, after `VACUUM INTO`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_check_refuses_a_damaged_copy() {
        let rig = Rig::new();
        let backups = rig.backups();
        let damage = move |step: CopyStep| {
            if step == CopyStep::Written {
                let file = partial_in(&backups);
                let mut bytes = std::fs::read(&file).unwrap();
                assert!(bytes.len() > 8192, "the copy has more than two pages");
                for byte in &mut bytes[4096..] {
                    *byte = 0xA5;
                }
                std::fs::write(&file, bytes).unwrap();
            }
            Ok(())
        };
        assert_check_refuses(&rig, &damage, "SQLite error").await;
    }

    /// P1 of the review of PR #543: the check of the copy refuses a copy
    /// without the last migration of the database. The hook deletes the last
    /// migration row in the partial file through its own connection. That
    /// connection can make `-wal` and `-shm` side files of the partial name.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_check_refuses_a_copy_without_the_last_migration() {
        let rig = Rig::new();
        let backups = rig.backups();
        let cut = move |step: CopyStep| {
            if step == CopyStep::Written {
                let file = partial_in(&backups);
                in_hook(async {
                    let mut connection = SqliteConnection::connect_with(
                        &SqliteConnectOptions::new().filename(&file),
                    )
                    .await
                    .unwrap();
                    sqlx::query(
                        "DELETE FROM _sqlx_migrations WHERE version = \
                         (SELECT MAX(version) FROM _sqlx_migrations)",
                    )
                    .execute(&mut connection)
                    .await
                    .unwrap();
                    connection.close().await.unwrap();
                });
            }
            Ok(())
        };
        assert_check_refuses(&rig, &cut, "does not have the last migration").await;
    }

    /// P2-2 of the review: the failure path deletes the SQLite side files of
    /// the partial name too.
    #[tokio::test]
    async fn a_failed_copy_deletes_the_side_files_of_the_partial_file() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let backups = rig.backups();
        let full = move |step: CopyStep| {
            if step == CopyStep::Created {
                let partial = partial_in(&backups);
                for suffix in ["-journal", "-wal", "-shm"] {
                    let mut name = partial.as_os_str().to_owned();
                    name.push(suffix);
                    std::fs::write(PathBuf::from(name), b"side").unwrap();
                }
                return Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
            }
            Ok(())
        };
        assert!(
            rig.open_with_hook("0.2.0", &one_added(), Some(&full))
                .await
                .is_err()
        );
        assert!(rig.backup_names().is_empty(), "{:?}", rig.backup_names());
    }

    /// P3-6 of the review: a SQLite error that names the path of the file
    /// gives its code and a fixed text, not the path. A folder at the place
    /// of the partial file makes `VACUUM INTO` fail to open it.
    #[tokio::test]
    async fn the_text_of_a_sqlite_error_holds_no_path() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let backups = rig.backups();
        let folder = move |step: CopyStep| {
            if step == CopyStep::Created {
                let partial = partial_in(&backups);
                std::fs::remove_file(&partial).unwrap();
                std::fs::create_dir(&partial).unwrap();
            }
            Ok(())
        };
        let text = rig
            .open_with_hook("0.2.0", &one_added(), Some(&folder))
            .await
            .unwrap_err()
            .to_string();
        assert!(text.contains("the copy failed: SQLite error"), "{text}");
        assert!(!text.contains("before-0.2.0"), "{text}");
        assert!(!text.contains(PARTIAL), "{text}");
        assert_eq!(
            sqlite_reason(Some("14")),
            "SQLite error 14 (cannot open the file)"
        );
        assert_eq!(
            sqlite_reason(Some("4874")),
            "SQLite error 4874 (disk I/O error)"
        );
        assert_eq!(sqlite_reason(None), "a SQLite error");
    }

    /// Section 8.1: a failed migration row is "dirty" for the migrator. No
    /// copy, and the migrator stops the start (P2-5 of the review).
    #[tokio::test]
    async fn a_failed_migration_row_gets_no_copy() {
        let rig = Rig::new();
        let store = rig.open("0.1.0", &v010()).await.unwrap();
        store.complete_start().await.unwrap();
        sqlx::query(
            "UPDATE _sqlx_migrations SET success = 0 WHERE version = \
             (SELECT MIN(version) FROM _sqlx_migrations)",
        )
        .execute(&store.writer)
        .await
        .unwrap();
        store.close().await;
        let error = rig.open("0.2.0", &one_added()).await.unwrap_err();
        assert!(
            matches!(error, crate::error::Error::Migration(_)),
            "{error}"
        );
        assert!(!rig.backups().exists());
    }

    /// Section 8.1, each reason alone: a pending migration with the same
    /// version, and a missing key with the same version and no migration.
    #[tokio::test]
    async fn each_reason_of_section_8_1_alone_makes_a_copy() {
        let pending = Rig::new();
        pending.start("0.2.0", &v010()).await;
        pending.start("0.2.0", &v010()).await;
        assert!(!pending.backups().exists());
        pending
            .open("0.2.0", &one_added())
            .await
            .unwrap()
            .close()
            .await;
        assert_eq!(pending.copies().len(), 1);

        let missing = Rig::new();
        missing.open("0.2.0", &v010()).await.unwrap().close().await;
        assert!(!missing.backups().exists(), "a new database");
        missing.open("0.2.0", &v010()).await.unwrap().close().await;
        assert_eq!(missing.copies().len(), 1, "no key: a copy");
    }

    /// Section 8.2: a version that is not a safe part of a file name fails
    /// the copy, and no migration runs.
    #[tokio::test]
    async fn a_version_that_is_not_a_file_name_fails_the_copy() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let text = rig
            .open("../0.2.0", &one_added())
            .await
            .unwrap_err()
            .to_string();
        assert!(text.contains("not a valid file name"), "{text}");
        assert_eq!(facts(&rig.database()).await.0, V010_LAST);
        assert!(rig.backup_names().is_empty());
    }

    /// Section 8.1: migration 1 of 2 passes and migration 2 fails. The second
    /// start makes no second copy, and the first copy still opens with the
    /// migrator of the earlier version. The database itself does not.
    #[tokio::test]
    async fn after_migration_1_of_2_failed_the_second_start_keeps_the_first_copy() {
        let rig = Rig::new();
        let store = rig.open("0.1.0", &v010()).await.unwrap();
        write_probe(&store, "before the update").await;
        store.complete_start().await.unwrap();
        store.close().await;

        let broken = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_one (x INTEGER);"),
        ]);
        let first = rig.open("0.2.0", &broken).await.unwrap_err();
        assert!(
            matches!(first, crate::error::Error::Migration(_)),
            "{first}"
        );
        assert_eq!(facts(&rig.database()).await.0, ADDED_1);
        let copies = rig.copies();
        assert_eq!(copies.len(), 1);

        rig.clock.advance(60_000);
        let second = rig.open("0.2.0", &broken).await.unwrap_err();
        assert!(
            matches!(second, crate::error::Error::Migration(_)),
            "{second}"
        );
        assert_eq!(rig.copies(), copies, "no second copy");
        assert_eq!(rig.backup_names().len(), 1);

        // Going back (section 8.4): the copy in the place of the database.
        let back = Rig::new();
        std::fs::copy(rig.copy_path(&copies[0]), back.database()).unwrap();
        let store = back.open("0.1.0", &v010()).await.unwrap();
        assert_eq!(store.schema_version().await.unwrap(), V010_LAST);
        store.close().await;
        assert_eq!(
            facts(&back.database()).await,
            (V010_LAST, Some("before the update".to_owned()))
        );

        // The updated database does not open with the earlier version, and
        // that start changes no copy.
        let refused = rig.open("0.1.0", &v010()).await.unwrap_err();
        assert!(
            refused.to_string().contains(&ADDED_1.to_string()),
            "{refused}"
        );
        assert_eq!(rig.copies(), copies);
    }

    /// The acceptance case of issue U2: the database of the migrations of
    /// `v0.1.0` with rows of a room, and a binary with one added migration.
    #[tokio::test]
    async fn the_database_of_v0_1_0_and_one_added_migration() {
        let rig = Rig::new();
        let store = rig.open("0.1.0", &v010()).await.unwrap();
        // The hub writer of this binary writes the columns of later
        // migrations, and no code outside `store/hub.rs` writes a hub table:
        // the probe row stands for the data.
        write_probe(&store, "the data of 0.1.0").await;
        // `v0.1.0` does not know the key: as each start after `v0.1.0`.
        store.close().await;

        let store = rig.open("0.2.0", &one_added()).await.unwrap();
        assert_eq!(store.schema_version().await.unwrap(), ADDED_1);
        store.complete_start().await.unwrap();
        store.close().await;

        let copies = rig.copies();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].target_version, "0.2.0");
        assert_eq!(
            facts(&rig.copy_path(&copies[0])).await,
            (V010_LAST, Some("the data of 0.1.0".to_owned()))
        );
        let mut connection = read_only(&rig.copy_path(&copies[0])).await;
        let added: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_schema WHERE name = 'upd_one'")
                .fetch_one(&mut connection)
                .await
                .unwrap();
        assert_eq!(added, 0, "the copy is from before the migration");
        connection.close().await.unwrap();

        let back = Rig::new();
        std::fs::copy(rig.copy_path(&copies[0]), back.database()).unwrap();
        back.open("0.1.0", &v010()).await.unwrap().close().await;
    }

    /// A database of a newer version of the app: no copy, no delete of an
    /// older copy or a partial copy, and no change of the database file.
    #[tokio::test]
    async fn a_database_of_a_newer_version_gets_no_copy_and_no_change() {
        let rig = Rig::new();
        rig.start("0.3.0", &one_added()).await;
        std::fs::create_dir(rig.backups()).unwrap();
        let older = copy_file_name("0.2.0", t0() - 1000).unwrap();
        let partial = format!("{}{PARTIAL}", copy_file_name("0.3.0", t0() - 500).unwrap());
        std::fs::write(rig.backups().join(&older), b"x").unwrap();
        std::fs::write(rig.backups().join(&partial), b"x").unwrap();
        let names = rig.backup_names();
        let before = std::fs::read(rig.database()).unwrap();

        let error = rig.open("0.2.0", &v010()).await.unwrap_err();
        assert!(
            matches!(error, crate::error::Error::Migration(_)),
            "{error}"
        );
        assert!(error.to_string().contains(&ADDED_1.to_string()), "{error}");
        assert_eq!(rig.backup_names(), names);
        assert_eq!(std::fs::read(rig.database()).unwrap(), before);

        // A changed migration and a failed migration are refused the same way.
        let changed = v010_and(&[(ADDED_1, "CREATE TABLE upd_one (y INTEGER);")]);
        assert!(rig.open("0.3.0", &changed).await.is_err());
        assert_eq!(rig.backup_names(), names);
        assert_eq!(std::fs::read(rig.database()).unwrap(), before);
    }

    #[tokio::test]
    async fn older_copies_stay_until_a_complete_start() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        rig.open("0.2.0", &v010()).await.unwrap().close().await;
        rig.clock.advance(1_000);
        rig.open("0.3.0", &v010()).await.unwrap().close().await;
        // A partial copy of a start that stopped in the middle, with the
        // side files that SQLite can leave.
        let partial = format!("{}{PARTIAL}", copy_file_name("0.3.0", t0()).unwrap());
        for suffix in ["", "-journal", "-wal", "-shm"] {
            std::fs::write(rig.backups().join(format!("{partial}{suffix}")), b"half").unwrap();
        }
        let versions = |copies: Vec<DatabaseCopy>| {
            copies
                .into_iter()
                .map(|copy| copy.target_version)
                .collect::<Vec<_>>()
        };
        assert_eq!(versions(rig.copies()), ["0.3.0", "0.2.0"], "newest first");

        // Both copies hold the state of the last complete start (0.1.0) with
        // the same migrations. The way back is the newer one.
        let removed = rig.start("0.3.0", &v010()).await;
        assert_eq!(
            removed,
            Removed {
                older: 1,
                expired: 0,
                partial: 4
            }
        );
        assert_eq!(versions(rig.copies()), ["0.3.0"]);
        assert_eq!(rig.backup_names().len(), 1);
    }

    /// The case of the review of PR #543 (P2-4): 0.1.0 starts completely;
    /// 0.2.0 makes copy A and fails after migration 1 of 2; the fix release
    /// 0.2.1 makes copy B and starts completely. A holds the state of 0.1.0,
    /// the last version that ran. B holds migration 1 of 0.2.0: no version
    /// that ran can open it. So A stays and B goes. A later complete start
    /// of 0.2.1 keeps A. The next version makes A old.
    #[tokio::test]
    async fn a_start_that_never_completed_does_not_delete_the_way_back() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let broken = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_one (x INTEGER);"),
        ]);
        assert!(rig.open("0.2.0", &broken).await.is_err());
        let a = rig.copies();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].target_version, "0.2.0");

        rig.clock.advance(60_000);
        let fixed = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_3, "CREATE TABLE upd_three (x INTEGER);"),
        ]);
        let store = rig.open("0.2.1", &fixed).await.unwrap();
        assert_eq!(rig.copies().len(), 2, "copy B for 0.2.1");
        let removed = store.complete_start().await.unwrap();
        store.close().await;
        assert_eq!(removed.older, 1);
        assert_eq!(rig.copies(), a, "A stays, B goes");

        // A is the way back to 0.1.0.
        let back = Rig::new();
        std::fs::copy(rig.copy_path(&a[0]), back.database()).unwrap();
        back.open("0.1.0", &v010()).await.unwrap().close().await;

        // A second complete start of 0.2.1 keeps A.
        assert_eq!(rig.start("0.2.1", &fixed).await, Removed::default());
        assert_eq!(rig.copies(), a);

        // The next version: its copy holds the state of 0.2.1, so A goes.
        rig.clock.advance(60_000);
        assert_eq!(rig.start("0.3.0", &fixed).await.older, 1);
        let left = rig.copies();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].target_version, "0.3.0");
    }

    /// Rule 3 of `remove_after_start`: when no copy has the base of the last
    /// complete start, no copy goes. Two copies with another base stay. The
    /// key of the database is set by hand to a version whose copy is gone.
    #[tokio::test]
    async fn with_no_way_back_no_other_copy_goes() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        rig.open("0.2.0", &v010()).await.unwrap().close().await;
        rig.clock.advance(60_000);
        rig.open("0.2.1", &v010()).await.unwrap().close().await;
        let two = rig.copies();
        assert_eq!(two.len(), 2);
        rig.clock.advance(60_000);
        let store = rig.open("0.3.0", &v010()).await.unwrap();
        store
            .set_setting_text(LAST_STARTED_KEY, "0.1.5")
            .await
            .unwrap();
        let c = rig
            .copies()
            .into_iter()
            .find(|copy| copy.target_version == "0.3.0")
            .unwrap();
        std::fs::remove_file(rig.copy_path(&c)).unwrap();
        assert_eq!(store.complete_start().await.unwrap(), Removed::default());
        store.close().await;
        assert_eq!(rig.copies(), two);
    }

    /// P1-A of the second review of PR #543: 0.2.0 runs; 0.3.0 makes copy A
    /// and its start does not complete; the user goes back to 0.2.0, which
    /// writes new rows; 0.3.1 makes copy B with those rows. A and B have the
    /// same migrations, so B, the newer one, is the way back.
    #[tokio::test]
    async fn a_version_that_ran_again_keeps_its_newer_copy() {
        let rig = Rig::new();
        rig.start("0.2.0", &v010()).await;
        rig.open("0.3.0", &v010()).await.unwrap().close().await;
        assert_eq!(rig.copies().len(), 1, "copy A");
        rig.clock.advance(DAY);
        let store = rig.open("0.2.0", &v010()).await.unwrap();
        write_probe(&store, "written by 0.2.0 after going back").await;
        assert_eq!(store.complete_start().await.unwrap(), Removed::default());
        store.close().await;
        rig.clock.advance(DAY);
        assert_eq!(rig.start("0.3.1", &one_added()).await.older, 1);
        let left = rig.copies();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].target_version, "0.3.1");
        assert_eq!(
            facts(&rig.copy_path(&left[0])).await,
            (
                V010_LAST,
                Some("written by 0.2.0 after going back".to_owned())
            )
        );
    }

    /// P2-C of the second review: the clock moved back between the failed
    /// start and the fix release, so copy B has the earlier name time. B
    /// has migration 1 of 0.2.0, so it is never the way back.
    #[tokio::test]
    async fn a_clock_that_moved_back_does_not_choose_a_partly_migrated_copy() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let broken = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_one (x INTEGER);"),
        ]);
        assert!(rig.open("0.2.0", &broken).await.is_err());
        let a = rig.copies();
        let fixed = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_3, "CREATE TABLE upd_three (x INTEGER);"),
        ]);
        let store = rig
            .open_at("0.2.1", &fixed, t0() - 3_600_000)
            .await
            .unwrap();
        assert_eq!(rig.copies().len(), 2);
        assert_eq!(store.complete_start().await.unwrap().older, 1);
        store.close().await;
        assert_eq!(rig.copies(), a, "A stays");
    }

    /// The way back after a downgrade: 0.2.0 migrates; the user moves copy A
    /// back and runs 0.1.0, which writes new rows; 0.2.0 again makes copy C
    /// with those rows and keeps it.
    #[tokio::test]
    async fn a_downgrade_then_the_upgrade_again_keeps_the_new_rows() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        rig.start("0.2.0", &one_added()).await;
        let a = rig.copies();
        assert_eq!(a.len(), 1);
        // The steps of section 8.4: delete the side files, move the copy.
        for suffix in ["-wal", "-shm"] {
            let mut name = rig.database().into_os_string();
            name.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(name));
        }
        std::fs::rename(rig.copy_path(&a[0]), rig.database()).unwrap();
        rig.clock.advance(DAY);
        let store = rig.open("0.1.0", &v010()).await.unwrap();
        write_probe(&store, "written by 0.1.0 after going back").await;
        store.complete_start().await.unwrap();
        store.close().await;
        assert!(rig.copies().is_empty(), "0.1.0 needs no copy");
        rig.clock.advance(DAY);
        rig.start("0.2.0", &one_added()).await;
        let left = rig.copies();
        assert_eq!(left.len(), 1);
        assert_eq!(
            facts(&rig.copy_path(&left[0])).await,
            (
                V010_LAST,
                Some("written by 0.1.0 after going back".to_owned())
            )
        );
    }

    /// Two failed versions in a row, with a migration that merged out of
    /// timestamp order: each copy has the same last migration version, so
    /// only the count of the applied migrations shows that B and C are
    /// partly migrated. A stays.
    #[tokio::test]
    async fn two_failed_versions_in_a_row_keep_the_first_copy() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let failing = v010_and(&[
            (LOW, "CREATE TABLE upd_low (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_low (x INTEGER);"),
        ]);
        assert!(rig.open("0.2.0", &failing).await.is_err());
        let a = rig.copies();
        assert_eq!(a.len(), 1);
        rig.clock.advance(60_000);
        assert!(rig.open("0.2.1", &failing).await.is_err());
        rig.clock.advance(60_000);
        let fixed = v010_and(&[
            (LOW, "CREATE TABLE upd_low (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_two (x INTEGER);"),
        ]);
        let store = rig.open("0.2.2", &fixed).await.unwrap();
        let three = rig.copies();
        assert_eq!(three.len(), 3);
        for copy in &three {
            assert_eq!(facts(&rig.copy_path(copy)).await.0, V010_LAST);
        }
        assert_eq!(store.complete_start().await.unwrap().older, 2);
        store.close().await;
        assert_eq!(rig.copies(), a);
        let back = Rig::new();
        std::fs::copy(rig.copy_path(&a[0]), back.database()).unwrap();
        back.open("0.1.0", &v010()).await.unwrap().close().await;
    }

    /// Rule 3 deletes nothing when no candidate set is in each other one.
    /// The way there needs a restore by hand: 0.2.0 fails after migration
    /// 1 (copy A), 0.2.1 fails again (copy B, with migration 1); the user
    /// puts copy A back; 0.2.2 fails after migration 2 (copy C); 0.2.3
    /// makes copy D (with migration 2). The user deletes A and C. B and D
    /// have no common state, so both stay.
    #[tokio::test]
    async fn copies_with_no_common_state_all_stay() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let one_then_fail = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_one (x INTEGER);"),
        ]);
        assert!(rig.open("0.2.0", &one_then_fail).await.is_err());
        let a = rig.copies().remove(0);
        rig.clock.advance(60_000);
        assert!(rig.open("0.2.1", &one_then_fail).await.is_err());
        for suffix in ["-wal", "-shm"] {
            let mut name = rig.database().into_os_string();
            name.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(name));
        }
        std::fs::copy(rig.copy_path(&a), rig.database()).unwrap();
        rig.clock.advance(60_000);
        let two_then_fail = v010_and(&[
            (ADDED_2, "CREATE TABLE upd_two (x INTEGER);"),
            (ADDED_3, "CREATE TABLE upd_two (x INTEGER);"),
        ]);
        assert!(rig.open("0.2.2", &two_then_fail).await.is_err());
        rig.clock.advance(60_000);
        let two_and_three = v010_and(&[
            (ADDED_2, "CREATE TABLE upd_two (x INTEGER);"),
            (ADDED_3, "CREATE TABLE upd_three (x INTEGER);"),
        ]);
        let store = rig.open("0.2.3", &two_and_three).await.unwrap();
        for copy in rig.copies() {
            if copy.target_version == "0.2.0" || copy.target_version == "0.2.2" {
                std::fs::remove_file(rig.copy_path(&copy)).unwrap();
            }
        }
        let two = rig.copies();
        assert_eq!(two.len(), 2);
        assert_eq!(store.complete_start().await.unwrap(), Removed::default());
        store.close().await;
        assert_eq!(rig.copies(), two);
    }

    /// P2-H of the third review (probe N1): 0.2.0 runs; 0.3.0 makes copy A
    /// and its start does not complete, with no migration; the user goes
    /// back to 0.2.0, which writes new rows; the same 0.3.0 again. The count
    /// value of the complete start in A is not the value of the database, so 0.3.0
    /// makes a second copy with those rows, and the keep rule deletes A.
    #[tokio::test]
    async fn the_same_version_again_after_going_back_makes_a_new_copy() {
        let rig = Rig::new();
        rig.start("0.2.0", &v010()).await;
        rig.open("0.3.0", &v010()).await.unwrap().close().await;
        assert_eq!(rig.copies().len(), 1, "copy A");
        rig.clock.advance(DAY);
        let store = rig.open("0.2.0", &v010()).await.unwrap();
        write_probe(&store, "written by 0.2.0 after going back").await;
        store.complete_start().await.unwrap();
        store.close().await;
        rig.clock.advance(DAY);
        let store = rig.open("0.3.0", &v010()).await.unwrap();
        assert_eq!(rig.copies().len(), 2, "a second copy for 0.3.0");
        assert_eq!(store.complete_start().await.unwrap().older, 1);
        store.close().await;
        let left = rig.copies();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].target_version, "0.3.0");
        assert_eq!(
            facts(&rig.copy_path(&left[0])).await,
            (
                V010_LAST,
                Some("written by 0.2.0 after going back".to_owned())
            )
        );
    }

    /// P2-H with `v0.1.0` as the old version, which writes no key and no
    /// count. 0.2.0 fails at its first migration (SQLite rolls it back), so
    /// the database has the same migrations as copy A. The app cannot know
    /// if `v0.1.0` ran after A, so the same 0.2.0 makes a second copy. The
    /// clock did not move: the second copy gets a name time one second
    /// later, and the keep rule keeps it.
    #[tokio::test]
    async fn after_v0_1_0_the_same_version_again_makes_a_new_copy() {
        let rig = Rig::new();
        rig.open("0.1.0", &v010()).await.unwrap().close().await;
        let fails_at_once = v010_and(&[(ADDED_1, "CREATE TABLE app_meta (x INTEGER);")]);
        assert!(rig.open("0.2.0", &fails_at_once).await.is_err());
        assert_eq!(rig.copies().len(), 1, "copy A");
        // `v0.1.0` again: it writes rows, makes no copy and writes no key.
        // A plain connection stands for it.
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(rig.database()))
                .await
                .unwrap();
        sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES ('probe', ?)")
            .bind("written by 0.1.0 after going back")
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        let store = rig.open("0.2.0", &one_added()).await.unwrap();
        let two = rig.copies();
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].made_at, two[1].made_at + 1000);
        assert_eq!(store.complete_start().await.unwrap().older, 1);
        store.close().await;
        let left = rig.copies();
        assert_eq!(left, two[..1]);
        assert_eq!(
            facts(&rig.copy_path(&left[0])).await,
            (
                V010_LAST,
                Some("written by 0.1.0 after going back".to_owned())
            )
        );
    }

    /// Section 8.1: after `v0.1.0`, a second start after migration 1 of 2
    /// failed makes no second copy. The database has more migrations than
    /// copy A, so `v0.1.0` did not run after A.
    #[tokio::test]
    async fn after_v0_1_0_a_partly_migrated_database_gets_no_second_copy() {
        let rig = Rig::new();
        rig.open("0.1.0", &v010()).await.unwrap().close().await;
        let broken = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_2, "CREATE TABLE upd_one (x INTEGER);"),
        ]);
        assert!(rig.open("0.2.0", &broken).await.is_err());
        rig.clock.advance(60_000);
        assert!(rig.open("0.2.0", &broken).await.is_err());
        assert_eq!(rig.copies().len(), 1);
    }

    /// Writes a probe row as `v0.1.0` would: a plain connection, no copy,
    /// no key.
    async fn write_as_v0_1_0(rig: &Rig, value: &str) {
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(rig.database()))
                .await
                .unwrap();
        sqlx::query("INSERT OR REPLACE INTO app_meta (key, value) VALUES ('probe', ?)")
            .bind(value.to_owned())
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
    }

    /// The steps of section 8.4: delete the side files of the database,
    /// then move `from` to its place.
    fn restore(rig: &Rig, from: &Path) {
        for suffix in ["-wal", "-shm"] {
            let mut name = rig.database().into_os_string();
            name.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(name));
        }
        std::fs::rename(from, rig.database()).unwrap();
    }

    /// P2-M of the fourth review: after `v0.1.0`, five starts of the same
    /// new version that fail at their first migration make one copy. Each
    /// new copy has the same bytes as the copy before it, so it is deleted
    /// before its rename. After a change by `v0.1.0`, the bytes differ, and
    /// a second copy stays.
    #[tokio::test]
    async fn failed_starts_after_v0_1_0_with_no_change_add_no_copy() {
        let rig = Rig::new();
        rig.open("0.1.0", &v010()).await.unwrap().close().await;
        let fails_at_once = v010_and(&[(ADDED_1, "CREATE TABLE app_meta (x INTEGER);")]);
        for _ in 0..5 {
            rig.clock.advance(60_000);
            assert!(rig.open("0.2.0", &fails_at_once).await.is_err());
        }
        assert_eq!(rig.copies().len(), 1);
        assert_eq!(rig.backup_names().len(), 1, "no partial file stays");
        write_as_v0_1_0(&rig, "a change").await;
        rig.clock.advance(60_000);
        assert!(rig.open("0.2.0", &fails_at_once).await.is_err());
        let two = rig.copies();
        assert_eq!(two.len(), 2);
        assert_eq!(
            facts(&rig.copy_path(&two[0])).await,
            (V010_LAST, Some("a change".to_owned()))
        );
    }

    /// When the new copy has the same bytes as the old one and its partial
    /// file cannot be deleted, the start goes on: a good copy for the target
    /// exists. A folder at the place of the `-wal` side file makes the
    /// delete fail on each system.
    #[tokio::test]
    async fn a_same_bytes_copy_that_cannot_be_deleted_does_not_stop_the_start() {
        let rig = Rig::new();
        rig.open("0.1.0", &v010()).await.unwrap().close().await;
        let fails_at_once = v010_and(&[(ADDED_1, "CREATE TABLE app_meta (x INTEGER);")]);
        rig.clock.advance(60_000);
        assert!(rig.open("0.2.0", &fails_at_once).await.is_err());
        let first = rig.copies();
        let backups = rig.backups();
        let block = move |step: CopyStep| {
            if step == CopyStep::Checked {
                let mut name = partial_in(&backups).into_os_string();
                name.push("-wal");
                std::fs::create_dir(PathBuf::from(name)).unwrap();
            }
            Ok(())
        };
        rig.clock.advance(60_000);
        let store = rig
            .open_with_hook("0.2.0", &one_added(), Some(&block))
            .await
            .unwrap();
        assert_eq!(store.schema_version().await.unwrap(), ADDED_1);
        store.close().await;
        assert_eq!(rig.copies(), first);
    }

    /// P2-O of the fourth review: the start compares the database with the
    /// newest copy for the version, not the oldest one.
    #[tokio::test]
    async fn repeated_failed_starts_after_two_copies_add_no_copy() {
        let rig = Rig::new();
        rig.start("0.2.0", &v010()).await;
        rig.clock.advance(60_000);
        rig.open("0.3.0", &v010()).await.unwrap().close().await;
        rig.clock.advance(60_000);
        rig.start("0.2.0", &v010()).await;
        let fails_at_once = v010_and(&[(ADDED_1, "CREATE TABLE app_meta (x INTEGER);")]);
        for _ in 0..3 {
            rig.clock.advance(60_000);
            assert!(rig.open("0.3.0", &fails_at_once).await.is_err());
        }
        assert_eq!(rig.copies().len(), 2);
    }

    /// P2-O of the fourth review: a copy with the value of a complete start
    /// and a database with none give a new copy. `v0.1.0`, then 0.2.0 (its
    /// copy A has no value); 0.3.0 fails (copy T1 has the value of 0.2.0);
    /// the user moves A back, and `v0.1.0` writes rows; 0.3.0 again.
    #[tokio::test]
    async fn a_value_on_one_side_only_gives_a_new_copy() {
        let rig = Rig::new();
        rig.open("0.1.0", &v010()).await.unwrap().close().await;
        rig.clock.advance(60_000);
        rig.start("0.2.0", &one_added()).await;
        let a = rig.copies().remove(0);
        let fails = v010_and(&[
            (ADDED_1, "CREATE TABLE upd_one (x INTEGER);"),
            (ADDED_2, "CREATE TABLE app_meta (x INTEGER);"),
        ]);
        rig.clock.advance(60_000);
        assert!(rig.open("0.3.0", &fails).await.is_err());
        restore(&rig, &rig.copy_path(&a));
        write_as_v0_1_0(&rig, "written by 0.1.0 after going back").await;
        rig.clock.advance(60_000);
        assert!(rig.open("0.3.0", &fails).await.is_err());
        let copies = rig.copies();
        assert_eq!(copies.len(), 2);
        assert!(copies.iter().all(|copy| copy.target_version == "0.3.0"));
        assert_eq!(
            facts(&rig.copy_path(&copies[0])).await,
            (
                V010_LAST,
                Some("written by 0.1.0 after going back".to_owned())
            )
        );
    }

    /// P3-P of the fourth review: after the restore of the older of two
    /// copies, a count of complete starts could be equal again. A random
    /// value of each complete start is not.
    #[tokio::test]
    async fn a_restore_of_an_older_copy_then_a_complete_start_gives_a_new_copy() {
        let rig = Rig::new();
        rig.start("0.2.0", &v010()).await;
        let fails_at_once = v010_and(&[(ADDED_1, "CREATE TABLE app_meta (x INTEGER);")]);
        rig.clock.advance(60_000);
        assert!(rig.open("0.3.0", &fails_at_once).await.is_err());
        let t1 = rig.copies().remove(0);
        rig.clock.advance(60_000);
        rig.start("0.2.0", &v010()).await;
        rig.clock.advance(60_000);
        assert!(rig.open("0.3.0", &fails_at_once).await.is_err());
        assert_eq!(rig.copies().len(), 2, "T1 and T2");
        restore(&rig, &rig.copy_path(&t1));
        rig.clock.advance(60_000);
        let store = rig.open("0.2.0", &v010()).await.unwrap();
        write_probe(&store, "written after the restore").await;
        store.complete_start().await.unwrap();
        store.close().await;
        rig.clock.advance(60_000);
        assert!(rig.open("0.3.0", &fails_at_once).await.is_err());
        let copies = rig.copies();
        assert_eq!(copies.len(), 2, "T2 and T3");
        assert_eq!(
            facts(&rig.copy_path(&copies[0])).await,
            (V010_LAST, Some("written after the restore".to_owned()))
        );
    }

    /// P2-I of the third review: the first upgrade path of each user of
    /// `v0.1.0`. The copy of `v0.1.0` has no base. At 0.3.0 it is not a
    /// candidate, so the copy with the data of 0.2.0 stays.
    #[tokio::test]
    async fn the_upgrade_path_from_v0_1_0() {
        let rig = Rig::new();
        let store = rig.open("0.1.0", &v010()).await.unwrap();
        write_probe(&store, "the data of 0.1.0").await;
        store.close().await;
        rig.clock.advance(DAY);
        rig.start("0.2.0", &one_added()).await;
        let store = rig.open("0.2.0", &one_added()).await.unwrap();
        write_probe(&store, "the data of 0.2.0").await;
        store.close().await;
        rig.clock.advance(DAY);
        rig.start("0.3.0", &one_added()).await;
        let left = rig.copies();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].target_version, "0.3.0");
        assert_eq!(
            facts(&rig.copy_path(&left[0])).await,
            (ADDED_1, Some("the data of 0.2.0".to_owned()))
        );
    }

    /// P3-J of the third review: a file put in `backups/` by hand, with the
    /// old base and no migration row, stops the keep rule. The app never
    /// makes such a copy.
    #[tokio::test]
    async fn a_copy_with_no_migration_stops_the_keep_rule() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        rig.open("0.2.0", &v010()).await.unwrap().close().await;
        let a = rig.copies().remove(0);
        let hand = rig
            .backups()
            .join(copy_file_name("0.1.5", t0() - 1000).unwrap());
        std::fs::copy(rig.copy_path(&a), &hand).unwrap();
        let mut connection =
            SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(&hand))
                .await
                .unwrap();
        sqlx::query("DELETE FROM _sqlx_migrations")
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        rig.clock.advance(60_000);
        let store = rig.open("0.2.1", &v010()).await.unwrap();
        let three = rig.copies();
        assert_eq!(three.len(), 3);
        assert_eq!(store.complete_start().await.unwrap(), Removed::default());
        store.close().await;
        assert_eq!(rig.copies(), three);
    }

    /// P2-B of the second review: when the facts of one copy cannot be
    /// read, rule 3 deletes nothing at this start.
    #[tokio::test]
    async fn an_unreadable_copy_stops_the_keep_rule() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        rig.open("0.2.0", &v010()).await.unwrap().close().await;
        let damaged = copy_file_name("0.1.5", t0() - 1000).unwrap();
        std::fs::write(rig.backups().join(&damaged), b"not a database").unwrap();
        rig.clock.advance(60_000);
        let store = rig.open("0.2.1", &v010()).await.unwrap();
        let three = rig.copies();
        assert_eq!(three.len(), 3);
        assert_eq!(store.complete_start().await.unwrap(), Removed::default());
        store.close().await;
        assert_eq!(rig.copies(), three);
    }

    /// Issue #574: `list_copies` gives the base version of each copy: the
    /// version that last started completely in it, which opens it. A copy of
    /// a database of `v0.1.0` (no key) and a copy that cannot be read have
    /// none, and the list does not fail. The read changes no copy and makes
    /// no side file.
    #[tokio::test]
    async fn the_list_gives_the_base_version_of_each_copy() {
        let rig = Rig::new();
        // `v0.1.0` writes no key, so the copy for 0.2.0 has no base.
        rig.open("0.1.0", &v010()).await.unwrap().close().await;
        rig.clock.advance(DAY);
        rig.start("0.2.0", &v010()).await;
        // 0.2.0 started completely, so the copy for 0.3.0 has the base 0.2.0.
        rig.clock.advance(DAY);
        rig.open("0.3.0", &v010()).await.unwrap().close().await;
        let damaged = rig
            .backups()
            .join(copy_file_name("0.1.5", t0() - 1000).unwrap());
        std::fs::write(&damaged, b"not a database").unwrap();

        let stamp = || {
            rig.backup_names()
                .into_iter()
                .map(|name| {
                    let meta = std::fs::metadata(rig.backups().join(&name)).unwrap();
                    (name, meta.len(), meta.modified().unwrap())
                })
                .collect::<Vec<_>>()
        };
        let before = stamp();
        let listed = list_copies(rig.data()).await.unwrap();
        let shown: Vec<(&str, Option<&str>)> = listed
            .iter()
            .map(|copy| (copy.target_version.as_str(), copy.base_version.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [("0.3.0", Some("0.2.0")), ("0.2.0", None), ("0.1.5", None)]
        );
        // The same copies as the names give, with the base version added.
        let by_name: Vec<DatabaseCopy> = listed
            .iter()
            .map(|copy| DatabaseCopy {
                base_version: None,
                ..copy.clone()
            })
            .collect();
        assert_eq!(by_name, rig.copies());
        assert_eq!(stamp(), before, "the list changed a file in backups/");
        assert_eq!(std::fs::read(&damaged).unwrap(), b"not a database");
    }

    #[tokio::test]
    async fn the_copy_of_the_running_version_goes_after_30_days() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        rig.start("0.2.0", &v010()).await;
        assert_eq!(rig.copies().len(), 1);
        rig.clock.set(t0() + KEEP_MILLIS - 1000);
        assert_eq!(rig.start("0.2.0", &v010()).await, Removed::default());
        assert_eq!(rig.copies().len(), 1);
        rig.clock.set(t0() + KEEP_MILLIS);
        assert_eq!(rig.start("0.2.0", &v010()).await.expired, 1);
        assert!(rig.copies().is_empty());
    }

    /// A partial copy of a start that stopped (a crash or a kill) is not a
    /// copy: the next start makes the copy and deletes the partial file.
    #[tokio::test]
    async fn a_partial_copy_is_not_a_copy_and_the_next_copy_deletes_it() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        std::fs::create_dir(rig.backups()).unwrap();
        let partial = format!("{}{PARTIAL}", copy_file_name("0.2.0", t0() - 9000).unwrap());
        std::fs::write(
            rig.backups().join(&partial),
            b"SQLite format 3\0 and then nothing",
        )
        .unwrap();
        std::fs::write(rig.backups().join(format!("{partial}-journal")), b"journal").unwrap();
        assert!(rig.copies().is_empty());

        rig.open("0.2.0", &v010()).await.unwrap().close().await;
        assert_eq!(rig.backup_names(), [copy_file_name("0.2.0", t0()).unwrap()]);
    }

    #[test]
    fn copy_names_round_trip_and_other_names_are_not_copies() {
        let name = copy_file_name("0.2.0-rc.1", t0()).unwrap();
        assert_eq!(name, "before-0.2.0-rc.1-20261229T101530Z.db");
        assert_eq!(
            parse_copy_name(&name),
            Some(("0.2.0-rc.1".to_owned(), t0()))
        );
        assert_eq!(
            parse_partial_name(&format!("{name}.partial")),
            Some(("0.2.0-rc.1".to_owned(), t0()))
        );
        assert_eq!(parse_copy_name(&format!("{name}.partial")), None);
        // The milliseconds are not in the name.
        assert_eq!(
            copy_file_name("1.0.0", t0() + 999),
            copy_file_name("1.0.0", t0())
        );
        assert_eq!(
            parse_copy_name("before-1.0.0+build.5-19700101T000000Z.db"),
            Some(("1.0.0+build.5".to_owned(), 0))
        );
        for bad in [
            "before-0.2.0.db",
            "before--20261229T101530Z.db",
            "before-0.2.0-20261329T101530Z.db",
            "before-0.2.0-20260230T101530Z.db",
            "before-0.2.0-20261229T241530Z.db",
            "before-0.2.0-20261229 101530Z.db",
            "before-0.2.0-20261229T101530Z.sqlite",
            "after-0.2.0-20261229T101530Z.db",
            "before-0.2.0_x-20261229T101530Z.db",
            "before-0.2.0-+0261229T101530Z.db",
            "ai-chatrooms.db",
        ] {
            assert_eq!(parse_copy_name(bad), None, "{bad}");
        }
        for version in ["", "../x", "a/b", "a\\b", "1.0 0", &"9".repeat(65)] {
            assert_eq!(copy_file_name(version, t0()), None, "{version}");
        }
        for at in [0, t0(), days_from_civil(2400, 2, 29) * 86_400_000] {
            let text = time_text(at);
            assert_eq!(parse_time(&text), Some(at - at.rem_euclid(1000)), "{text}");
        }
    }

    /// The list and the delete see only regular files with the name form of
    /// a copy in `backups/`, and follow no link.
    #[tokio::test]
    async fn list_and_delete_touch_only_copies_and_follow_no_link() {
        let rig = Rig::new();
        let outside = tempfile::tempdir().unwrap();
        let backups = rig.backups();
        std::fs::create_dir(&backups).unwrap();
        let copy = copy_file_name("0.2.0", t0()).unwrap();
        let partial = format!("{}{PARTIAL}", copy_file_name("0.3.0", t0()).unwrap());
        std::fs::write(backups.join(&copy), b"copy").unwrap();
        std::fs::write(backups.join(&partial), b"half").unwrap();
        std::fs::write(backups.join(format!("{partial}-journal")), b"half").unwrap();
        std::fs::write(backups.join("notes.txt"), b"mine").unwrap();
        std::fs::write(backups.join(format!("{partial}-other")), b"mine").unwrap();
        std::fs::write(backups.join("before-bad.db"), b"mine").unwrap();
        std::fs::create_dir(backups.join(copy_file_name("0.4.0", t0()).unwrap())).unwrap();
        let target = outside.path().join("kept.db");
        std::fs::write(&target, b"outside").unwrap();
        let linked = copy_file_name("0.5.0", t0()).unwrap();
        let has_link = symlink_if_possible(&target, &backups.join(&linked)).unwrap();

        let copies = rig.copies();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].target_version, "0.2.0");
        assert_eq!(copies[0].bytes, 4);

        delete_copies(rig.data()).unwrap();
        let mut left = vec![
            format!("{partial}-other"),
            "before-bad.db".to_owned(),
            copy_file_name("0.4.0", t0()).unwrap(),
            "notes.txt".to_owned(),
        ];
        if has_link {
            left.push(linked);
        }
        left.sort();
        assert_eq!(rig.backup_names(), left);
        assert_eq!(std::fs::read(&target).unwrap(), b"outside");
        // No `backups/`: an empty list, and nothing to delete.
        let empty = Rig::new();
        assert!(empty.copies().is_empty());
        delete_copies(empty.data()).unwrap();
    }

    /// `backups/` as a link to another folder, or as a file: the list, the
    /// delete and the copy refuse it, and the other folder does not change.
    #[tokio::test]
    async fn a_linked_or_a_file_backups_folder_is_refused() {
        let rig = Rig::new();
        rig.start("0.1.0", &v010()).await;
        let outside = tempfile::tempdir().unwrap();
        let foreign = outside.path().join(copy_file_name("0.0.9", t0()).unwrap());
        std::fs::write(&foreign, b"not of the app").unwrap();
        dir_link(outside.path(), &rig.backups()).unwrap();

        assert!(list_copies(rig.data()).await.is_err());
        assert!(delete_copies(rig.data()).is_err());
        let text = rig.open("0.2.0", &v010()).await.unwrap_err().to_string();
        assert!(text.contains("the copy failed"), "{text}");
        assert!(text.contains(LINKED_BACKUPS), "{text}");
        assert!(text.contains("Your data did not change"), "{text}");
        let names: Vec<_> = std::fs::read_dir(outside.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [foreign.file_name().unwrap().to_owned()]);
        assert_eq!(std::fs::read(&foreign).unwrap(), b"not of the app");

        let file = Rig::new();
        std::fs::write(file.backups(), b"a file").unwrap();
        assert!(list_copies(file.data()).await.is_err());
        assert!(delete_copies(file.data()).is_err());
    }

    /// The single-instance lock comes before the store in the start of the
    /// app (`Core::start_with`, `instance.rs`). Two starts at the same time:
    /// the second one stops at the lock, so one copy is made.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_starts_at_the_same_time_make_one_copy() {
        let rig = Arc::new(Rig::new());
        rig.start("0.1.0", &v010()).await;
        let start = |rig: Arc<Rig>| async move {
            let lock = crate::instance::InstanceLock::acquire(rig.data());
            let Ok(lock) = lock else {
                return false;
            };
            let store = rig.open("0.2.0", &one_added()).await.unwrap();
            store.close().await;
            drop(lock);
            true
        };
        let (a, b) = tokio::join!(start(rig.clone()), start(rig.clone()));
        assert!(a || b);
        assert_eq!(rig.copies().len(), 1);
    }
}
