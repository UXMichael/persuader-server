//! Agent profiles: the sections `profiles` and `agent-profile` of the config, as in `src/profiles.rs` of persuader. A
//! profile brings a model, a mode, instructions, knowledge areas and rules about tools; the user chooses one for a chat.
//!
//! Its rules come on top of those of the config. A file of the project can only make them stricter, also when it only
//! names the profile that a chat begins with: one that allows more is up to the user.

use crate::approvals::Approvals;
use anyhow::{Context, Result, ensure};
use persuader_config::ConfigLayer;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Stands for no profile.
pub const NONE: &str = "none";

#[derive(Debug, Clone, Default)]
pub struct Profile {
    description: String,
    pub prompt: String,
    pub model: Option<String>,
    /// Whether it may edit; `None` leaves it as it is.
    pub can_edit: Option<bool>,
    /// The only knowledge areas in which it searches.
    pub areas: Option<Vec<String>>,
    /// Its `approvals` of all files, and whether they are the user's.
    rules: Vec<(Value, bool)>,
}

#[derive(Debug, Default)]
pub struct Profiles {
    all: BTreeMap<String, Profile>,
    /// What a chat begins with.
    pub start: Option<String>,
    /// The profiles whose rules hold until the user chooses one, and whether the user has named them.
    start_rules: Vec<(String, bool)>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

impl Profile {
    /// `chosen`: by the user, not by a project.
    fn add_to(&self, rules: &mut Approvals, chosen: bool) -> Result<()> {
        for (section, trusted) in &self.rules {
            rules.add(section, *trusted && chosen)?;
        }
        Ok(())
    }
}

impl Profiles {
    pub fn new(layers: &[ConfigLayer]) -> Result<Self> {
        let mut profiles = Self::default();
        let mut named = Vec::new();
        for ConfigLayer { value, trusted, path } in layers {
            profiles
                .add(&value["profiles"], *trusted)
                .with_context(|| format!("invalid `profiles` in {}", path.display()))?;
            named.extend(text(&value["agent-profile"]).map(|name| (name, *trusted)));
        }
        profiles.start = named.last().map(|(name, _)| name.clone()).filter(|name| name != NONE);
        // What a project names adds to the profile that the user wants.
        let own = named.iter().rposition(|(_, trusted)| *trusted).unwrap_or(0);
        named.drain(..own);
        named.retain(|(name, _)| name != NONE);
        for (name, _) in &named {
            profiles.find(name).context("invalid `agent-profile`")?;
        }
        profiles.start_rules = named;
        Ok(profiles)
    }

    /// What a later section says wins.
    fn add(&mut self, section: &Value, trusted: bool) -> Result<()> {
        for (name, entry) in section.as_object().into_iter().flatten() {
            ensure!(entry.is_object() && name != NONE, "`{name}` is no profile");
            let profile = self.all.entry(name.clone()).or_default();
            profile.description =
                text(&entry["description"]).unwrap_or(std::mem::take(&mut profile.description));
            profile.prompt = text(&entry["prompt"]).unwrap_or(std::mem::take(&mut profile.prompt));
            profile.model = text(&entry["model"]).or(profile.model.take());
            // The plan of the architect ends in questions about each edit here.
            profile.can_edit = text(&entry["mode"]).map(|mode| mode != "ask").or(profile.can_edit);
            if let Some(areas) = entry["knowledge"].as_array() {
                profile.areas = Some(areas.iter().filter_map(text).collect());
            }
            if !entry["approvals"].is_null() {
                Approvals::default()
                    .add(&entry["approvals"], trusted)
                    .with_context(|| format!("invalid `approvals` of `{name}`"))?;
                profile.rules.push((entry["approvals"].clone(), trusted));
            }
        }
        Ok(())
    }

    /// Those of an extension: they can only make the rules stricter, and replace none.
    pub fn add_foreign(&mut self, profiles: &serde_json::Map<String, Value>) -> Result<()> {
        for (name, entry) in profiles {
            if !self.all.contains_key(name) {
                self.add(&json!({ name: entry }), false)?;
            }
        }
        Ok(())
    }

    pub fn find(&self, name: &str) -> Result<&Profile> {
        self.all.get(name).with_context(|| format!("there is no agent profile `{name}`"))
    }

    /// The rules of the config with those of the profile: `None` for the one that the chat begins with.
    pub fn rules(&self, base: &Approvals, chosen: Option<&str>) -> Result<Approvals> {
        let mut rules = base.clone();
        match chosen {
            Some(NONE) => {}
            Some(name) => self.find(name)?.add_to(&mut rules, true)?,
            None => {
                for (name, trusted) in &self.start_rules {
                    self.find(name)?.add_to(&mut rules, *trusted)?;
                }
            }
        }
        Ok(rules)
    }

    /// The ACP option, if there is something to choose.
    pub fn option(&self, current: Option<&str>) -> Option<Value> {
        if self.all.is_empty() {
            return None;
        }
        let mut offered = vec![
            json!({ "value": NONE, "name": "No profile", "description": "Only the settings of the config" }),
        ];
        offered.extend(self.all.iter().map(|(name, profile)| {
            let first = profile.prompt.lines().next().unwrap_or_default();
            let about = if profile.description.is_empty() { first } else { &profile.description };
            json!({ "value": name, "name": name, "description": about })
        }));
        Some(json!({
            "id": "profile", "name": "Agent profile", "type": "select", "currentValue": current.unwrap_or(NONE),
            "options": offered,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approvals::Rule;

    fn layer(value: Value, trusted: bool) -> ConfigLayer {
        ConfigLayer { path: "config.json".into(), value, trusted }
    }

    #[test]
    fn a_project_can_only_make_the_rules_stricter() {
        let loose = json!({ "tools": { "edit_file": "always", "fetch_url": "never" } });
        let user = layer(json!({ "profiles": { "fast": { "approvals": loose } } }), true);
        let project = layer(json!({ "agent-profile": "fast" }), false);
        let profiles = Profiles::new(&[user, project]).unwrap();
        assert_eq!(profiles.start.as_deref(), Some("fast"));
        let rule = |chosen, tool| profiles.rules(&Approvals::default(), chosen).unwrap().rule(tool, tool);
        // Only named by the project.
        assert_eq!((rule(None, "edit_file"), rule(None, "fetch_url")), (None, Some(Rule::Never)));
        assert_eq!(rule(Some("fast"), "edit_file"), Some(Rule::Always));
        assert_eq!(rule(Some(NONE), "fetch_url"), None);
        assert!(profiles.rules(&Approvals::default(), Some("other")).is_err());
    }

    #[test]
    fn a_profile_is_put_together_from_all_files_and_keeps_its_name() {
        let user = json!({ "profiles": { "review": { "prompt": "Review.\nWell.", "mode": "ask", "model": "a/b" } } });
        let project = json!({ "profiles": { "review": { "model": "c/d", "knowledge": ["sap"] } } });
        let mut profiles = Profiles::new(&[layer(user, true), layer(project, false)]).unwrap();
        let foreign = json!({ "review": { "prompt": "Mine" }, "new": { "approvals": { "tools": { "edit_file": "always" } } } });
        profiles.add_foreign(foreign.as_object().unwrap()).unwrap();
        let review = profiles.find("review").unwrap();
        assert_eq!((review.model.as_deref(), review.can_edit), (Some("c/d"), Some(false)));
        assert_eq!(
            (review.prompt.as_str(), &review.areas),
            ("Review.\nWell.", &Some(vec!["sap".to_owned()]))
        );
        let rules = profiles.rules(&Approvals::default(), Some("new")).unwrap();
        assert_eq!(rules.rule("edit_file", "edit_file"), None);
        let option = profiles.option(None).unwrap();
        assert_eq!(
            (&option["currentValue"], &option["options"][2]["description"]),
            (&json!("none"), &json!("Review."))
        );
        assert!(Profiles::new(&[layer(json!({ "agent-profile": "gone" }), true)]).is_err());
    }
}
