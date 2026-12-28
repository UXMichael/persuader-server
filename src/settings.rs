//! Settings that all servers of an installation share: `persuader-server setup` saves them in the database, so that a
//! further server needs only its address. Options of the command line and the environment win over them.
//!
//! Client secrets are encrypted with a key (`PERSUADER_SERVER_SECRET_KEY`) that is in the `.env` file of every server
//! and never in the database. A backup of the database is therefore not enough to use them.

use crate::secret::random;
use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use url::Url;

const NONCE: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub public_url: Url,
    /// By the id of the provider. Those that are missing are turned off.
    pub providers: BTreeMap<String, ProviderSettings>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSettings {
    pub url: Url,
    pub client_id: String,
    /// Encrypted, see [`SecretKey::seal`].
    pub client_secret: String,
}

/// Encrypts the client secrets with AES-256-GCM.
pub struct SecretKey(Aes256Gcm);

impl SecretKey {
    /// A new key as text.
    pub fn generate() -> Result<String> {
        random()
    }

    pub fn parse(text: &str) -> Result<Self> {
        let bytes = URL_SAFE_NO_PAD.decode(text.trim()).ok().filter(|bytes| bytes.len() == 32);
        let bytes = bytes.context("the secret key must have 43 letters and digits")?;
        Ok(Self(Aes256Gcm::new_from_slice(&bytes).map_err(|_| anyhow!("the secret key has a wrong length"))?))
    }

    /// `provider` belongs to the secret: moved to another one it cannot be read.
    pub fn seal(&self, provider: &str, secret: &str) -> Result<String> {
        let nonce = URL_SAFE_NO_PAD.decode(random()?)?[..NONCE].to_vec();
        let payload = Payload { msg: secret.as_bytes(), aad: provider.as_bytes() };
        let sealed = self.0.encrypt(&nonce_of(&nonce)?, payload).map_err(|_| anyhow!("encryption failed"))?;
        Ok(URL_SAFE_NO_PAD.encode([nonce, sealed].concat()))
    }

    pub fn open(&self, provider: &str, sealed: &str) -> Result<String> {
        let bytes = URL_SAFE_NO_PAD.decode(sealed)?;
        ensure!(bytes.len() > NONCE, "the client secret of {provider} is damaged");
        let (nonce, sealed) = bytes.split_at(NONCE);
        let payload = Payload { msg: sealed, aad: provider.as_bytes() };
        let secret = self.0.decrypt(&nonce_of(nonce)?, payload).map_err(|_| {
            anyhow!("the secret key does not fit the client secret of {provider} in the database")
        })?;
        Ok(String::from_utf8(secret)?)
    }
}

fn nonce_of(bytes: &[u8]) -> Result<Nonce<aes_gcm::aead::consts::U12>> {
    Nonce::try_from(bytes).map_err(|_| anyhow!("a wrong nonce"))
}

impl Settings {
    /// Whether the key is that of this installation.
    pub fn fits(&self, key: &SecretKey) -> bool {
        self.providers.iter().all(|(id, provider)| key.open(id, &provider.client_secret).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_opens_only_with_its_key_and_for_its_provider() {
        let key = SecretKey::parse(&SecretKey::generate().unwrap()).unwrap();
        let sealed = key.seal("keycloak", "geheim").unwrap();
        assert!(!sealed.contains("geheim"));
        assert_eq!(key.open("keycloak", &sealed).unwrap(), "geheim");
        assert!(key.open("github", &sealed).is_err());
        assert!(key.open("keycloak", "AAAA").is_err());
        let other = SecretKey::parse(&SecretKey::generate().unwrap()).unwrap();
        assert!(other.open("keycloak", &sealed).is_err());
        assert_ne!(sealed, key.seal("keycloak", "geheim").unwrap());
        assert!(SecretKey::parse("short").is_err());
    }
}
