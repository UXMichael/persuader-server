//! What a client shows of the model library: the sources of models, the models of a source with their prices, and changes
//! to them. persuader-workbench and the native clients use it, so both show the same.
//!
//! The library itself (`models.json`) is in the crate `persuader-models`, because the agent sends requests to its
//! profiles. Keys never come here, only the names of their environment variables.

mod list;
pub mod usage;

pub use list::{Provider, providers as list_providers};
pub use persuader_models::library::{Model, Profile};

use persuader_models::alias::resolve_model;
use persuader_models::config::LlmConfig;
use persuader_models::info::{ModelInfo, load_litellm_database};
use persuader_models::library::{self, CLAUDE_CLI, Invalid, LIBRARY_FILE, Library};
use persuader_models::providers;
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use tokio::sync::OnceCell;

/// The names `claude --model` knows besides full model names.
const CLAUDE_CLI_MODELS: [&str; 3] = ["sonnet", "opus", "haiku"];

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// The provider in the user config.
    Config,
    /// The user's Claude subscription, through the Claude Code CLI.
    ClaudeCli,
    /// A profile of the library.
    Profile,
}

/// Where models come from. Its id is the prefix of their ids.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub provider: String,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    /// Whether the variable `api_key_env` is not set for the app.
    pub key_missing: bool,
}

#[derive(Debug, Serialize)]
pub struct View {
    pub path: PathBuf,
    pub sources: Vec<Source>,
    /// Why the library could not be read.
    pub error: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Entry {
    pub id: String,
    /// The provider's own name of the model.
    pub name: String,
    /// What the user entered.
    pub own: Option<Model>,
    /// That, completed with what is known about the model.
    pub values: Model,
}

#[derive(Debug, Serialize)]
pub struct Models {
    pub models: Vec<Entry>,
    /// Why the provider's list is missing. The user's own entries are there.
    pub problem: Option<String>,
}

/// Why something was not saved.
#[derive(Debug, Serialize)]
pub struct Refused {
    /// The key of the value that is wrong, if one is.
    pub field: Option<&'static str>,
    pub message: String,
}

impl From<String> for Refused {
    fn from(message: String) -> Self {
        Self { field: None, message }
    }
}

impl From<anyhow::Error> for Refused {
    fn from(error: anyhow::Error) -> Self {
        Self { field: error.downcast_ref::<Invalid>().map(|invalid| invalid.field), message: message(error) }
    }
}

fn message(error: anyhow::Error) -> String {
    format!("{error:#}")
}

/// The model library of the user.
pub struct ModelLibrary {
    /// With `.persuader.conf.json` and `models.json`.
    folder: PathBuf,
    /// The downloaded metadata of models, read once.
    info: OnceCell<ModelInfo>,
}

impl ModelLibrary {
    /// That of the user of this computer, which all persuader tools share.
    pub fn of_user() -> anyhow::Result<Self> {
        // The model of a config that is not there yet is a source, too.
        let config = persuader_config::ensure_default_config()?;
        Ok(Self::in_folder(config.parent().unwrap_or(Path::new("")).to_owned()))
    }

    pub fn in_folder(folder: PathBuf) -> Self {
        Self { folder, info: OnceCell::new() }
    }

    fn path(&self) -> PathBuf {
        self.folder.join(LIBRARY_FILE)
    }

    fn library(&self) -> Result<Library, String> {
        Library::load(&self.path()).map_err(message)
    }

    /// The user config without the open project's: a project must not decide which server gets the user's API key.
    fn config(&self) -> Result<Value, String> {
        let path = persuader_config::config_file_in(&self.folder);
        persuader_config::merge_config_files(&[(path, false)]).map_err(message)
    }

    pub fn load(&self) -> Result<View, String> {
        let (library, error) = match self.library() {
            Ok(library) => (library, None),
            Err(error) => (Library::default(), Some(error)),
        };
        let config = config_sources(&self.config()?, &library);
        let mut sources: Vec<Source> = config.into_iter().map(|(source, _)| source).collect();
        if which::which("claude").is_ok() {
            sources.push(claude_cli());
        }
        sources.extend(library.profiles.iter().map(|(id, profile)| Source {
            name: profile.name.clone().unwrap_or_else(|| id.clone()),
            key_missing: profile.api_key_env.as_ref().is_some_and(|name| variable(name).is_none()),
            ..of_profile(id, profile)
        }));
        Ok(View { path: self.path(), sources, error })
    }

    /// Asks the server of a source for its models.
    pub async fn models(&self, source: &str) -> Result<Models, String> {
        let library = self.library()?;
        let info = self.info.get_or_init(async || load_litellm_database(&mut Vec::new()).await).await;
        if source == CLAUDE_CLI {
            let names = CLAUDE_CLI_MODELS.map(str::to_string);
            return Ok(Models {
                models: entries(&library, &claude_cli(), names.into(), info),
                problem: None,
            });
        }
        let (source, config) = connection(&library, &self.config()?, source)?;
        let listed = match config {
            Ok(config) => list::models(config).await,
            Err(problem) => Err(problem),
        };
        let (names, problem) = match listed {
            Ok(Some(names)) => (names, None),
            Ok(None) => (Vec::new(), Some("This provider has no list of models.".to_string())),
            Err(problem) => (Vec::new(), Some(problem)),
        };
        Ok(Models { models: entries(&library, &source, names, info), problem })
    }

    /// Writes a profile. `create` refuses an id that is in use.
    pub fn save_profile(&self, id: &str, profile: &Profile, create: bool) -> Result<View, Refused> {
        if create {
            let library = self.library()?;
            let config = config_sources(&self.config()?, &library);
            if library.profiles.contains_key(id) || config.iter().any(|(source, _)| source.id == id) {
                return Err(Refused {
                    field: Some("id"),
                    message: format!("`{id}` is in use, choose another id."),
                });
            }
        }
        check_address(profile)?;
        library::save_profile(&self.path(), id, profile)?;
        Ok(self.load()?)
    }

    /// Deletes a profile with everything the user said about its models.
    pub fn delete_profile(&self, id: &str) -> Result<View, String> {
        library::delete_profile(&self.path(), id).map_err(message)?;
        self.load()
    }

    /// Writes what the user says about a model, which adds it if no list has it.
    pub fn save_model(&self, id: &str, model: &Model) -> Result<(), Refused> {
        Ok(library::save_model(&self.path(), id, model)?)
    }

    pub fn delete_model(&self, id: &str) -> Result<(), String> {
        library::delete_model(&self.path(), id).map_err(message)
    }

    /// The model with which new chats begin; `None` if the config names none.
    pub fn default_model(&self) -> Result<Option<String>, String> {
        let config = self.config()?;
        let named = [&config["model"], &config["llm"]["model"]].into_iter().filter_map(Value::as_str);
        Ok(named.map(str::trim).find(|model| !model.is_empty()).map(resolve_model))
    }

    /// Writes it into the user config, which the other persuader tools read, too.
    pub fn set_default_model(&self, id: &str) -> Result<(), String> {
        let path = persuader_config::config_file_in(&self.folder);
        let change = persuader_config::Change::Set { path: vec!["model".into()], value: id.into() };
        std::fs::create_dir_all(&self.folder).map_err(|error| error.to_string())?;
        persuader_config::update_file(&path, &[change]).map(drop).map_err(message)
    }
}

/// Refuses a profile that could reach nobody. Only the app asks for it: a library
/// with such a profile stays readable.
fn check_address(profile: &Profile) -> Result<(), Refused> {
    let known = providers::find(&profile.provider);
    if profile.base_url.is_some() || known.is_none_or(|known| known.base_url.is_some()) {
        return Ok(());
    }
    Err(Refused {
        field: Some("base_url"),
        message: "This provider needs an address with an OpenAI compatible API.".to_string(),
    })
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn of_profile(id: &str, profile: &Profile) -> Source {
    Source {
        id: id.to_string(),
        kind: Kind::Profile,
        name: id.to_string(),
        provider: profile.provider.clone(),
        base_url: profile.base_url.clone(),
        api_key_env: profile.api_key_env.clone(),
        key_missing: false,
    }
}

fn claude_cli() -> Source {
    Source {
        id: CLAUDE_CLI.to_string(),
        kind: Kind::ClaudeCli,
        name: "Claude Code CLI".to_string(),
        provider: CLAUDE_CLI.to_string(),
        base_url: None,
        api_key_env: None,
        key_missing: false,
    }
}

/// The providers of the user config and how to reach them: the one its model
/// names, then the user's own entries in `llm.providers`. Those are offered
/// before a model names them, because models are only chosen from a source.
fn config_sources(config: &Value, library: &Library) -> Vec<(Source, LlmConfig)> {
    let text = |value: &Value| {
        let text = value.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    };
    let mut llm: LlmConfig = serde_json::from_value(config["llm"].clone()).unwrap_or_default();
    // The same order as in the agent: variable, option, `llm` object.
    llm.api_key = variable("PERSUADER_API_KEY").or_else(|| text(&config["api-key"])).or(llm.api_key);
    llm.base_url = variable("PERSUADER_API_BASE").or_else(|| text(&config["api-base"])).or(llm.base_url);

    let usable = |id: &str| id != CLAUDE_CLI && !library.profiles.contains_key(id);
    let named = [text(&config["model"]), Some(llm.model.clone())];
    let named = named.into_iter().flatten().find_map(|model| {
        let model = resolve_model(&model);
        let provider = match model.split_once('/') {
            Some((provider, _)) => provider.to_string(),
            // Names without a provider that `resolve_model` leaves are OpenAI's.
            None if model.starts_with("gpt-") || model.starts_with('o') => "openai".to_string(),
            None => return None,
        };
        usable(&provider).then_some(provider)
    });
    let own = llm.providers.iter().flatten();
    // The id of a source is the prefix of its models.
    let prefixed = own.clone().filter(|own| {
        let prefix = format!("{}/", own.name);
        own.model_prefixes.contains(&prefix) && usable(&own.name)
    });
    let mut ids: Vec<String> = named.into_iter().collect();
    for own in prefixed {
        if !ids.contains(&own.name) {
            ids.push(own.name.clone());
        }
    }

    let name_of = |id: &str| {
        providers::find(id)
            .map(|known| known.label.clone())
            .or_else(|| own.clone().any(|own| own.name == id).then(|| id.to_string()))
    };
    ids.iter()
        .filter_map(|id| {
            let source = Source {
                id: id.clone(),
                kind: Kind::Config,
                name: name_of(id)?,
                provider: id.clone(),
                base_url: llm.base_url.clone(),
                api_key_env: None,
                key_missing: false,
            };
            let mut llm = llm.clone();
            llm.model = format!("{id}/");
            Some((source, llm))
        })
        .collect()
}

/// The source with this id and the configuration to ask it for its models.
#[allow(clippy::type_complexity)]
fn connection(
    library: &Library,
    config: &Value,
    id: &str,
) -> Result<(Source, Result<LlmConfig, String>), String> {
    if let Some(profile) = library.profiles.get(id) {
        let source = of_profile(id, profile);
        let config = profile.client_config(&LlmConfig::default(), variable).map_err(message);
        return Ok((source, config));
    }
    config_sources(config, library)
        .into_iter()
        .find(|(source, _)| source.id == id)
        .map(|(source, config)| (source, Ok(config)))
        .ok_or_else(|| format!("there is no source `{id}`"))
}

/// The listed models and those only the user knows, by name.
fn entries(library: &Library, source: &Source, mut names: Vec<String>, info: &ModelInfo) -> Vec<Entry> {
    let prefix = format!("{}/", source.id);
    // Only the config's own address says where models without a profile are.
    let config_url = match source.kind {
        Kind::Config => source.base_url.as_deref(),
        _ => None,
    };
    let own = library.models.keys();
    names.extend(own.filter_map(|id| id.strip_prefix(&prefix).map(str::to_string)));
    names.sort_by_key(|name| (name.to_lowercase(), name.clone()));
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let id = format!("{prefix}{name}");
            let own = library.models.get(&id).cloned();
            let mut known = Model::known(info, &source.provider, &name);
            if source.base_url.is_some() {
                // The provider's prices do not apply to another server.
                known.input_price = None;
                known.output_price = None;
            }
            let values = library.described(&id, config_url).or(known);
            Entry { id, name, own, values }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn library(value: Value) -> Library {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_profile_needs_an_address_where_the_provider_has_none() {
        let refused = |value: Value| {
            let profile: Profile = serde_json::from_value(value).unwrap();
            check_address(&profile).err().and_then(|error| error.field)
        };
        assert_eq!(refused(json!({"provider": "bedrock"})), Some("base_url"));
        let gateway = json!({"provider": "bedrock", "base_url": "http://a/v1"});
        assert_eq!(refused(gateway), None);
        assert_eq!(refused(json!({"provider": "openai"})), None);
    }

    #[test]
    fn the_config_names_a_source_unless_a_profile_or_the_cli_does() {
        let library = library(json!({"profiles": {"work": {"provider": "openai"}}}));
        let ids = |config: Value| {
            let sources = config_sources(&config, &library).into_iter();
            sources.map(|(source, _)| source.id).collect::<Vec<_>>()
        };
        let id = |config: Value| ids(config).into_iter().next();
        assert_eq!(id(json!({"model": "sonnet"})).as_deref(), Some("anthropic"));
        assert_eq!(id(json!({"model": "gpt-4o"})).as_deref(), Some("openai"));
        let local = json!({"model": "work/x", "llm": {"model": "lemonade/y", "base_url": "http://a/v1"}});
        assert_eq!(id(local).as_deref(), Some("lemonade"));
        let custom = json!({"llm": {"model": "mine/x", "providers": [
            {"name": "mine", "base_url": "http://a/v1", "model_prefixes": ["mine/"]}]}});
        assert_eq!(id(custom).as_deref(), Some("mine"));
        // The user's own providers are there before a model names them.
        let unused = json!({"llm": {"model": "openai/x", "providers": [
            {"name": "mine", "base_url": "http://a/v1", "model_prefixes": ["mine/"]},
            {"name": "gate", "base_url": "http://b/v1", "model_prefixes": ["beta-"]},
            {"name": "work", "base_url": "http://c/v1", "model_prefixes": ["work/"]}]}});
        assert_eq!(ids(unused), ["openai", "mine"]);
        for model in ["work/x", "claude-cli/opus", "nobody/x", ""] {
            assert_eq!(id(json!({"model": model})), None, "{model}");
        }
    }

    #[test]
    fn own_entries_complete_the_list_and_other_servers_have_no_prices() {
        let library = library(json!({
            "profiles": {"work": {"provider": "openai"}, "lab": {"provider": "openai", "base_url": "http://lab/v1"}},
            "models": {"work/Mine": {"context_window": 5}, "work/gpt-x": {"output_price": 3.0}, "lab/x": {}},
        }));
        let info = ModelInfo::from_value(json!({"gpt-x": {"litellm_provider": "openai",
            "max_input_tokens": 1000, "input_cost_per_token": 1e-6}}))
        .unwrap();
        let rows = |id: &str| {
            let (source, config) = connection(&library, &json!({}), id).unwrap();
            assert!(config.is_ok());
            entries(&library, &source, vec!["gpt-x".into(), "zeta".into()], &info)
        };
        let work = rows("work");
        let names: Vec<&str> = work.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["gpt-x", "Mine", "zeta"]);
        assert_eq!(work[0].id, "work/gpt-x");
        let values = &work[0].values;
        assert_eq!((values.input_price, values.output_price), (Some(1.0), Some(3.0)));
        assert_eq!(work[1].values.context_window, Some(5));

        let lab = rows("lab");
        assert_eq!(lab[0].values.context_window, Some(1000));
        assert_eq!(lab[0].values.input_price, None);
        assert!(connection(&library, &json!({}), "gone").is_err());
    }

    #[test]
    fn a_model_of_the_config_shows_what_was_entered_for_a_profile_of_the_same_server() {
        let library = library(json!({
            "profiles": {"ai": {"provider": "lemonade", "base_url": "http://lab/v1"}},
            "models": {"ai/qwen": {"input_price": 0.4, "output_price": 0.4}},
        }));
        let config = json!({"llm": {"model": "lemonade/qwen", "base_url": "http://lab/v1"}});
        let (source, _) = config_sources(&config, &library).remove(0);
        let rows = entries(&library, &source, vec!["qwen".into()], &ModelInfo::default());
        assert_eq!(rows[0].own, None);
        assert_eq!(rows[0].values.input_price, Some(0.4));
    }

    #[test]
    fn a_library_in_its_own_folder_is_changed_and_read_again() {
        let folder = tempfile::tempdir().unwrap();
        let models = ModelLibrary::in_folder(folder.path().join("new"));
        assert_eq!(models.default_model(), Ok(None));
        let profile = |value| serde_json::from_value::<Profile>(value).unwrap();
        let lab = profile(json!({"provider": "openai", "base_url": "http://lab/v1", "name": "Lab"}));
        let view = models.save_profile("lab", &lab, true).unwrap();
        let found = view.sources.iter().find(|source| source.id == "lab").unwrap();
        assert_eq!((found.name.as_str(), found.kind), ("Lab", Kind::Profile));
        assert_eq!(models.save_profile("lab", &lab, true).unwrap_err().field, Some("id"));
        models.set_default_model("lab/big").unwrap();
        assert_eq!(models.default_model(), Ok(Some("lab/big".to_string())));
        models.save_model("lab/big", &Model { context_window: Some(8), ..Model::default() }).unwrap();
        models.delete_model("lab/big").unwrap();
        let view = models.delete_profile("lab").unwrap();
        assert!(!view.sources.iter().any(|source| source.id == "lab"));
    }
}
