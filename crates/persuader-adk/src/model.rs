//! Connects the model that the config names, with the same names, profiles and keys as persuader: `llm` of the config, the
//! model library `models.json`, and the list of providers with their addresses and variables. Both programs use
//! `target` and `connect` of persuader-models for it.

use adk_core::Llm;
use anyhow::{Context, Result, ensure};
use persuader_models::alias::resolve_model;
use persuader_models::config::LlmConfig;
use persuader_models::connect::connect;
use persuader_models::info::{ModelInfo, cache_path};
use persuader_models::library::{CLAUDE_CLI, LIBRARY_FILE, Library};
use persuader_models::price::Price;
use persuader_models::target::{Target, target};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

const DEFAULT_MODEL: &str = "ollama/qwen2.5-coder:7b";
/// Seconds that a model may say nothing: local ones read a long prompt first.
const IDLE: u64 = 600;

/// A model that is ready.
#[derive(Clone)]
pub struct Model {
    /// As the user named it.
    pub name: String,
    pub llm: Arc<dyn Llm>,
    pub price: Option<Price>,
    /// Tokens, if known.
    pub window: Option<usize>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<i32>,
}

/// Where models come from.
pub struct Models {
    config: LlmConfig,
    pub library: Library,
    info: ModelInfo,
    /// For tests: the model that answers, whatever its name.
    fixed: Option<Arc<dyn Llm>>,
}

impl Models {
    /// `config` is the whole config; the library lies next to the user's own one in `folder`.
    pub fn new(config: &Value, folder: &Path, fixed: Option<Arc<dyn Llm>>) -> Result<Self> {
        let mut llm: LlmConfig = match &config["llm"] {
            Value::Null => LlmConfig::default(),
            section => {
                let mut section = section.clone();
                // Its own name for the same.
                if let Some(map) = section.as_object_mut()
                    && let Some(extra) = map.remove("extra_headers")
                {
                    map.entry("headers").or_insert(extra);
                }
                serde_json::from_value(section).context("invalid `llm` in the config")?
            }
        };
        let text = |key: &str| config[key].as_str().map(str::to_owned);
        llm.api_key = text("api-key").or(llm.api_key);
        llm.base_url = text("api-base").or(llm.base_url).filter(|url| !url.trim().is_empty());
        let library = Library::load(&folder.join(LIBRARY_FILE))?;
        let mut info = ModelInfo::default();
        // What persuader or the workbench has downloaded; without it prices and sizes may be missing.
        if let Some(path) = cache_path().filter(|path| path.is_file()) {
            let _ = info.merge_file(&path);
        }
        library.extend(&mut info)?;
        Ok(Self { config: llm, library, info, fixed })
    }

    /// The model of the config.
    pub fn default_name(&self, config: &Value) -> String {
        let named = config["model"].as_str().unwrap_or(&self.config.model).trim();
        resolve_model(if named.is_empty() { DEFAULT_MODEL } else { named })
    }

    fn target(&self, name: &str, variable: impl Fn(&str) -> Option<String>) -> Result<(Target, LlmConfig)> {
        let (id, mut config) = self.library.route(name, &self.config)?;
        ensure!(
            id.split('/').next() != Some(CLAUDE_CLI),
            "the ADK agent cannot use the Claude CLI; choose a model with an API"
        );
        // The limit of the config is meant for a whole answer, and would be too short between two parts of a slow one.
        config.timeout_secs = Some(config.timeout_secs.unwrap_or(IDLE).max(IDLE));
        Ok((target(&id, &config, variable)?, config))
    }

    pub fn connect(&self, name: &str) -> Result<Model> {
        let name = resolve_model(name);
        let model = |llm, config: &LlmConfig| Model {
            llm,
            price: self.library.price(&self.info, &name, self.config.base_url.as_deref()),
            window: self.info.context_window(&name),
            temperature: config.temperature.map(|it| it as f32),
            max_tokens: config.max_tokens.and_then(|it| i32::try_from(it).ok()),
            name: name.clone(),
        };
        if let Some(llm) = &self.fixed {
            return Ok(model(Arc::clone(llm), &self.config));
        }
        let unusable = || format!("the model `{name}` cannot be used");
        let (target, config) = self.target(&name, |name| std::env::var(name).ok()).with_context(unusable)?;
        let llm = connect(&target, &config).with_context(unusable)?;
        Ok(model(llm, &config))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn models(config: Value, library: Value) -> Models {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(LIBRARY_FILE), library.to_string()).unwrap();
        Models::new(&config, temp.path(), None).unwrap()
    }

    fn target(models: &Models, name: &str) -> (String, String, String, Option<String>) {
        let variable = |name: &str| (name == "MISTRAL_API_KEY").then(|| "m".to_owned());
        let (target, _) = models.target(name, variable).unwrap();
        (target.provider, target.model, target.url, target.key)
    }

    #[test]
    fn models_go_to_their_provider_or_the_server_of_the_user() {
        let plain = models(json!({}), json!({}));
        let (provider, model, url, key) = target(&plain, "mistral/devstral");
        assert_eq!((provider.as_str(), model.as_str(), key.as_deref()), ("mistral", "devstral", Some("m")));
        assert_eq!(url, "https://api.mistral.ai/v1");
        assert!(plain.target("unknown", |_| None).is_err());
        assert_eq!(plain.default_name(&json!({ "model": "sonnet" })), "anthropic/claude-sonnet-4-6");
        assert_eq!(plain.default_name(&json!({})), DEFAULT_MODEL);

        let own = models(json!({ "llm": { "base_url": "http://lab:1234/v1/" } }), json!({}));
        let (provider, model, url, _) = target(&own, "meta-llama/Llama-3");
        assert_eq!((provider.as_str(), model.as_str()), ("openai", "meta-llama/Llama-3"));
        assert_eq!(url, "http://lab:1234/v1");
    }

    #[test]
    fn a_profile_gets_no_key_of_another_server() {
        let library =
            json!({ "profiles": { "lab": { "provider": "mistral", "base_url": "http://lab/v1" } } });
        let models = models(json!({ "api-key": "secret" }), library);
        let (provider, model, url, key) = target(&models, "lab/devstral");
        assert_eq!((provider.as_str(), model.as_str(), key), ("mistral", "devstral", None));
        assert_eq!(url, "http://lab/v1");
    }

    #[test]
    fn providers_of_the_config_and_its_limits_count() {
        let llm = json!({
            "providers": [{ "name": "mine", "base_url": "http://mine/v1", "auth_header": "x-key" }],
            "blocked_networks": ["10.0.0.0/8"], "max_retries": 0, "timeout_secs": 60, "api_key": "k",
        });
        let models = models(json!({ "llm": llm }), json!({}));
        let (target, config) = models.target("mine/big", |_| None).unwrap();
        assert_eq!((target.model.as_str(), target.url.as_str()), ("big", "http://mine/v1"));
        assert_eq!(target.auth_header.as_deref(), Some("x-key"));
        assert_eq!((config.max_retries, config.timeout_secs), (Some(0), Some(IDLE)));
        assert!(config.blocked_networks.is_some() && models.connect("mine/big").is_ok());
    }

    #[test]
    fn what_cannot_be_used_says_why() {
        let models = models(json!({ "llm": { "load_env": false } }), json!({}));
        let error = |name: &str| format!("{:#}", models.connect(name).err().unwrap());
        assert!(error("claude-cli/sonnet").contains("Claude CLI"));
        assert!(error("anthropic/claude-x").contains("API key"));
        assert!(error("bedrock/x").contains("has no address"), "{}", error("bedrock/x"));
        assert!(models.connect("ollama/qwen3").is_ok());
    }
}
