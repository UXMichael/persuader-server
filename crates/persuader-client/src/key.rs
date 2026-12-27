//! The key of this device for one server, for servers that ask for it (`PERSUADER_SERVER_DEVICE_KEYS`). The token
//! is then bound to the key, and every request carries a signature of its own (DPoP, RFC 9449): a stolen token
//! alone is worth nothing. `src/auth/proof.rs` of the server checks the signatures.

use crate::login::random;
use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use rand::{TryRngCore, rngs::OsRng};
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;

#[derive(Clone)]
pub struct DeviceKey(SigningKey);

impl DeviceKey {
    /// Every server gets a key of its own, so that servers cannot recognise a device together.
    pub fn new() -> Result<Self> {
        let mut bytes = [0u8; 32];
        OsRng.try_fill_bytes(&mut bytes)?;
        Self::from_bytes(&bytes)
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(Self(SigningKey::from_slice(bytes).ok().context("this is no device key")?))
    }

    pub(crate) fn from_text(text: &str) -> Result<Self> {
        Self::from_bytes(&URL_SAFE_NO_PAD.decode(text).context("this is no device key")?)
    }

    pub(crate) fn to_text(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0.to_bytes())
    }

    /// The header `DPoP` of one request. `token` is missing while the tool asks for one; `now` is the time of the
    /// server in seconds.
    pub fn proof(&self, method: &str, url: &Url, token: Option<&str>, now: i64) -> Result<String> {
        let point = self.0.verifying_key().to_sec1_point(false);
        let part = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
        let (x, y) = (&point.as_bytes()[1..33], &point.as_bytes()[33..]);
        let header = json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": { "kty": "EC", "crv": "P-256", "x": part(x), "y": part(y) },
        });
        let mut address = url.clone();
        address.set_query(None);
        address.set_fragment(None);
        let mut claims = json!({ "jti": random()?, "htm": method, "htu": address.as_str(), "iat": now });
        if let Some(token) = token {
            claims["ath"] = part(&Sha256::digest(token.as_bytes())).into();
        }
        let signed =
            format!("{}.{}", part(header.to_string().as_bytes()), part(claims.to_string().as_bytes()));
        let signature: Signature = self.0.sign(signed.as_bytes());
        Ok(format!("{signed}.{}", part(&signature.to_bytes())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_survives_being_stored() {
        let key = DeviceKey::new().unwrap();
        let copy = DeviceKey::from_text(&key.to_text()).unwrap();
        assert!(key.0 == copy.0);
        assert!(DeviceKey::from_text("AAAA").is_err());
    }
}
