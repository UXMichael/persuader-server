//! The `.env` file of a server. It has only what differs between servers, and what opens the database.

use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

/// Variables that the setup decides about; a former value must not win over the settings in the database.
const OWN: [&str; 7] = ["DATABASE_URL", "LISTEN", "PUBLIC_URL", "NAME", "SECRET_KEY", "WEB_DIR", "ADMINS"];
const PROVIDERS: [&str; 5] = ["GITHUB", "GITLAB", "GOOGLE", "KEYCLOAK", "ENTRA"];

pub fn path(folder: &Path) -> PathBuf {
    folder.join(".env")
}

pub fn read(folder: &Path) -> Result<HashMap<String, String>> {
    let path = path(folder);
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let entries =
        dotenvy::from_path_iter(&path).with_context(|| format!("could not read {}", path.display()))?;
    entries.collect::<Result<_, _>>().with_context(|| format!("could not read {}", path.display()))
}

/// Writes the values. A file that is there keeps its other lines, and a copy of it stays beside it. Returns the
/// path of the copy.
pub fn write(folder: &Path, values: &[(&str, String)]) -> Result<Option<PathBuf>> {
    let path = path(folder);
    let former = if path.exists() {
        Some(std::fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?)
    } else {
        None
    };
    let mut text =
        String::from("# Written by `persuader-server setup`. Everything else is in the database.\n");
    for (name, value) in values {
        text += &format!("PERSUADER_SERVER_{name}={}\n", quoted(value));
    }
    if let Some(former) = &former {
        let kept: Vec<_> = former
            .lines()
            .filter(|line| !is_own(line) && !line.starts_with("# Written by `persuader-server setup`"))
            .collect();
        text += &format!("\n{}\n", kept.join("\n").trim());
    }
    let copy = former
        .is_some()
        .then(|| folder.join(format!(".env.{}.old", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f"))));
    if let Some(copy) = &copy {
        std::fs::rename(&path, copy).with_context(|| format!("could not write {}", copy.display()))?;
    }
    // It has the password of the database.
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&path).with_context(|| format!("could not write {}", path.display()))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(copy)
}

fn is_own(line: &str) -> bool {
    let line = line.trim_start();
    let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
    let Some(name) = line.split('=').next().and_then(|name| name.trim().strip_prefix("PERSUADER_SERVER_"))
    else {
        return false;
    };
    OWN.contains(&name)
        || PROVIDERS.iter().any(|provider| {
            name.strip_prefix(provider).is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
        })
}

fn quoted(value: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.:/@%?=&".contains(c);
    if value.chars().all(plain) {
        return value.to_owned();
    }
    let mut text = String::from("\"");
    for character in value.chars().filter(|c| !c.is_control()) {
        if matches!(character, '"' | '\\' | '$') {
            text.push('\\');
        }
        text.push(character);
    }
    text + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_as_they_were_written_and_other_lines_stay() {
        let folder = tempfile::tempdir().unwrap();
        let name = "Büro \"links\" \\ $HOME #1 'x'";
        assert!(write(folder.path(), &[("NAME", name.into())]).unwrap().is_none());
        assert_eq!(read(folder.path()).unwrap()["PERSUADER_SERVER_NAME"], name);

        let before = "# mine\nDATABASE_URL=for-tests\nPERSUADER_SERVER_KEYCLOAK=true\n\
                      PERSUADER_SERVER_GITHUB_CLIENT_ID=\nPERSUADER_SERVER_DATA_DIR=data9\n";
        std::fs::write(path(folder.path()), before).unwrap();
        let copy = write(folder.path(), &[("LISTEN", "127.0.0.1:1".into())]).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), before);
        let values = read(folder.path()).unwrap();
        assert_eq!(values.len(), 3);
        assert_eq!(values["DATABASE_URL"], "for-tests");
        assert_eq!(values["PERSUADER_SERVER_DATA_DIR"], "data9");
        assert!(std::fs::read_to_string(path(folder.path())).unwrap().contains("# mine"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = path(folder.path()).metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }
}
