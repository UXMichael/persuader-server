//! The file with the user's servers and tokens.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};
use url::Url;

#[derive(Clone, Serialize, Deserialize)]
pub struct Server {
    pub url: Url,
    /// None after signing out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// Never the token, which would end up in logs.
impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("url", &self.url.as_str())
            .field("signed_in", &self.token.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Servers {
    #[serde(default)]
    pub servers: Vec<Server>,
}

impl Servers {
    /// Without the file there are no servers.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("could not read {}", path.display()))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("could not read {}", path.display())),
        }
    }

    /// Replaces the file at once; on Unix only the user may read it.
    pub fn save(&self, path: &Path) -> Result<()> {
        let directory = path.parent().context("the file has no directory")?;
        fs::create_dir_all(directory).with_context(|| format!("could not create {}", directory.display()))?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.persist(path).with_context(|| format!("could not write {}", path.display()))?;
        Ok(())
    }

    pub fn find(&self, url: &Url) -> Option<&Server> {
        self.servers.iter().find(|server| server.url == *url)
    }

    /// Adds a server or replaces its token.
    pub fn set(&mut self, server: Server) {
        match self.servers.iter_mut().find(|known| known.url == server.url) {
            Some(known) => *known = server,
            None => self.servers.push(server),
        }
    }

    pub fn remove(&mut self, url: &Url) {
        self.servers.retain(|server| server.url != *url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_kept_with_their_tokens() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state/servers.json");
        let mut servers = Servers::load(&path).unwrap();
        let url = Url::parse("https://a.example").unwrap();
        servers.set(Server { url: url.clone(), token: None });
        servers.set(Server { url: url.clone(), token: Some("secret".into()) });
        servers.save(&path).unwrap();

        let mut servers = Servers::load(&path).unwrap();
        assert_eq!(servers.servers.len(), 1);
        assert_eq!(servers.find(&url).unwrap().token.as_deref(), Some("secret"));
        assert!(!format!("{servers:?}").contains("secret"));
        servers.remove(&url);
        assert!(servers.servers.is_empty());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
