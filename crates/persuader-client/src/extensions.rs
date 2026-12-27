//! Extensions that a server offers to the user, and their files.

use crate::{Server, knowledge::read, request};
use anyhow::{Result, ensure};
pub use persuader_package::File;
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Offered {
    pub name: String,
    /// What it consists of: the manifest, `commands`, `skills`, `prompts` and `unknown`.
    pub contents: Value,
    /// Of all files, as persuader computes it for one that is installed.
    pub fingerprint: String,
    pub bytes: u64,
}

/// The files of an extension. They come from others: whoever installs them asks the user before anything works.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Download {
    pub name: String,
    pub fingerprint: String,
    files: Vec<File>,
}

impl Download {
    /// Writes the files into the folder `target`, which must not exist yet, and nowhere else.
    pub fn write(&self, target: &Path) -> Result<()> {
        persuader_package::write(&self.files, target)
    }
}

/// The extensions that the user may get.
pub async fn offered(server: &Server) -> Result<Vec<Offered>> {
    read(request(server, "GET", "/api/v1/extensions", None).await?)
}

pub async fn download(server: &Server, name: &str) -> Result<Download> {
    let plain = |char: char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-';
    ensure!(!name.is_empty() && name.chars().all(plain), "{name:?} is no name of an extension");
    let download: Download =
        read(request(server, "GET", &format!("/api/v1/extensions/{name}/files"), None).await?)?;
    ensure!(download.name == name, "the server sent another extension");
    Ok(download)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Answer;
    use serde_json::json;

    #[tokio::test]
    async fn a_server_cannot_write_outside_of_the_folder() {
        let body = json!({ "name": "kit", "fingerprint": "f", "files": [{ "path": "../x", "content": "" }] });
        let download: Download = read(Answer { status: 200, body }).unwrap();
        let temp = tempfile::tempdir().unwrap();
        assert!(download.write(&temp.path().join("kit")).is_err());
        assert!(!temp.path().join("x").exists());

        let server = Server { url: "http://localhost:1".parse().unwrap(), token: None };
        assert!(super::download(&server, "../me").await.unwrap_err().to_string().contains("no name"));
    }
}
