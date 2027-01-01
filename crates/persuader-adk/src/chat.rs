//! Asks a model directly, without an agent around it: it gets no tool, no file, no note and no MCP server, so it can do
//! nothing but answer. For texts that come from others and for work whose result the user looks at before it counts.

use crate::Options;
use crate::model::{Model, Models};
use crate::session::layers;
use crate::talk::{Shown, record, said, tokens_of};
use adk_core::{Content, FinishReason, GenerateContentConfig, LlmRequest, Part};
use anyhow::{Result, bail, ensure};
use futures::StreamExt;
use persuader_config::merge_layers;
use persuader_models::usage::Usage;
use std::path::{Path, PathBuf};

/// A model that goes round in circles would never stop.
const MAX_ANSWER: usize = 200_000;

/// A conversation with a model that lasts as long as the value.
pub struct Chat {
    model: Model,
    contents: Vec<Content>,
    used: Usage,
    log: Option<PathBuf>,
    about: String,
}

impl Chat {
    /// Of `options` only the config of the user, `state` and `model` count. Without `model` it is that of the config.
    /// `about` stands in the log of what the models have used, in place of a folder.
    pub fn open(options: &Options, about: &str, model: Option<&str>, instructions: &str) -> Result<Self> {
        let options = Options { project_config: false, ..options.clone() };
        // No folder but that of the user's own config.
        let home = persuader_config::default_config_path()?;
        let (layers, own) = layers(&options, home.parent().unwrap_or(Path::new("")))?;
        let config = merge_layers(&layers);
        let models = Models::new(&config, &own, options.model.clone())?;
        let model = models.connect(&model.map_or_else(|| models.default_name(&config), str::to_owned))?;
        Ok(Self {
            model,
            contents: vec![Content::new("system").with_text(instructions)],
            used: Usage::default(),
            log: options.state.map(|state| state.join("usage")),
            about: about.to_owned(),
        })
    }

    pub fn model(&self) -> &str {
        &self.model.name
    }

    /// What all answers together have used.
    pub fn used(&self) -> &Usage {
        &self.used
    }

    /// The model knows what was said before. To stop it, drop the future.
    pub async fn ask(&mut self, text: &str) -> Result<String> {
        self.contents.push(Content::new("user").with_text(text));
        let mut request = LlmRequest::new(self.model.llm.name(), self.contents.clone());
        request.config = Some(GenerateContentConfig {
            temperature: self.model.temperature,
            max_output_tokens: self.model.max_tokens,
            ..GenerateContentConfig::default()
        });
        let mut responses = self.model.llm.generate_content(request, true).await.map_err(said)?;
        let (mut shown, mut answer, mut usage, mut is_cut) = (String::new(), String::new(), None, false);
        while let Some(response) = responses.next().await {
            let response = response.map_err(said)?;
            if let Some(code) = &response.error_code {
                bail!("{}", response.error_message.as_deref().unwrap_or(code));
            }
            let text: String = response
                .content
                .iter()
                .flat_map(|content| &content.parts)
                .filter_map(|part| match part {
                    Part::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            answer.push_str(Shown::next(&mut shown, &text, response.partial));
            ensure!(answer.len() <= MAX_ANSWER, "the model does not come to an end");
            is_cut |= response.finish_reason == Some(FinishReason::MaxTokens);
            usage = response.usage_metadata.or(usage);
        }
        if let Some(tokens) = usage.as_ref().map(tokens_of) {
            self.used.add(&record(&self.model, tokens, self.log.as_deref(), &self.about, None));
        }
        ensure!(!is_cut, "the answer of the model is longer than its limit for an answer allows");
        ensure!(!answer.trim().is_empty(), "the model sent no answer");
        self.contents.push(Content::new("model").with_text(&answer));
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adk_core::{LlmResponse, UsageMetadata};
    use adk_model::{ScriptedLlm, ScriptedResponse};
    use std::sync::Arc;

    fn options(model: &Arc<ScriptedLlm>, folder: &Path) -> Options {
        Options {
            config: Some(folder.to_owned()),
            state: Some(folder.to_owned()),
            model: Some(Arc::clone(model) as Arc<dyn adk_core::Llm>),
            ..Options::default()
        }
    }

    #[tokio::test]
    async fn a_model_answers_without_any_tool_and_remembers() {
        let folder = tempfile::tempdir().unwrap();
        let usage =
            UsageMetadata { prompt_token_count: 10, candidates_token_count: 5, ..UsageMetadata::default() };
        let part = |text: &str| LlmResponse {
            partial: true,
            ..LlmResponse::new(Content::new("model").with_text(text))
        };
        let parts = ScriptedResponse::stream([part("On"), part("e"), part(".")]).with_usage(usage.clone());
        let model =
            Arc::new(ScriptedLlm::new("m", [parts, ScriptedResponse::text("Two.").with_usage(usage)]));
        let mut chat =
            Chat::open(&options(&model, folder.path()), "Shop", Some("lab/big"), "Be brief.").unwrap();
        assert_eq!(chat.ask("1?").await.unwrap(), "One.");
        assert_eq!(chat.ask("2?").await.unwrap(), "Two.");
        let requests = model.requests();
        assert!(requests.iter().all(|request| request.tools.is_empty()));
        let roles: Vec<_> = requests[1].contents.iter().map(|content| content.role.as_str()).collect();
        assert_eq!(roles, ["system", "user", "model", "user"]);
        assert_eq!((chat.model(), chat.used().requests, chat.used().prompt_tokens), ("lab/big", 2, 20));
        let log = std::fs::read_dir(folder.path().join("usage")).unwrap().next().unwrap().unwrap();
        let log = std::fs::read_to_string(log.path()).unwrap();
        assert!(log.lines().count() == 2 && log.contains(r#""project":"Shop""#), "{log}");
    }

    #[tokio::test]
    async fn half_an_answer_is_none() {
        let folder = tempfile::tempdir().unwrap();
        let cut = LlmResponse {
            finish_reason: Some(FinishReason::MaxTokens),
            ..LlmResponse::new(Content::new("model").with_text("{"))
        };
        let model =
            Arc::new(ScriptedLlm::new("m", [ScriptedResponse::response(cut), ScriptedResponse::text(" ")]));
        let mut chat = Chat::open(&options(&model, folder.path()), "", None, "").unwrap();
        assert!(chat.ask("1?").await.unwrap_err().to_string().contains("limit"));
        assert!(chat.ask("2?").await.unwrap_err().to_string().contains("no answer"));
    }
}
