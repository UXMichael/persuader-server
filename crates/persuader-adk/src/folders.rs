//! Folders the user has opened besides the project folder, see `src/folders.rs` of persuader.
//!
//! Relative paths, commands and the config belong to the project folder. In the other folders the agent finds, reads,
//! searches and edits files with the same rules, and names them by their absolute path. Only the user opens a folder.

use std::path::{Component, Path, PathBuf};

/// The folders among `paths` that exist, each one once and without `root`, and a message for each one that does not.
pub fn open(root: &Path, paths: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut folders, mut problems) = (Vec::new(), Vec::new());
    let resolved = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut known = vec![resolved(root)];
    for path in paths {
        let path = normalize(path).unwrap_or_else(|| path.clone());
        if !path.is_dir() {
            problems.push(format!("The folder {} does not exist and is left out.", path.display()));
            continue;
        }
        let key = resolved(&path);
        if !known.contains(&key) {
            known.push(key);
            folders.push(path);
        }
    }
    (folders, problems)
}

/// The innermost of `roots` that `path` is in.
pub fn innermost<'a>(roots: impl IntoIterator<Item = &'a Path>, path: &Path) -> Option<&'a Path> {
    roots.into_iter().filter(|root| path.starts_with(root)).max_by_key(|root| root.components().count())
}

/// Removes `.` and `..` without looking at the disk.
pub fn normalize(path: &Path) -> Option<PathBuf> {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            }
            other => normal.push(other),
        }
    }
    Some(normal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_opened_once_and_missing_ones_are_named() {
        let temp = tempfile::tempdir().unwrap();
        let (root, library) = (temp.path().join("app"), temp.path().join("library"));
        std::fs::create_dir_all(library.join("docs")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let paths = [root.clone(), root.join("../library"), library.clone(), temp.path().join("gone")];
        let (folders, problems) = open(&root, &paths);
        assert_eq!(folders, [library]);
        assert!(problems.len() == 1 && problems[0].contains("gone"));
    }

    #[test]
    fn a_path_belongs_to_the_innermost_folder() {
        let roots = [Path::new("/a"), Path::new("/a/b"), Path::new("/c")];
        let of = |path: &str| innermost(roots, Path::new(path));
        assert_eq!(of("/a/b/x"), Some(roots[1]));
        assert_eq!(of("/a/bc"), Some(roots[0]));
        assert_eq!(of("/d"), None);
    }
}
