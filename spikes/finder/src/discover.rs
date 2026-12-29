//! CLI discovery (PRD 5, "Agent process environment", (b)).
//!
//! Order: the explicit setting, then `PATH`, then known fallback locations.
//! A hit on `PATH` wins over the fallback list. A configured path that does
//! not exist is an error. It does not fall through to the next step.

use std::{
    ffi::OsStr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Which step found the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Override,
    Path,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoverError {
    /// The user configured a path, and no executable file is there.
    OverrideMissing(PathBuf),
    /// Not on `PATH` and not in a fallback location.
    NotFound,
}

fn is_executable_file(path: &Path) -> bool {
    // `metadata` follows symbolic links. The two CLIs install as links.
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// The first executable file with this name in the directories of `path`.
pub fn which(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// The fallback locations for a CLI, in order. These are the usual install
/// locations on macOS and Linux.
pub fn fallback_paths(name: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let mut list = Vec::new();
    if let Some(home) = home {
        list.push(home.join(".local/bin").join(name));
    }
    list.push(Path::new("/opt/homebrew/bin").join(name));
    list.push(Path::new("/usr/local/bin").join(name));
    list
}

/// Find a CLI.
pub fn discover(
    name: &str,
    override_path: Option<&Path>,
    path: Option<&OsStr>,
    fallbacks: &[PathBuf],
) -> Result<Found, DiscoverError> {
    if let Some(configured) = override_path {
        return if is_executable_file(configured) {
            Ok(Found {
                path: configured.to_path_buf(),
                source: Source::Override,
            })
        } else {
            Err(DiscoverError::OverrideMissing(configured.to_path_buf()))
        };
    }
    if let Some(found) = which(name, path) {
        return Ok(Found {
            path: found,
            source: Source::Path,
        });
    }
    fallbacks
        .iter()
        .find(|candidate| is_executable_file(candidate))
        .map(|candidate| Found {
            path: candidate.clone(),
            source: Source::Fallback,
        })
        .ok_or(DiscoverError::NotFound)
}

/// What a program file is: a native binary, or a script with its `#!` line.
/// A script needs its interpreter (for example `node`) on `PATH`.
pub fn file_kind(path: &Path) -> String {
    use std::io::Read;
    let mut bytes = Vec::new();
    let Ok(file) = std::fs::File::open(path) else {
        return "cannot read".into();
    };
    if file.take(200).read_to_end(&mut bytes).is_err() {
        return "cannot read".into();
    }
    if bytes.starts_with(b"#!") {
        let line = bytes.split(|b| *b == b'\n').next().unwrap_or(&[]);
        return format!("script: {}", String::from_utf8_lossy(line));
    }
    match bytes.get(..4) {
        Some([0xcf, 0xfa, 0xed, 0xfe]) | Some([0xca, 0xfe, 0xba, 0xbe]) => {
            "native binary (Mach-O)".into()
        }
        Some([0x7f, b'E', b'L', b'F']) => "native binary (ELF)".into(),
        _ => "unknown".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    struct Dirs {
        root: PathBuf,
    }

    impl Dirs {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "agentrooms-spike33-discover-{tag}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn exe(&self, rel: &str) -> PathBuf {
            let path = self.root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        fn path_var(&self, dirs: &[&str]) -> OsString {
            std::env::join_paths(dirs.iter().map(|d| self.root.join(d))).unwrap()
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn the_override_wins_over_path_and_fallback() {
        let d = Dirs::new("override");
        let configured = d.exe("custom/agent");
        d.exe("onpath/agent");
        let fallback = d.exe("fallback/agent");
        let found = discover(
            "agent",
            Some(&configured),
            Some(&d.path_var(&["onpath"])),
            &[fallback],
        )
        .unwrap();
        assert_eq!(found.source, Source::Override);
        assert_eq!(found.path, configured);
    }

    #[test]
    fn an_override_that_does_not_exist_is_an_error_and_does_not_fall_through() {
        let d = Dirs::new("missing");
        d.exe("onpath/agent");
        let fallback = d.exe("fallback/agent");
        let configured = d.root.join("nowhere/agent");
        assert_eq!(
            discover(
                "agent",
                Some(&configured),
                Some(&d.path_var(&["onpath"])),
                &[fallback],
            ),
            Err(DiscoverError::OverrideMissing(configured))
        );
    }

    #[test]
    fn a_hit_on_path_wins_over_the_fallback_list() {
        let d = Dirs::new("path");
        let on_path = d.exe("onpath/agent");
        let fallback = d.exe("fallback/agent");
        let found = discover(
            "agent",
            None,
            Some(&d.path_var(&["empty", "onpath"])),
            &[fallback],
        )
        .unwrap();
        assert_eq!(found.source, Source::Path);
        assert_eq!(found.path, on_path);
    }

    #[test]
    fn the_fallback_list_is_used_when_path_has_no_hit() {
        let d = Dirs::new("fallback");
        let fallback = d.exe("fallback/agent");
        let missing = d.root.join("other/agent");
        let found = discover(
            "agent",
            None,
            Some(&d.path_var(&["empty"])),
            &[missing, fallback.clone()],
        )
        .unwrap();
        assert_eq!(found.source, Source::Fallback);
        assert_eq!(found.path, fallback);
        // No `PATH` at all gives the same result.
        assert_eq!(
            discover("agent", None, None, &[fallback]).unwrap().source,
            Source::Fallback
        );
    }

    #[test]
    fn nothing_found_is_an_error() {
        let d = Dirs::new("none");
        assert_eq!(
            discover("agent", None, Some(&d.path_var(&["empty"])), &[]),
            Err(DiscoverError::NotFound)
        );
    }

    #[test]
    fn a_file_that_is_not_executable_is_not_a_hit() {
        let d = Dirs::new("noexec");
        let path = d.exe("onpath/agent");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            discover("agent", None, Some(&d.path_var(&["onpath"])), &[]),
            Err(DiscoverError::NotFound)
        );
        // A directory with the name is not a hit.
        std::fs::create_dir_all(d.root.join("dirs/agent")).unwrap();
        assert_eq!(which("agent", Some(&d.path_var(&["dirs"]))), None);
    }

    #[test]
    fn file_kind_reads_the_interpreter_line() {
        let d = Dirs::new("kind");
        let script = d.exe("bin/tool");
        std::fs::write(&script, "#!/usr/bin/env node\nconsole.log(1)\n").unwrap();
        assert_eq!(file_kind(&script), "script: #!/usr/bin/env node");
    }
}
