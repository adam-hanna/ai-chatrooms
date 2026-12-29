//! The root rule and the file scan of the trust of a repository (issue
//! #370; `docs/design-m4.md`, section 20).
//!
//! Both functions read the file system only. They run no git and no other
//! program, read no file content, and follow no symbolic link that a
//! repository holds, so that a hostile repository cannot make the scan run
//! or read anything.

use std::path::{Path, PathBuf};

use crate::model::{ProjectFile, ProjectFileKind};

/// The key of the trust record of the folder `path`: the real path of the
/// nearest folder at or above `path` that has a `.git` entry (a folder, or
/// the file of a linked worktree or a submodule), else the real path of
/// `path`. This is the top-level folder that `git rev-parse --show-toplevel`
/// gives in a normal repository, found with no git run, so that the
/// supervisor can find it at each launch.
///
/// `None` when `path` is not a folder that exists: such a folder has no
/// record, and is not trusted.
///
/// The worktrees of the app (`<repo>/.aichatrooms/worktrees/...`) each have
/// their own `.git` file. The supervisor thus gives the repository path of
/// the room for an agent with a worktree, never the worktree.
pub fn trust_root(path: &Path) -> Option<PathBuf> {
    let real = crate::process::platform::canonicalize(path).ok()?;
    if !real.is_dir() {
        return None;
    }
    let root = real
        .ancestors()
        .find(|dir| std::fs::symlink_metadata(dir.join(".git")).is_ok())
        .unwrap_or(&real)
        .to_path_buf();
    Some(root)
}

/// The files of `files` that exist in `root`, split by their kind, each in
/// its display form ([`ProjectFile::display`]). The scan follows no symbolic
/// link: a link on the way to a file counts as the file (the CLI would
/// follow it), and the scan does not look behind it.
pub fn scan(root: &Path, files: &[ProjectFile]) -> (Vec<String>, Vec<String>) {
    let mut settings = Vec::new();
    let mut instructions = Vec::new();
    for file in files.iter().filter(|file| present(root, file.path)) {
        match file.kind {
            ProjectFileKind::Settings => settings.push(file.display()),
            ProjectFileKind::Instructions => instructions.push(file.display()),
        }
    }
    (settings, instructions)
}

/// [`scan`] of `root` and of each folder below it down to `folder` (review
/// P2-7): both CLIs also load the files of the folders between the root of
/// the repository and the working directory. A file of a folder below the
/// root has the relative path of that folder before it, for example
/// `sub/.x/settings.json`. `folder` is the real path of the request; a
/// `folder` that is not below `root` gives the scan of `root` only. The walk
/// follows no link: it uses the parts of `folder` below `root`, and each
/// part is a real folder because `folder` is a real path.
pub fn scan_down(root: &Path, folder: &Path, files: &[ProjectFile]) -> (Vec<String>, Vec<String>) {
    let (mut settings, mut instructions) = scan(root, files);
    let Ok(below) = folder.strip_prefix(root) else {
        return (settings, instructions);
    };
    let mut at = root.to_path_buf();
    let mut prefix = String::new();
    for part in below.components() {
        let std::path::Component::Normal(part) = part else {
            break;
        };
        let Some(name) = part.to_str() else {
            break;
        };
        at.push(name);
        prefix.push_str(name);
        prefix.push('/');
        let (more_settings, more_instructions) = scan(&at, files);
        settings.extend(
            more_settings
                .into_iter()
                .map(|file| format!("{prefix}{file}")),
        );
        instructions.extend(
            more_instructions
                .into_iter()
                .map(|file| format!("{prefix}{file}")),
        );
    }
    (settings, instructions)
}

/// `true` when the relative path `relative` (components split by `/`)
/// exists in `root`, or when a symbolic link is on its way.
fn present(root: &Path, relative: &str) -> bool {
    let mut at = root.to_path_buf();
    let parts: Vec<&str> = relative
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for (index, part) in parts.iter().enumerate() {
        // A part that could leave the root is never in the list: refuse it.
        if *part == "." || *part == ".." {
            return false;
        }
        at.push(part);
        let Ok(meta) = std::fs::symlink_metadata(&at) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return true;
        }
        let last = index + 1 == parts.len();
        if !last && !meta.is_dir() {
            return false;
        }
    }
    !parts.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &[ProjectFile] = &[
        ProjectFile::settings(".x/settings.json"),
        ProjectFile::settings(".x/skills/"),
        ProjectFile::instructions("NOTES.md"),
    ];

    #[test]
    fn the_root_is_the_nearest_folder_with_a_git_entry() {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::process::platform::canonicalize(dir.path()).unwrap();
        let repo = real.join("repo");
        let deep = repo.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        // No `.git`: the folder itself.
        assert_eq!(trust_root(&deep), Some(deep.clone()));
        std::fs::create_dir(repo.join(".git")).unwrap();
        assert_eq!(trust_root(&deep), Some(repo.clone()));
        assert_eq!(trust_root(&repo), Some(repo.clone()));
        // A linked worktree or a submodule: a `.git` file is its own root.
        let linked = repo.join(".aichatrooms/worktrees/r/m");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(linked.join(".git"), "gitdir: x").unwrap();
        assert_eq!(trust_root(&linked.join(".")), Some(linked.clone()));
        // A folder that does not exist, and a file, have no root.
        assert_eq!(trust_root(&repo.join("missing")), None);
        std::fs::write(repo.join("f"), "").unwrap();
        assert_eq!(trust_root(&repo.join("f")), None);
    }

    #[test]
    fn the_root_is_the_real_path_of_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = crate::process::platform::canonicalize(dir.path()).unwrap();
        let repo = real.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let link = real.join("link");
        crate::process::platform::dir_link(&repo, &link).unwrap();
        assert_eq!(trust_root(&link), Some(repo));
    }

    #[test]
    fn the_scan_finds_files_and_folders_by_kind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(scan(root, FILES), (vec![], vec![]));
        std::fs::create_dir_all(root.join(".x/skills")).unwrap();
        std::fs::write(root.join("NOTES.md"), "").unwrap();
        assert_eq!(
            scan(root, FILES),
            (vec![".x/skills/".to_owned()], vec!["NOTES.md".to_owned()])
        );
        std::fs::write(root.join(".x/settings.json"), "{}").unwrap();
        let (settings, _) = scan(root, FILES);
        assert_eq!(settings, [".x/settings.json", ".x/skills/"]);
    }

    #[test]
    fn the_scan_also_reads_each_folder_down_to_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::process::platform::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("a/b/.x")).unwrap();
        std::fs::write(root.join("NOTES.md"), "").unwrap();
        std::fs::write(root.join("a/NOTES.md"), "").unwrap();
        std::fs::write(root.join("a/b/.x/settings.json"), "{}").unwrap();
        assert_eq!(
            scan_down(&root, &root.join("a/b"), FILES),
            (
                vec!["a/b/.x/settings.json".to_owned()],
                vec!["NOTES.md".to_owned(), "a/NOTES.md".to_owned()]
            )
        );
        // The root only, and a folder that is not below the root.
        assert_eq!(scan_down(&root, &root, FILES).1, ["NOTES.md"]);
        assert_eq!(scan_down(&root.join("a"), &root, FILES).1, ["NOTES.md"]);
    }

    #[test]
    fn a_file_in_place_of_a_folder_on_the_way_is_not_present() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".x"), "").unwrap();
        assert_eq!(scan(dir.path(), FILES), (vec![], vec![]));
        assert!(!present(dir.path(), "../x"));
        assert!(!present(dir.path(), ""));
    }

    #[test]
    fn a_link_on_the_way_counts_and_the_scan_does_not_follow_it() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        // `.x` links out of the repository to an empty folder: the files
        // behind it count, and the scan does not look there.
        crate::process::platform::dir_link(&outside, &root.join(".x")).unwrap();
        let (settings, _) = scan(&root, FILES);
        assert_eq!(settings, [".x/settings.json", ".x/skills/"]);
        // A broken link counts too.
        // A Windows with no developer mode cannot make a link to a file.
        if crate::process::platform::symlink_if_possible(&root.join("gone"), &root.join("NOTES.md"))
            .unwrap()
        {
            assert_eq!(scan(&root, FILES).1, ["NOTES.md"]);
        }
    }
}
