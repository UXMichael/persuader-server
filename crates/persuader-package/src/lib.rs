//! The files of an extension on their way between persuader-server and the persuader tools. Both sides check them:
//! the server does not trust who uploads, and a tool does not trust the server.

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::{
    collections::{HashMap, hash_map::Entry},
    fs,
    io::Write,
    path::Path,
};

pub const MAX_FILES: usize = 2_000;
/// Of all files together.
pub const MAX_BYTES: usize = 20 << 20;
const MAX_PATH: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Relative to the folder of the extension, with `/`.
    pub path: String,
    /// Base64 in JSON.
    #[serde(serialize_with = "encode", deserialize_with = "decode")]
    pub content: Vec<u8>,
}

fn encode<S: Serializer>(content: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(content))
}

fn decode<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
    STANDARD.decode(String::deserialize(deserializer)?).map_err(D::Error::custom)
}

pub fn bytes(files: &[File]) -> usize {
    files.iter().map(|file| file.content.len()).sum()
}

/// Whether the files can be written on every system and stay in their folder.
pub fn check(files: &[File]) -> Result<()> {
    ensure!(files.len() <= MAX_FILES, "there are more than {MAX_FILES} files");
    ensure!(bytes(files) <= MAX_BYTES, "the files are larger than {} MB together", MAX_BYTES >> 20);
    // Every file and folder as Windows and macOS compare them, with its spelling and whether it is a file.
    let mut known: HashMap<String, (&str, bool)> = HashMap::new();
    for file in files {
        let path = file.path.as_str();
        check_path(path)?;
        let ends = path.match_indices('/').map(|(index, _)| (index, false)).chain([(path.len(), true)]);
        for (end, is_file) in ends {
            match known.entry(path[..end].to_lowercase()) {
                Entry::Vacant(entry) => {
                    entry.insert((&path[..end], is_file));
                }
                Entry::Occupied(entry) => ensure!(
                    *entry.get() == (&path[..end], false) && !is_file,
                    "the path {path:?} is there twice, or differs only in upper and lower case"
                ),
            }
        }
    }
    Ok(())
}

/// Whether a file can have this path on every system, and it leads out of no folder.
pub fn check_path(path: &str) -> Result<()> {
    ensure!(path.len() <= MAX_PATH, "the path {path:?} is too long");
    for part in path.split('/') {
        check_part(part).with_context(|| format!("the path {path:?} cannot be used"))?;
    }
    Ok(())
}

fn check_part(part: &str) -> Result<()> {
    ensure!(!part.is_empty() && part != "." && part != "..", "a part of it is empty or leads elsewhere");
    ensure!(!part.eq_ignore_ascii_case(".git"), "it belongs to the history of a repository");
    let forbidden = |char: char| char.is_control() || r#"\:*?"<>|"#.contains(char);
    ensure!(!part.contains(forbidden), "it has a character that Windows does not allow");
    ensure!(!part.ends_with(['.', ' ']), "Windows allows no dot or space at the end of a name");
    let stem = part.split('.').next().unwrap_or(part).trim_end().to_ascii_lowercase();
    let numbered = stem.strip_prefix("com").or(stem.strip_prefix("lpt"));
    if ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || numbered.is_some_and(|number| number.chars().count() == 1 && number != "0")
    {
        bail!("Windows has a device with this name");
    }
    Ok(())
}

/// Checks the files and writes them into the folder `target`, which must not exist yet.
pub fn write(files: &[File], target: &Path) -> Result<()> {
    check(files)?;
    fs::create_dir(target).with_context(|| format!("could not create {}", target.display()))?;
    for file in files {
        let path = target.join(&file.path);
        let written = || format!("could not write {}", path.display());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(written)?;
        }
        fs::File::create_new(&path).and_then(|mut new| new.write_all(&file.content)).with_context(written)?;
        // A browser does not say which files are programs.
        #[cfg(unix)]
        if file.content.starts_with(b"#!") {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).with_context(written)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<File> {
        paths.iter().map(|path| File { path: (*path).into(), content: b"#!x".to_vec() }).collect()
    }

    #[test]
    fn files_stay_in_their_folder_on_every_system() {
        check(&files(&["extension.json", "commands/go.md", "commands/stay.md", ".env", "common.md"]))
            .unwrap();
        for wrong in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a//b",
            "a/",
            "./a",
            r"a\b",
            "C:/x",
            "a:stream",
            "a/.git/config",
            ".GIT/hooks/x",
            "nul",
            "a/COM1.txt",
            "a.",
            "a ",
            "a\nb",
        ] {
            assert!(check(&files(&[wrong])).is_err(), "{wrong:?}");
        }
        for wrong in [["a", "a"], ["a/b", "A/c"], ["Read.md", "read.md"], ["a", "a/b"], ["a/b", "a"]] {
            assert!(check(&files(&wrong)).is_err(), "{wrong:?}");
        }
        assert!(check(&files(&vec!["a"; MAX_FILES + 1])).is_err());
        assert!(check(&[File { path: "a".into(), content: vec![0; MAX_BYTES + 1] }]).is_err());
    }

    #[test]
    fn files_are_written_as_they_were_sent() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("kit");
        let sent = serde_json::to_string(&files(&["a/b"])).unwrap();
        assert_eq!(sent, r#"[{"path":"a/b","content":"IyF4"}]"#);
        write(&serde_json::from_str::<Vec<File>>(&sent).unwrap(), &target).unwrap();
        assert_eq!(fs::read(target.join("a/b")).unwrap(), b"#!x");
        assert!(write(&files(&["c"]), &target).is_err());
        assert!(serde_json::from_str::<File>(r#"{"path":"a","content":"?"}"#).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(target.join("a/b")).unwrap().permissions().mode() & 0o777, 0o755);
        }
    }
}
