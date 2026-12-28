//! Limits how many work items may be in a lane of a board, as an example of a plugin for persuader-server.
//! Its settings name the lanes: `{"in_progress": 3, "review": 2}`.

use exports::persuader::server_plugin::plugin::{Description, Guest};
use serde_json::Value;

wit_bindgen::generate!({ path: "../../wit", world: "server-plugin" });

struct WipLimit;

impl Guest for WipLimit {
    fn describe() -> Description {
        Description {
            name: "wip-limit".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            summary: "Limits how many work items may be in a lane of a board.".into(),
            events: vec!["move-item".into(), "save-item".into()],
        }
    }

    fn check(event: String, input: String) -> Result<Option<String>, String> {
        let input: Value = serde_json::from_str(&input).map_err(|error| error.to_string())?;
        let lane = match event.as_str() {
            "move-item" => &input["to"],
            // A new work item; the others stay in their lane.
            "save-item" if input["item"]["number"].is_null() => &input["item"]["lane"],
            _ => return Ok(None),
        };
        let lane = lane.as_str().ok_or("there is no lane")?;
        let limit = match &input["settings"][lane] {
            Value::Null => return Ok(None),
            limit => limit.as_u64().ok_or_else(|| format!("the limit for {lane} is no number"))?,
        };
        let count = input["lanes"][lane].as_u64().unwrap_or(0);
        Ok((count >= limit).then(|| format!("There may be at most {limit} work items in this lane.")))
    }
}

export!(WipLimit);
