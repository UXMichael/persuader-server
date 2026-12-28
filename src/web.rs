//! The web interface: from a directory, or in a release from the program itself, so that an update of the program
//! is complete.

use axum::Router;
use std::path::Path;
use tower_http::services::{ServeDir, ServeFile};

/// Where `pnpm --dir web build` puts it.
const BUILT: &str = "web/dist";

/// Answers what no other route does. The pages of the interface have addresses of their own, so every unknown one
/// gets `index.html`.
pub fn serve<S: Clone + Send + Sync + 'static>(directory: Option<&Path>) -> Router<S> {
    #[cfg(feature = "bundled-web")]
    if directory.is_none() {
        return Router::new().fallback(bundled::file);
    }
    let directory = directory.unwrap_or(Path::new(BUILT));
    Router::new()
        .fallback_service(ServeDir::new(directory).fallback(ServeFile::new(directory.join("index.html"))))
}

/// Says so in the log when there is nothing to serve.
pub fn check(directory: Option<&Path>) {
    if cfg!(feature = "bundled-web") && directory.is_none() {
        return;
    }
    let directory = directory.unwrap_or(Path::new(BUILT));
    if !directory.join("index.html").is_file() {
        tracing::warn!("no web interface in {}: build it with `pnpm --dir web build`", directory.display());
    }
}

#[cfg(feature = "bundled-web")]
mod bundled {
    use axum::{
        http::{HeaderMap, Method, StatusCode, Uri, header},
        response::{IntoResponse, Response},
    };

    #[derive(rust_embed::Embed)]
    #[folder = "web/dist"]
    struct Files;

    pub async fn file(method: Method, uri: Uri, headers: HeaderMap) -> Response {
        if !matches!(method, Method::GET | Method::HEAD) {
            return StatusCode::METHOD_NOT_ALLOWED.into_response();
        }
        let path = uri.path().trim_start_matches('/');
        let found = Files::get(path).map(|file| (path, file));
        let Some((path, file)) = found.or_else(|| Files::get("index.html").map(|file| ("index.html", file)))
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let hash: String = file.metadata.sha256_hash().iter().map(|byte| format!("{byte:02x}")).collect();
        let tag = format!("\"{hash}\"");
        // The names of the files below assets/ change with their content.
        let cache =
            if path.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
        let answer = [(header::ETAG, tag.clone()), (header::CACHE_CONTROL, cache.to_owned())];
        if headers.get(header::IF_NONE_MATCH).is_some_and(|known| known.as_bytes() == tag.as_bytes()) {
            return (StatusCode::NOT_MODIFIED, answer).into_response();
        }
        let kind = mime_guess::from_path(path).first_or_octet_stream().to_string();
        (answer, [(header::CONTENT_TYPE, kind)], file.data.into_owned()).into_response()
    }
}
