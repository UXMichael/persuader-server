//! Checks an environment profile: its name and its part of a persuader config.

use crate::error::{ApiError, ApiResult, Issue};
use anyhow::{Context, Result, anyhow};
use serde_json::Value;
use std::sync::LazyLock;

const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 500;
const MAX_ISSUES: usize = 20;

static SCHEMA: LazyLock<Result<jsonschema::Validator>> = LazyLock::new(|| {
    let schema =
        serde_json::from_str(persuader_config::CONFIG_SCHEMA).context("the config schema is no JSON")?;
    jsonschema::draft202012::new(&schema).map_err(|error| anyhow!("the config schema is wrong: {error}"))
});

/// Also for teams, projects and boards.
pub fn check_names(name: &str, description: &str) -> Vec<Issue> {
    let mut issues = Vec::new();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        issues.push(Issue { path: "name".into(), message: format!("Must have 1 to {MAX_NAME} characters.") });
    }
    if description.chars().count() > MAX_DESCRIPTION {
        issues.push(Issue {
            path: "description".into(),
            message: format!("Must have at most {MAX_DESCRIPTION} characters."),
        });
    }
    issues
}

pub fn check(name: &str, description: &str, config: &Value) -> ApiResult<()> {
    let mut issues = check_names(name, description);
    let schema = SCHEMA.as_ref().map_err(|error| anyhow!("{error:#}"))?;
    issues.extend(
        schema
            .iter_errors(config)
            .take(MAX_ISSUES)
            .map(|error| Issue { path: error.instance_path().to_string(), message: error.to_string() }),
    );
    find_keys(config, "", &mut issues);
    if issues.is_empty() { Ok(()) } else { Err(ApiError::Invalid(issues)) }
}

/// API keys do not belong into a profile: every program that is signed in could read them.
fn find_keys(value: &Value, path: &str, issues: &mut Vec<Issue>) {
    match value {
        Value::Object(entries) => {
            for (key, value) in entries {
                let path = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
                if matches!(key.as_str(), "api-key" | "api_key") {
                    issues.push(Issue {
                        path,
                        message:
                            "API keys are not stored here. Set the environment variable of the provider."
                                .into(),
                    });
                } else {
                    find_keys(value, &path, issues);
                }
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                find_keys(item, &format!("{path}/{index}"), issues);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn issues(config: Value) -> Vec<String> {
        match check("Work", "", &config) {
            Ok(()) => vec![],
            Err(ApiError::Invalid(issues)) => issues.into_iter().map(|issue| issue.path).collect(),
            Err(error) => panic!("{error:?}"),
        }
    }

    #[test]
    fn a_config_follows_the_schema_of_persuader() {
        assert!(issues(json!({})).is_empty());
        assert!(
            issues(
                json!({ "chat-mode": "ask", "mcp_servers": { "x": { "url": "https://example.com/mcp" } } })
            )
            .is_empty()
        );
        assert_eq!(issues(json!({ "chat-mode": "dance" })), ["/chat-mode"]);
        assert_eq!(issues(json!([])), [""]);
        assert!(!issues(json!({ "no-such-option": 1 })).is_empty());
    }

    #[test]
    fn api_keys_are_refused_wherever_they_are() {
        assert_eq!(issues(json!({ "api-key": "x" })), ["/api-key"]);
        assert_eq!(issues(json!({ "llm": { "api_key": "x" } })), ["/llm/api_key"]);
    }

    #[test]
    fn a_name_is_needed() {
        assert!(matches!(check("", "", &json!({})), Err(ApiError::Invalid(_))));
    }
}
