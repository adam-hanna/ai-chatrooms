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
//! 4. Each other `.partial` file (of a start that stopped) is deleted.
//!
//! A file without `.partial` is thus always a complete, checked copy. A crash
//! or a kill in the middle leaves only a `.partial` file, which the list
//! ignores and the next copy or the next complete start deletes. When a step
//! fails, the store deletes the partial file, runs no migration, and the
//! start stops with [`CopyError`]. The database did not change.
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
//! Only after a complete start (`core://ready`, [`super::Store::complete_start`]):
//! each copy of another target version, the copy of the running version when
//! it is older than [`KEEP_DAYS`] days, and each `.partial` file. "Delete" in
//! the settings group "Data" and Delete room call [`delete_copies`].
//!
//! # Links and names
//!
//! The code never follows a link at `backups/` or at a file in it. It lists
//! and deletes only regular files with the name form of a copy (or of a
//! partial copy) in `backups/`. No function takes a name or a path from the
//! UI. A copy holds the room texts: no log line holds a row of it.

use std::path::{Path, PathBuf};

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
pub(super) enum Need {
    /// A new database: no applied migration. No copy.
    New,
    /// The migrator refuses the database (a newer version of the app, or a
    /// changed or failed migration). No copy, and no change in `backups/`.
    Refused,
    /// The same version started completely before, with each migration. No
    /// copy.
    Nothing,
    /// A copy, unless a copy for the target version exists.
    /// `last_migration`: the last applied migration, which the copy must
    /// have too.
    Copy { last_migration: i64 },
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
    let last_started: Option<String> = if tables.iter().any(|name| name == "app_meta") {
        sqlx::query_scalar("SELECT value FROM app_meta WHERE key = ?")
            .bind(LAST_STARTED_KEY)
            .fetch_optional(writer)
            .await?
    } else {
        None
    };
    if pending || last_started.as_deref() != Some(version) {
        Ok(Need::Copy { last_migration })
    } else {
        Ok(Need::Nothing)
    }
}

/// Makes the copy of the database `database` for the target `version` at
/// the time `now`, unless a copy for `version` exists (section 8.2).
/// Returns the path of the new copy, or `None` when one existed.
///
/// # Errors
///
/// Returns a [`CopyError`]. Then no new file is left in `backups/`, and the
/// database did not change.
pub(super) async fn make_copy(
    writer: &SqlitePool,
    database: &Path,
    version: &str,
    last_migration: i64,
    now: UnixMillis,
    hook: Option<&CopyHook>,
) -> Result<Option<PathBuf>, CopyError> {
    let data_dir = data_dir_of(database);
    let backups = data_dir.join(BACKUPS_DIR);
    let needed = needed_bytes(database);
    let failure = |error: StepError| error.into_copy_error(needed, &backups);

    let Some(name) = copy_file_name(version, now) else {
        return Err(failure(StepError::Other(
            "the version of the app is not a valid file name".to_owned(),
        )));
    };
    let dir = data_dir.clone();
    let existing = blocking(move || list_copies(&dir))
        .await
        .map_err(&failure)?;
    if existing.iter().any(|copy| copy.target_version == version) {
        tracing::info!(
            version,
            "a database copy for this version exists; no second copy"
        );
        return Ok(None);
    }

    let target = backups.join(&name);
    let partial = backups.join(format!("{name}{PARTIAL}"));
    let made = write_copy(writer, &backups, &partial, &target, last_migration, hook).await;
    match made {
        Ok(()) => {}
        Err(error) => {
            let gone = partial.clone();
            // The partial file can be missing: the error came before it.
            if let Err(remove) = blocking(move || remove_if_present(&gone)).await {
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

/// The steps 1 to 3 of section 8.2.
async fn write_copy(
    writer: &SqlitePool,
    backups: &Path,
    partial: &Path,
    target: &Path,
    last_migration: i64,
    hook: Option<&CopyHook>,
) -> Result<(), StepError> {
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
        Ok(())
    })
    .await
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

/// Each database copy in the data directory `data_dir`, newest first
/// (`DataInfo.copies`). Only regular files with the name form
/// `before-<version>-<YYYYMMDDTHHMMSSZ>.db` count. A partial copy does not.
///
/// # Errors
///
/// Returns an I/O error when `backups/` is a link or not a folder, or when
/// the folder cannot be read. No `backups/` gives an empty list.
pub fn list_copies(data_dir: &Path) -> std::io::Result<Vec<DatabaseCopy>> {
    let mut copies = Vec::new();
    for (name, path) in entries(data_dir)? {
        let Some((target_version, made_at)) = parse_copy_name(&name) else {
            continue;
        };
        let bytes = std::fs::symlink_metadata(&path)?.len();
        copies.push(DatabaseCopy {
            target_version,
            made_at,
            bytes,
        });
    }
    copies.sort_by(|a, b| {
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
    /// The copies of other target versions.
    pub older: usize,
    /// The copy of the running version, older than [`KEEP_DAYS`] days.
    pub expired: usize,
    /// The partial copies.
    pub partial: usize,
}

/// The removal after a complete start of `version` at the time `now`
/// (section 8.3): each copy of another target version, the copy of
/// `version` when it is older than [`KEEP_DAYS`] days, and each partial
/// copy.
///
/// # Errors
///
/// Returns the first I/O error, after it tried each file.
pub(super) fn remove_after_start(
    data_dir: &Path,
    version: &str,
    now: UnixMillis,
) -> std::io::Result<Removed> {
    let mut removed = Removed::default();
    let mut first = None;
    for (name, path) in entries(data_dir)? {
        let counter = match parse_copy_name(&name) {
            Some((target, _)) if target != version => &mut removed.older,
            Some((_, made_at)) if now.saturating_sub(made_at) >= KEEP_MILLIS => {
                &mut removed.expired
            }
            Some(_) => continue,
            None if parse_partial_name(&name).is_some() => &mut removed.partial,
            None => continue,
        };
        match remove_if_present(&path) {
            Ok(()) => *counter += 1,
            Err(error) => {
                first.get_or_insert(error);
            }
        }
    }
    first.map_or(Ok(removed), Err)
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

/// [`parse_copy_name`] for the name of a partial copy.
fn parse_partial_name(name: &str) -> Option<(String, UnixMillis)> {
    parse_copy_name(name.strip_suffix(PARTIAL)?)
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
            "the folder of the database copies is a link or a file",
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

    /// A text with no path and no room text.
    fn reason(&self) -> String {
        match self {
            Self::Io(error) | Self::Sql(sqlx::Error::Io(error)) => error.kind().to_string(),
            Self::Sql(sqlx::Error::Database(error)) => error.message().to_owned(),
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

        /// A complete start of `version`: open, `complete_start`, close.
        async fn start(&self, version: &str, migrator: &Migrator) -> Removed {
            let store = self.open(version, migrator).await.unwrap();
            let removed = store.complete_start().await.unwrap();
            store.close().await;
            removed
        }

        fn copies(&self) -> Vec<DatabaseCopy> {
            list_copies(self.data()).unwrap()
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
        let room = crate::store::hub::testing::room("Room");
        store
            .take_hub_writer()
            .unwrap()
            .create_room(&room, &[])
            .await
            .unwrap();
        // `v0.1.0` does not know the key: as each start after `v0.1.0`.
        store.close().await;

        let store = rig.open("0.2.0", &one_added()).await.unwrap();
        assert_eq!(store.schema_version().await.unwrap(), ADDED_1);
        store.complete_start().await.unwrap();
        store.close().await;

        let copies = rig.copies();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].target_version, "0.2.0");
        let mut connection = read_only(&rig.copy_path(&copies[0])).await;
        let name: String = sqlx::query_scalar("SELECT name FROM rooms WHERE id = ?")
            .bind(room.id.as_str().to_owned())
            .fetch_one(&mut connection)
            .await
            .unwrap();
        assert_eq!(name, "Room");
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
        // A partial copy of a start that stopped in the middle.
        let partial = format!("{}{PARTIAL}", copy_file_name("0.3.0", t0()).unwrap());
        std::fs::write(rig.backups().join(&partial), b"half").unwrap();
        let versions = |copies: Vec<DatabaseCopy>| {
            copies
                .into_iter()
                .map(|copy| copy.target_version)
                .collect::<Vec<_>>()
        };
        assert_eq!(versions(rig.copies()), ["0.3.0", "0.2.0"], "newest first");

        let removed = rig.start("0.3.0", &v010()).await;
        assert_eq!(
            removed,
            Removed {
                older: 1,
                expired: 0,
                partial: 1
            }
        );
        assert_eq!(versions(rig.copies()), ["0.3.0"]);
        assert_eq!(rig.backup_names().len(), 1);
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
        std::fs::write(backups.join("notes.txt"), b"mine").unwrap();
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

        assert!(list_copies(rig.data()).is_err());
        assert!(delete_copies(rig.data()).is_err());
        let text = rig.open("0.2.0", &v010()).await.unwrap_err().to_string();
        assert!(text.contains("the copy failed"), "{text}");
        assert!(text.contains("Your data did not change"), "{text}");
        let names: Vec<_> = std::fs::read_dir(outside.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [foreign.file_name().unwrap().to_owned()]);
        assert_eq!(std::fs::read(&foreign).unwrap(), b"not of the app");

        let file = Rig::new();
        std::fs::write(file.backups(), b"a file").unwrap();
        assert!(list_copies(file.data()).is_err());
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
