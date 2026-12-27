//! The user's servers. The file `servers.json` has their addresses, the keychain of the system their tokens. Only
//! where there is no keychain do the tokens stay in the file, which on Unix nobody else can read.

use crate::{
    DeviceKey,
    keychain::{Keychain, Secret, System},
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};
use url::Url;

#[derive(Clone)]
pub struct Server {
    pub url: Url,
    /// None after signing out, or when the keychain is locked.
    pub token: Option<String>,
    /// The token is bound to it.
    pub key: Option<DeviceKey>,
    in_keychain: bool,
}

impl Server {
    pub fn new(url: Url, token: Option<String>, key: Option<DeviceKey>) -> Self {
        Self { url, token, key, in_keychain: false }
    }

    /// Whether the token is in the keychain and not in the file. New ones get there with `Servers::save`.
    pub fn in_keychain(&self) -> bool {
        self.in_keychain
    }

    fn secret(&self) -> Option<Secret> {
        let token = self.token.clone()?;
        Some(Secret { token, key: self.key.as_ref().map(DeviceKey::to_text) })
    }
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

#[derive(Debug, Clone, Default)]
pub struct Servers {
    pub servers: Vec<Server>,
    /// Their tokens leave the keychain with the next `save`.
    removed: Vec<Url>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    servers: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    url: Url,
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    secret: Option<Secret>,
}

impl Servers {
    /// Without the file there are no servers. Tokens that an earlier version left in the file move to the keychain.
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_with(path, &System)
    }

    /// Replaces the file at once.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.save_with(path, &System)
    }

    fn load_with(path: &Path, keychain: &dyn Keychain) -> Result<Self> {
        let reading = || format!("could not read {}", path.display());
        let file: File = match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).with_context(reading)?,
            Err(error) if error.kind() == ErrorKind::NotFound => File::default(),
            Err(error) => return Err(error).with_context(reading),
        };
        let mut servers = Self::default();
        for Entry { url, secret } in file.servers {
            let in_keychain = secret.is_none();
            // Who cannot read the keychain has to sign in again; the list of servers stays usable.
            let secret = secret.or_else(|| keychain.get(&url).ok().flatten());
            let key = secret.as_ref().map(Secret::device_key).transpose().with_context(reading)?.flatten();
            let token = secret.map(|secret| secret.token);
            servers.servers.push(Server { in_keychain: in_keychain && token.is_some(), url, token, key });
        }
        if servers.protect(keychain) {
            servers.write(path)?;
        }
        Ok(servers)
    }

    fn save_with(&mut self, path: &Path, keychain: &dyn Keychain) -> Result<()> {
        self.protect(keychain);
        for url in self.removed.drain(..) {
            // The server is forgotten also when the keychain is locked.
            let _ = keychain.delete(&url);
        }
        self.write(path)
    }

    /// Moves tokens to the keychain and says whether one did.
    fn protect(&mut self, keychain: &dyn Keychain) -> bool {
        let mut moved = false;
        for server in self.servers.iter_mut().filter(|server| !server.in_keychain) {
            if let Some(secret) = server.secret()
                && keychain.set(&server.url, &secret).is_ok()
            {
                server.in_keychain = true;
                moved = true;
            }
        }
        moved
    }

    fn write(&self, path: &Path) -> Result<()> {
        let entry = |server: &Server| Entry {
            url: server.url.clone(),
            secret: if server.in_keychain { None } else { server.secret() },
        };
        let content = File { servers: self.servers.iter().map(entry).collect() };
        let directory = path.parent().context("the file has no directory")?;
        fs::create_dir_all(directory).with_context(|| format!("could not create {}", directory.display()))?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&serde_json::to_vec_pretty(&content)?)?;
        file.persist(path).with_context(|| format!("could not write {}", path.display()))?;
        Ok(())
    }

    pub fn find(&self, url: &Url) -> Option<&Server> {
        self.servers.iter().find(|server| server.url == *url)
    }

    /// Adds a server or replaces its token.
    pub fn set(&mut self, server: Server) {
        self.removed.retain(|url| *url != server.url);
        match self.servers.iter_mut().find(|known| known.url == server.url) {
            Some(known) => *known = server,
            None => self.servers.push(server),
        }
    }

    pub fn remove(&mut self, url: &Url) {
        self.servers.retain(|server| server.url != *url);
        self.removed.push(url.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;
    use std::{cell::RefCell, collections::HashMap};

    /// None is a system without a keychain.
    struct Fake(Option<RefCell<HashMap<Url, Secret>>>);

    impl Fake {
        fn entries(&self) -> Result<&RefCell<HashMap<Url, Secret>>> {
            self.0.as_ref().context("there is no keychain")
        }
    }

    impl Keychain for Fake {
        fn get(&self, url: &Url) -> Result<Option<Secret>> {
            Ok(self.entries()?.borrow().get(url).cloned())
        }
        fn set(&self, url: &Url, secret: &Secret) -> Result<()> {
            self.entries()?.borrow_mut().insert(url.clone(), secret.clone());
            Ok(())
        }
        fn delete(&self, url: &Url) -> Result<()> {
            match self.entries()?.borrow_mut().remove(url) {
                Some(_) => Ok(()),
                None => bail!("nothing to delete"),
            }
        }
    }

    fn url() -> Url {
        Url::parse("https://a.example").unwrap()
    }

    #[test]
    fn tokens_are_in_the_keychain_and_not_in_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state/servers.json");
        let keychain = Fake(Some(RefCell::default()));
        let mut servers = Servers::load_with(&path, &keychain).unwrap();
        servers.set(Server::new(url(), None, None));
        servers.set(Server::new(url(), Some("secret".into()), Some(DeviceKey::new().unwrap())));
        servers.save_with(&path, &keychain).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("secret"));

        let mut servers = Servers::load_with(&path, &keychain).unwrap();
        assert_eq!(servers.servers.len(), 1);
        let server = servers.find(&url()).unwrap();
        assert_eq!(server.token.as_deref(), Some("secret"));
        assert!(server.in_keychain() && server.key.is_some());
        assert!(!format!("{servers:?}").contains("secret"));

        // A keychain that is locked for a moment loses nothing.
        let mut locked = Servers::load_with(&path, &Fake(None)).unwrap();
        assert!(locked.find(&url()).unwrap().token.is_none());
        locked.save_with(&path, &Fake(None)).unwrap();
        assert!(Servers::load_with(&path, &keychain).unwrap().find(&url()).unwrap().token.is_some());

        servers.remove(&url());
        servers.save_with(&path, &keychain).unwrap();
        assert!(keychain.0.unwrap().borrow().is_empty());
    }

    #[test]
    fn without_a_keychain_the_tokens_stay_in_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("servers.json");
        let mut servers = Servers::default();
        servers.set(Server::new(url(), Some("secret".into()), None));
        servers.save_with(&path, &Fake(None)).unwrap();
        let servers = Servers::load_with(&path, &Fake(None)).unwrap();
        assert_eq!(servers.find(&url()).unwrap().token.as_deref(), Some("secret"));
        assert!(!servers.find(&url()).unwrap().in_keychain());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn tokens_of_the_first_version_move_to_the_keychain() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("servers.json");
        fs::write(&path, r#"{"servers":[{"url":"https://a.example/","token":"secret"}]}"#).unwrap();
        let keychain = Fake(Some(RefCell::default()));
        for _ in 0..2 {
            let servers = Servers::load_with(&path, &keychain).unwrap();
            assert_eq!(servers.find(&url()).unwrap().token.as_deref(), Some("secret"));
            assert!(!fs::read_to_string(&path).unwrap().contains("secret"));
        }
    }
}
