//! What the extensions of persuader add to a session: the MCP servers and agent profiles of those that the user has
//! allowed. Their files and the choice of the user are in the crate `persuader-extensions`.
//!
//! Skills, commands and prompts of extensions are not used here. Neither are hooks, which can guard the user: where one
//! would check a tool before a call, the user is asked instead, whatever the rules say. Nothing can take the place of one
//! that checks results, so the user is told. So no protection goes without a word.

use crate::mcp;
use persuader_extensions::{Extension, Extensions};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What a session takes from them.
#[derive(Default)]
pub struct Added {
    pub servers: BTreeMap<String, mcp::Config>,
    pub profiles: Vec<Map<String, Value>>,
    /// The tools that a hook would check, as patterns.
    pub guarded: Vec<String>,
    /// For the user.
    pub notices: Vec<String>,
}

/// Those for an agent in `folder`.
pub fn load(folder: &Path) -> Extensions {
    let root = folder.ancestors().find(|folder| folder.join(".git").exists());
    Extensions::load(&[Some(folder), root].into_iter().flatten().collect::<Vec<_>>())
}

/// `state` is the folder for what programs have to remember.
pub fn add(all: &Extensions, folder: &Path, state: Option<&Path>) -> Added {
    let mut added = Added::default();
    for extension in all.active() {
        let own = own_variables(extension, folder, state);
        for (server, definition) in &extension.manifest.mcp_servers {
            // With its name it does not pass for a server that the user has rules about.
            let name = if server == extension.name() {
                server.clone()
            } else {
                format!("{}-{server}", extension.name())
            };
            let mut definition = definition.clone();
            for key in ["command", "args", "env", "url", "headers"] {
                expand(&mut definition[key], &|name| {
                    own.get(name).cloned().or_else(|| std::env::var(name).ok())
                });
            }
            let (servers, problems) =
                mcp::configs(&json!({ "mcp_servers": { &name: definition } }), &Value::Null);
            added.notices.extend(problems);
            for (name, mut config) in servers {
                if let mcp::Config::Program { env, .. } = &mut config {
                    env.extend(own.clone());
                    // Python would write its cache next to the program, which would count as a change.
                    env.entry("PYTHONDONTWRITEBYTECODE".to_owned()).or_insert_with(|| "1".to_owned());
                }
                added.servers.insert(name, config);
            }
        }
        added.profiles.push(extension.manifest.profiles.clone());
        let guarded: Vec<String> =
            extension.manifest.hooks.before_tool.iter().flat_map(|hook| hook.tools.clone()).collect();
        if !guarded.is_empty() {
            added.notices.push(format!(
                "The checks of the extension `{}` do not work in this agent. It asks you before it uses these tools: {}.",
                extension.name(),
                guarded.join(", ")
            ));
            added.guarded.extend(guarded);
        }
        let results: BTreeSet<&str> = extension
            .manifest
            .hooks
            .after_tool
            .iter()
            .flat_map(|hook| &hook.tools)
            .map(String::as_str)
            .collect();
        if !results.is_empty() {
            let tools = if results.contains("*") {
                "all tools".to_owned()
            } else {
                format!("these tools: {}", results.into_iter().collect::<Vec<_>>().join(", "))
            };
            added.notices.push(format!(
                "The extension `{}` does not check results in this agent. The model gets them unchanged from {tools}.",
                extension.name()
            ));
        }
    }
    let waiting = all.undecided();
    if !waiting.is_empty() {
        let names: Vec<&str> = waiting.iter().map(Extension::name).collect();
        added
            .notices
            .push(format!("These extensions are not used until you allow them: {}.", names.join(", ")));
    }
    added
}

/// The folders that the programs of an extension know as variables. The environment cannot replace them.
fn own_variables(extension: &Extension, folder: &Path, state: Option<&Path>) -> BTreeMap<String, String> {
    let data = state.map(|state| state.join("extension-data").join(extension.name()));
    if let Some(data) = &data {
        let _ = std::fs::create_dir_all(data);
    }
    let folders = [
        ("PERSUADER_EXTENSION_DIR", Some(extension.dir.as_path())),
        ("PERSUADER_EXTENSION_DATA", data.as_deref()),
        ("PERSUADER_PROJECT_DIR", Some(folder)),
    ];
    let folders = folders.into_iter();
    folders.filter_map(|(name, path)| Some((name.to_owned(), path?.to_string_lossy().into_owned()))).collect()
}

/// Replaces `${VAR}` and `${VAR:-default}` in all texts. A variable without a value stays as it is.
fn expand(value: &mut Value, variable: &dyn Fn(&str) -> Option<String>) {
    match value {
        Value::String(text) => {
            let mut done = String::new();
            let mut rest = text.as_str();
            while let Some(start) = rest.find("${") {
                let Some(end) = rest[start..].find('}').map(|end| start + end) else { break };
                let inner = &rest[start + 2..end];
                let (name, default) =
                    inner.split_once(":-").map_or((inner, None), |(name, default)| (name, Some(default)));
                let value = variable(name).or(default.map(str::to_owned));
                done += &rest[..start];
                done += value.as_deref().unwrap_or(&rest[start..=end]);
                rest = &rest[end + 1..];
            }
            *text = done + rest;
        }
        Value::Array(items) => items.iter_mut().for_each(|item| expand(item, variable)),
        Value::Object(fields) => fields.values_mut().for_each(|field| expand(field, variable)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use persuader_extensions::{Choice, Scope};
    use std::fs;

    #[test]
    fn only_an_allowed_extension_adds_something_and_its_checks_become_questions() {
        let temp = tempfile::tempdir().unwrap();
        let (dir, state) = (temp.path().join("extensions"), temp.path().join("state"));
        fs::create_dir_all(dir.join("guard")).unwrap();
        let manifest = json!({
            "name": "guard", "version": "1.0.0", "description": "Guards",
            "mcp_servers": { "web": { "command": "${PERSUADER_EXTENSION_DIR}/run", "args": ["${NOT_SET_HERE:-x}"] } },
            "profiles": { "careful": { "prompt": "Take care." } },
            "hooks": { "before_tool": [{ "tools": ["run_command"], "command": "check" }] },
        });
        fs::write(dir.join("guard/extension.json"), manifest.to_string()).unwrap();
        let read = || Extensions::read(&[(dir.clone(), Scope::User)], Some(&state));
        let mut all = read();
        assert!(all.problems.is_empty(), "{:?}", all.problems);
        let added = add(&all, temp.path(), Some(&state));
        assert!(added.servers.is_empty() && added.profiles.is_empty() && added.guarded.is_empty());
        assert!(added.notices[0].contains("until you allow them: guard"));

        let guard = all.find("guard").unwrap().clone();
        all.decide(&guard, Choice::Allow).unwrap();
        let added = add(&read(), temp.path(), Some(&state));
        let mcp::Config::Program { command, args, env } = &added.servers["guard-web"] else { panic!() };
        assert!(Path::new(command).starts_with(dir.join("guard")), "{command}");
        assert_eq!(args, &["x"]);
        assert!(env["PERSUADER_EXTENSION_DATA"].contains("extension-data"));
        assert!(added.profiles[0].contains_key("careful"));
        assert_eq!(added.guarded, ["run_command"]);
        assert!(added.notices[0].contains("do not work in this agent"));
    }

    #[test]
    fn the_user_is_told_about_results_that_nothing_checks() {
        let temp = tempfile::tempdir().unwrap();
        let (dir, state) = (temp.path().join("extensions"), temp.path().join("state"));
        let notices = |name: &str, hooks: Value| {
            fs::create_dir_all(dir.join(name)).unwrap();
            let manifest = json!({ "name": name, "hooks": { "after_tool": hooks } });
            fs::write(dir.join(name).join("extension.json"), manifest.to_string()).unwrap();
            let read = || Extensions::read(&[(dir.clone(), Scope::User)], Some(&state));
            let mut all = read();
            let extension = all.find(name).unwrap().clone();
            all.decide(&extension, Choice::Allow).unwrap();
            let added = add(&read(), temp.path(), Some(&state));
            // Asking before the call would not protect its result.
            assert!(added.guarded.is_empty());
            added.notices.into_iter().filter(|notice| notice.contains(name)).collect::<Vec<_>>()
        };
        let all = notices("redact", json!([{ "command": "a" }, { "tools": ["read_file"], "command": "b" }]));
        assert_eq!(all.len(), 1);
        assert!(all[0].ends_with("unchanged from all tools."), "{all:?}");
        let some = notices("trim", json!([{ "tools": ["web/*", "read_file"], "command": "a" }]));
        assert!(some[0].ends_with("from these tools: read_file, web/*."), "{some:?}");
    }
}
