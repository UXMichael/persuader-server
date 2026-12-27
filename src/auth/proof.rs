//! Proofs of the device key that a token is bound to (DPoP, RFC 9449): a signature for one method, address and
//! moment in the header `DPoP`. A token that somebody has copied is worth nothing without the key.
//!
//! The token itself names its key, as `<random>.<thumbprint>`. Its hash in the database covers both, so nobody can
//! exchange the key. The server keeps no list of the proofs it has seen: one can be repeated for `LIFETIME`
//! seconds, but only by somebody who can already read the encrypted connection, and only for the same address.

use crate::{error::ApiError, secret};
use axum::http::{HeaderMap, Method};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use serde::{Deserialize, de::DeserializeOwned};
use url::Url;

/// How far the clocks of tool and server may be apart, in seconds.
const LIFETIME: u64 = 60;

#[derive(Deserialize)]
struct Header {
    typ: String,
    alg: String,
    jwk: Jwk,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    crv: String,
    x: String,
    y: String,
}

#[derive(Deserialize)]
struct Claims {
    htm: String,
    htu: String,
    iat: i64,
    ath: Option<String>,
}

/// The thumbprint of the key that a token is bound to.
pub fn key_of(token: &str) -> Option<&str> {
    token.split_once('.').map(|(_, thumbprint)| thumbprint)
}

/// What a proof has to be for.
pub struct Expected<'a> {
    pub method: &'a Method,
    pub public_url: &'a Url,
    pub path: &'a str,
    /// None while the tool asks for its token.
    pub token: Option<&'a str>,
    /// In seconds.
    pub now: i64,
}

/// Checks the proof of a request and returns the thumbprint of its key; None when there is no proof.
pub fn check(headers: &HeaderMap, expected: &Expected) -> Result<Option<String>, ApiError> {
    let mut proofs = headers.get_all("dpop").iter();
    let Some(proof) = proofs.next() else { return Ok(None) };
    if proofs.next().is_some() {
        return Err(ApiError::SignInRequired);
    }
    let (thumbprint, claims) = proof.to_str().ok().and_then(verified).ok_or(ApiError::SignInRequired)?;
    let address = format!("{}{}", expected.public_url.as_str().trim_end_matches('/'), expected.path);
    if claims.htm != expected.method.as_str()
        || claims.htu != address
        || claims.ath != expected.token.map(secret::challenge)
    {
        return Err(ApiError::SignInRequired);
    }
    if claims.iat.abs_diff(expected.now) > LIFETIME {
        return Err(ApiError::ProofExpired);
    }
    Ok(Some(thumbprint))
}

/// The thumbprint of the key (RFC 7638) and the claims, if the signature is right.
fn verified(proof: &str) -> Option<(String, Claims)> {
    let (signed, signature) = proof.rsplit_once('.')?;
    let (header, claims) = signed.split_once('.')?;
    let Header { typ, alg, jwk } = decode(header)?;
    if typ != "dpop+jwt" || alg != "ES256" || jwk.kty != "EC" || jwk.crv != "P-256" {
        return None;
    }
    let (x, y) = (URL_SAFE_NO_PAD.decode(&jwk.x).ok()?, URL_SAFE_NO_PAD.decode(&jwk.y).ok()?);
    if x.len() != 32 || y.len() != 32 {
        return None;
    }
    let key = VerifyingKey::from_sec1_bytes(&[&[4], &x[..], &y[..]].concat()).ok()?;
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).ok()?).ok()?;
    key.verify(signed.as_bytes(), &signature).ok()?;
    // x and y are base64url, so nothing in them needs to be escaped.
    let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#, jwk.x, jwk.y);
    Some((secret::challenge(&canonical), decode(claims)?))
}

fn decode<T: DeserializeOwned>(part: &str) -> Option<T> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of RFC 9449, section 4.1, with a key that a widely used library has made.
    const EXAMPLE: &str = "eyJ0eXAiOiJkcG9wK2p3dCIsImFsZyI6IkVTMjU2IiwiandrIjp7Imt0eSI6IkVDIiwieCI6Imw4dEZyaHgtMzR0VjNoUklDUkRZOXpDa0RscEJoRjQyVVFVZldWQVdCRnMiLCJ5IjoiOVZFNGpmX09rX282NHpiVFRsY3VOSmFqSG10NnY5VERWclUwQ2R2R1JEQSIsImNydiI6IlAtMjU2In19.eyJqdGkiOiItQndDM0VTYzZhY2MybFRjIiwiaHRtIjoiUE9TVCIsImh0dSI6Imh0dHBzOi8vc2VydmVyLmV4YW1wbGUuY29tL3Rva2VuIiwiaWF0IjoxNTYyMjYyNjE2fQ.2-GxA6T8lP4vfrg8v-FdWP0A0zdrj8igiMLvqRMUvwnQg4PtFLbdLXiOSsX0x7NVY-FNyJK70nfbV37xRZT3Lg";

    fn check_at(proof: &str, method: Method, host: &str, now: i64) -> Result<Option<String>, ApiError> {
        let mut headers = HeaderMap::new();
        headers.insert("dpop", proof.parse().unwrap());
        let public_url = Url::parse(host).unwrap();
        check(
            &headers,
            &Expected { method: &method, public_url: &public_url, path: "/token", token: None, now },
        )
    }

    #[test]
    fn the_example_of_rfc_9449_is_accepted_only_for_its_request() {
        let (host, now) = ("https://server.example.com", 1562262616);
        // The thumbprint is in section 6.1 of the RFC.
        let key = check_at(EXAMPLE, Method::POST, host, now + 59).ok().flatten();
        assert_eq!(key.as_deref(), Some("0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I"));

        assert!(check_at(EXAMPLE, Method::GET, host, now).is_err());
        assert!(check_at(EXAMPLE, Method::POST, "https://evil.example", now).is_err());
        assert!(matches!(check_at(EXAMPLE, Method::POST, host, now + 61), Err(ApiError::ProofExpired)));
        let forged = EXAMPLE.replace(".2-GxA6", ".3-GxA6");
        assert!(check_at(&forged, Method::POST, host, now).is_err());
        assert!(check_at("a.b.c", Method::POST, host, now).is_err());
    }
}
