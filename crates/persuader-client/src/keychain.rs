//! Where the tokens are: in the keychain of the system (Windows Credential Manager, macOS Keychain, Secret Service
//! on Linux). Linux without a desktop, for example WSL, often has none.

use crate::DeviceKey;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use url::Url;

const SERVICE: &str = "persuader-server";

/// What proves to a server who the user is.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Secret {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl Secret {
    pub fn device_key(&self) -> Result<Option<DeviceKey>> {
        self.key.as_deref().map(DeviceKey::from_text).transpose()
    }
}

pub(crate) trait Keychain {
    /// None when there is nothing for this server.
    fn get(&self, url: &Url) -> Result<Option<Secret>>;
    fn set(&self, url: &Url, secret: &Secret) -> Result<()>;
    fn delete(&self, url: &Url) -> Result<()>;
}

pub(crate) struct System;

fn entry(url: &Url) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, url.as_str()).context("there is no keychain")
}

impl Keychain for System {
    fn get(&self, url: &Url) -> Result<Option<Secret>> {
        match entry(url)?.get_password() {
            Ok(text) => Ok(Some(serde_json::from_str(&text).context("the keychain holds something else")?)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error).context("could not read the keychain"),
        }
    }

    fn set(&self, url: &Url, secret: &Secret) -> Result<()> {
        entry(url)?.set_password(&serde_json::to_string(secret)?).context("could not write to the keychain")
    }

    fn delete(&self, url: &Url) -> Result<()> {
        match entry(url)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error).context("could not write to the keychain"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses the keychain of this computer"]
    fn live_keychain_keeps_a_secret() {
        let url = Url::parse("https://persuader-client-test.invalid").unwrap();
        let key = DeviceKey::new().unwrap().to_text();
        System.set(&url, &Secret { token: "t".into(), key: Some(key.clone()) }).unwrap();
        let secret = System.get(&url).unwrap().unwrap();
        assert_eq!((secret.token.as_str(), secret.key), ("t", Some(key)));
        System.delete(&url).unwrap();
        assert!(System.get(&url).unwrap().is_none());
        System.delete(&url).unwrap();
    }
}
