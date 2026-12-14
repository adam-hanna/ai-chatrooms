//! The size-rotating log file (`docs/design-m4.md`, section 12).
//!
//! [`RotatingFile`] writes each event with one write to the file, with no
//! buffer, so the last lines before a crash are on disk. Before a write
//! would make the file larger than its limit, it renames the files:
//! `<name>.<files - 1>` is deleted, `<name>.<n>` becomes `<name>.<n + 1>`,
//! `<name>` becomes `<name>.1`, and a new `<name>` opens. Thus at most
//! `files` files exist.
//!
//! The folder gets mode 0700 when this code makes it. The file gets mode
//! 0600, and a symbolic link in place of the file or of the folder is
//! refused. The platform code for this is in `process/platform.rs`.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::process::platform;

/// One log file and its older copies in one folder.
pub(super) struct RotatingFile {
    dir: PathBuf,
    name: String,
    file: File,
    /// The size of the open file in bytes.
    len: u64,
    max_bytes: u64,
    files: usize,
}

impl RotatingFile {
    /// Makes the folder `dir` (mode 0700) when it does not exist, and opens
    /// `dir/name` (mode 0600) at its end. `files` is the count of files
    /// that can exist, at least 2.
    pub(super) fn open(dir: &Path, name: &str, max_bytes: u64, files: usize) -> io::Result<Self> {
        make_folder(dir)?;
        let (file, len) = open_at_end(&dir.join(name))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            name: name.to_owned(),
            file,
            len,
            max_bytes,
            files: files.max(2),
        })
    }

    /// Writes `bytes` (one event) with one write. It rotates the files first
    /// when the write would make the file larger than the limit. A file that
    /// is empty takes each event, also one that is larger than the limit.
    ///
    /// When the rotation fails, the event still goes to the open file, and
    /// the next write tries the rotation again.
    pub(super) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let rotated = if self.len > 0 && self.len.saturating_add(size) > self.max_bytes {
            self.rotate()
        } else {
            Ok(())
        };
        let written = self.file.write_all(bytes);
        if written.is_ok() {
            self.len = self.len.saturating_add(size);
        }
        rotated.and(written)
    }

    fn path(&self, index: usize) -> PathBuf {
        if index == 0 {
            self.dir.join(&self.name)
        } else {
            self.dir.join(format!("{}.{index}", self.name))
        }
    }

    fn rotate(&mut self) -> io::Result<()> {
        let last = self.files - 1;
        ignore_missing(std::fs::remove_file(self.path(last)))?;
        for index in (0..last).rev() {
            ignore_missing(std::fs::rename(self.path(index), self.path(index + 1)))?;
        }
        let (file, len) = open_at_end(&self.path(0))?;
        self.file = file;
        self.len = len;
        Ok(())
    }
}

/// Makes the folder `dir` with mode 0700 when it does not exist. A folder
/// that exists keeps its mode. Anything else at `dir`, also a symbolic link,
/// is an error.
fn make_folder(dir: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the path of the log folder is not a folder",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            platform::create_private_dir_all(dir)
        }
        Err(error) => Err(error),
    }
}

/// Opens the file `path` for writing at its end, and makes it with mode
/// 0600. The opener of the lock file has each rule that the log file needs:
/// mode 0600, also for an older file with a wider mode, and no symbolic link.
fn open_at_end(path: &Path) -> io::Result<(File, u64)> {
    let mut file = platform::open_private_lock_file(path)?;
    let len = file.seek(SeekFrom::End(0))?;
    Ok((file, len))
}

/// A file that is not there is not an error: the files before the first
/// rotations, or a file that the user deleted.
fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(dir.join(name)).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_that_passes_the_limit_rotates_first() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let mut file = RotatingFile::open(&logs, "a.log", 10, 3).unwrap();
        file.write(b"1234\n").unwrap();
        file.write(b"6789\n").unwrap(); // 10 bytes: no rotation.
        assert_eq!(names(&logs), ["a.log"]);
        file.write(b"x\n").unwrap();
        assert_eq!(names(&logs), ["a.log", "a.log.1"]);
        assert_eq!(read(&logs, "a.log.1"), "1234\n6789\n");
        assert_eq!(read(&logs, "a.log"), "x\n");
    }

    #[test]
    fn the_oldest_file_goes_and_the_order_stays() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = RotatingFile::open(dir.path(), "a.log", 4, 3).unwrap();
        for line in ["1\n", "2\n", "3\n", "4\n", "5\n", "6\n", "7\n"] {
            // Each line is a new event; two lines fit in one file.
            file.write(line.as_bytes()).unwrap();
        }
        assert_eq!(names(dir.path()), ["a.log", "a.log.1", "a.log.2"]);
        assert_eq!(read(dir.path(), "a.log.2"), "3\n4\n");
        assert_eq!(read(dir.path(), "a.log.1"), "5\n6\n");
        assert_eq!(read(dir.path(), "a.log"), "7\n");
    }

    #[test]
    fn an_event_larger_than_the_limit_gets_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = RotatingFile::open(dir.path(), "a.log", 4, 5).unwrap();
        file.write(b"0123456789\n").unwrap();
        assert_eq!(names(dir.path()), ["a.log"]);
        file.write(b"a\n").unwrap();
        assert_eq!(read(dir.path(), "a.log.1"), "0123456789\n");
        assert_eq!(read(dir.path(), "a.log"), "a\n");
    }

    /// A new start continues the file of the last start, and counts its
    /// size.
    #[test]
    fn a_new_open_writes_at_the_end_and_counts_the_old_size() {
        let dir = tempfile::tempdir().unwrap();
        RotatingFile::open(dir.path(), "a.log", 8, 5)
            .unwrap()
            .write(b"old123\n")
            .unwrap();
        let mut file = RotatingFile::open(dir.path(), "a.log", 8, 5).unwrap();
        file.write(b"new\n").unwrap();
        assert_eq!(read(dir.path(), "a.log.1"), "old123\n");
        assert_eq!(read(dir.path(), "a.log"), "new\n");
    }

    /// The user can delete the files while the app runs.
    #[test]
    fn a_deleted_file_does_not_stop_the_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = RotatingFile::open(dir.path(), "a.log", 4, 5).unwrap();
        file.write(b"123\n").unwrap();
        std::fs::remove_file(dir.path().join("a.log")).unwrap();
        file.write(b"456\n").unwrap();
        assert_eq!(names(dir.path()), ["a.log"]);
        assert_eq!(read(dir.path(), "a.log"), "456\n");
    }

    #[test]
    fn a_symbolic_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "").unwrap();
        platform::symlink(&target, &dir.path().join("a.log")).unwrap();
        assert!(RotatingFile::open(dir.path(), "a.log", 4, 5).is_err());
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        platform::symlink(&folder, &dir.path().join("logs")).unwrap();
        assert!(RotatingFile::open(&dir.path().join("logs"), "a.log", 4, 5).is_err());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    }
}
