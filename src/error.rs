//! What a request answers when it fails: `{"error": code, "message": text}`.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::json;

pub type ApiResult<T> = Result<T, ApiError>;

/// A mistake in a value of the request.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Issue {
    /// `name`, or the path of a config value, such as `/mcp_servers/github`.
    pub path: String,
    pub message: String,
}

#[derive(Debug)]
pub enum ApiError {
    SignInRequired,
    /// The clocks of tool and server are too far apart; the answer has the time of the server.
    ProofExpired,
    /// The account waits for an administrator or is blocked.
    NotActive,
    Forbidden,
    NotFound,
    /// Somebody else changed the entry in the meantime.
    Outdated,
    NameTaken,
    /// The provider has no client id or secret.
    ProviderNotReady,
    /// The list of releases cannot be loaded.
    UpdatesUnreachable,
    BadRequest(&'static str),
    Invalid(Vec<Issue>),
    /// A plugin does not allow the change.
    Refused {
        plugin: String,
        reason: String,
    },
    /// The plugin that should check the change; the reason is in the log.
    PluginFailed(String),
    Internal(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(error: E) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        use ApiError::*;
        let (status, code, message) = match self {
            SignInRequired => (StatusCode::UNAUTHORIZED, "sign_in_required", "Sign in first."),
            ProofExpired => {
                let body =
                    json!({ "error": "proof_expired", "message": "The clock of this device is wrong." });
                // persuader-client reads these and tries again.
                let headers = [
                    ("x-persuader-proof", "expired".to_owned()),
                    ("date", chrono::Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string()),
                ];
                return (StatusCode::UNAUTHORIZED, headers, Json(body)).into_response();
            }
            NotActive => {
                (StatusCode::FORBIDDEN, "not_active", "An administrator has to activate the account.")
            }
            Forbidden => (StatusCode::FORBIDDEN, "forbidden", "Not allowed."),
            NotFound => (StatusCode::NOT_FOUND, "not_found", "Not found."),
            Outdated => (StatusCode::CONFLICT, "outdated", "The entry was changed in the meantime."),
            NameTaken => (StatusCode::CONFLICT, "name_taken", "There is already an entry with this name."),
            ProviderNotReady => (StatusCode::CONFLICT, "provider_not_ready", "The provider is not set up."),
            UpdatesUnreachable => {
                (StatusCode::BAD_GATEWAY, "updates_unreachable", "The server could not ask for updates.")
            }
            BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            Invalid(issues) => {
                let body =
                    json!({ "error": "invalid", "message": "Some values are wrong.", "issues": issues });
                return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
            }
            // The plugin has a key of its own, so that the interface can word the rest.
            Refused { plugin, reason } => {
                let body = json!({ "error": "refused", "message": reason, "plugin": plugin });
                return (StatusCode::CONFLICT, Json(body)).into_response();
            }
            PluginFailed(plugin) => {
                let message = format!("The plugin {plugin} failed, so nothing was changed.");
                let body = json!({ "error": "plugin_failed", "message": message, "plugin": plugin });
                return (StatusCode::CONFLICT, Json(body)).into_response();
            }
            Internal(error) => {
                // The details may name hosts or tables, so they stay in the log.
                tracing::error!("{error:#}");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal", "The server could not answer.")
            }
        };
        (status, Json(json!({ "error": code, "message": message }))).into_response()
    }
}
