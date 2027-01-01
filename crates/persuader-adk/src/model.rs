//! Connects the model that the config names, with the same names, profiles and keys as persuader: `llm` of the config, the
//! model library `models.json`, and the providers of liter-llm with their addresses and variables.
//!
//! ADK speaks with Anthropic and Gemini in their own way, and with everybody else through the API of OpenAI, which nearly
//! all offer.

use adk_core::Llm;
use adk_model::anthropic::AnthropicConfig;
use adk_model::{AnthropicClient, GeminiModel, HttpTimeouts, OpenAICompatible, OpenAICompatibleConfig};
use anyhow::{Context, Result, anyhow, bail};
use liter_llm::LlmConfig;
use persuader_models::alias::resolve_model;
use persuader_models::info::{ModelInfo, cache_path};
use persuader_models::library::{CLAUDE_CLI, LIBRARY_FILE, Library};
use persuader_models::price::Price;
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const DEFAULT_MODEL: &str = "ollama/qwen2.5-coder:7b";
const CONNECT: Duration = Duration::from_secs(10);
/// How long a model may say nothing: local ones read a long prompt first.
const IDLE: Duration = Duration::from_secs(600);
/// Anthropic wants a limit with every request.
const ANTHROPIC_OUTPUT: u32 = 16_384;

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

/// Where the requests for a model go.
#[derive(Debug, PartialEq)]
struct Target {
    provider: String,
    /// As the provider knows it.
    model: String,
    /// `None`: the usual one of the provider.
    url: Option<String>,
    key: Option<String>,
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
        let (id, config) = self.library.route(name, &self.config)?;
        let all = liter_llm::provider::all_providers().map_err(|error| anyhow!("{error}"))?;
        let find = |name: &str| all.iter().find(|provider| provider.name == name);
        let url = config.base_url.as_deref().map(|url| url.trim().trim_end_matches('/').to_owned());
        // A server of the user may have models with a slash in their names.
        let (provider, model) = match id.split_once('/') {
            Some((provider, model)) if provider == CLAUDE_CLI || find(provider).is_some() => {
                (provider, model)
            }
            _ if url.is_some() || id.starts_with("gpt-") || id.starts_with('o') => ("openai", id.as_str()),
            _ => bail!("`{name}` has no provider; name it like `openai/gpt-5`"),
        };
        let known = find(provider);
        let own = known.and_then(|known| known.auth.as_ref()?.env_var.clone());
        let key = config.api_key.clone().or_else(|| {
            own.filter(|_| config.load_env != Some(false))
                .and_then(|name| variable(&name))
                .filter(|key| !key.is_empty())
        });
        let url = url.or_else(|| known?.base_url.clone());
        let target = Target { provider: provider.to_owned(), model: model.to_owned(), url, key };
        Ok((target, config))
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
        let (target, config) = self.target(&name, |name| std::env::var(name).ok())?;
        let llm = connect(&target, &config).with_context(|| format!("the model `{name}` cannot be used"))?;
        Ok(model(llm, &config))
    }
}

fn connect(target: &Target, config: &LlmConfig) -> Result<Arc<dyn Llm>> {
    let Target { provider, model, url, key } = target;
    let seconds = |value: Option<u64>, usual| value.map_or(usual, Duration::from_secs);
    // The limit of the config is meant for a whole answer, and would be too short between two parts of a slow one.
    let idle = seconds(config.timeout_secs, IDLE).max(IDLE);
    let timeouts = HttpTimeouts::new(seconds(config.connect_timeout_secs, CONNECT), idle);
    let own_url = config.base_url.is_some();
    let needed = || {
        key.clone().context("its API key is not set; enter the variable with the key in the model library")
    };
    let words = |error: adk_core::AdkError| anyhow!("{}", error.message);
    Ok(match provider.as_str() {
        CLAUDE_CLI => bail!("the ADK agent cannot use the Claude CLI; choose a model with an API"),
        "anthropic" => {
            let limit = config.max_tokens.and_then(|it| u32::try_from(it).ok()).unwrap_or(ANTHROPIC_OUTPUT);
            let mut settings =
                AnthropicConfig::new(needed()?, model).with_max_tokens(limit).with_prompt_caching(true);
            if let Some(url) = url.as_deref().filter(|_| own_url) {
                // ADK adds the version itself.
                settings = settings.with_base_url(url.trim_end_matches("/v1"));
            }
            Arc::new(AnthropicClient::new(settings).and_then(|it| it.with_timeouts(timeouts)).map_err(words)?)
        }
        "gemini" if !own_url => Arc::new(GeminiModel::new(needed()?, model).map_err(words)?),
        _ => {
            let url = url.as_deref().with_context(|| {
                format!(
                    "the ADK agent does not know how to reach `{provider}`; enter a profile with its address"
                )
            })?;
            // liter-llm uses Ollama's own API, which is beside the one of OpenAI.
            let url = match provider.as_str() {
                "ollama" if !url.ends_with("/v1") => format!("{url}/v1"),
                _ => url.to_owned(),
            };
            let is_local = reachable_without_key(&url);
            let key = match key {
                Some(key) => key.clone(),
                None if own_url || is_local => "none".to_owned(),
                None => needed()?,
            };
            let settings =
                OpenAICompatibleConfig::new(key, model).with_provider_name(provider).with_base_url(url);
            let mut headers = reqwest::header::HeaderMap::new();
            for (name, value) in config.headers.iter().flatten() {
                let name: reqwest::header::HeaderName =
                    name.parse().with_context(|| format!("invalid header `{name}`"))?;
                headers.insert(name, value.parse().context("invalid value of a header")?);
            }
            let client = OpenAICompatible::new(settings)
                .and_then(|it| it.with_timeouts(timeouts))
                .and_then(|it| it.with_default_headers(headers));
            Arc::new(client.map_err(words)?)
        }
    })
}

fn reachable_without_key(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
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

    fn target(models: &Models, name: &str) -> (String, String, Option<String>, Option<String>) {
        let variable = |name: &str| (name == "MISTRAL_API_KEY").then(|| "m".to_owned());
        let (target, _) = models.target(name, variable).unwrap();
        (target.provider, target.model, target.url, target.key)
    }

    #[test]
    fn models_go_to_their_provider_or_the_server_of_the_user() {
        let plain = models(json!({}), json!({}));
        let (provider, model, url, key) = target(&plain, "mistral/devstral");
        assert_eq!((provider.as_str(), model.as_str(), key.as_deref()), ("mistral", "devstral", Some("m")));
        assert_eq!(url.as_deref(), Some("https://api.mistral.ai/v1"));
        assert!(plain.target("unknown", |_| None).is_err());
        assert_eq!(plain.default_name(&json!({ "model": "sonnet" })), "anthropic/claude-sonnet-4-6");
        assert_eq!(plain.default_name(&json!({})), DEFAULT_MODEL);

        let own = models(json!({ "llm": { "base_url": "http://lab:1234/v1/" } }), json!({}));
        let (provider, model, url, _) = target(&own, "meta-llama/Llama-3");
        assert_eq!((provider.as_str(), model.as_str()), ("openai", "meta-llama/Llama-3"));
        assert_eq!(url.as_deref(), Some("http://lab:1234/v1"));
    }

    #[test]
    fn a_profile_gets_no_key_of_another_server() {
        let library =
            json!({ "profiles": { "lab": { "provider": "mistral", "base_url": "http://lab/v1" } } });
        let models = models(json!({ "api-key": "secret" }), library);
        let (provider, model, url, key) = target(&models, "lab/devstral");
        assert_eq!((provider.as_str(), model.as_str(), key), ("mistral", "devstral", None));
        assert_eq!(url.as_deref(), Some("http://lab/v1"));
    }

    #[test]
    fn what_cannot_be_used_says_why() {
        let models = models(json!({ "llm": { "load_env": false } }), json!({}));
        let error = |name: &str| format!("{:#}", models.connect(name).err().unwrap());
        assert!(error("claude-cli/sonnet").contains("Claude CLI"));
        assert!(error("anthropic/claude-x").contains("API key"));
        assert!(error("bedrock/x").contains("profile with its address"), "{}", error("bedrock/x"));
        assert!(models.connect("ollama/qwen3").is_ok());
    }
}
