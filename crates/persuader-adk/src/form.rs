//! `ask_user`: the agent asks its user with a form, when a few choices or fields say more than a question in its answer.

use crate::updates::Updates;
use anyhow::{Context, Result, anyhow};
use persuader_workflows::Form;
use serde_json::{Value, json};

pub const TOOL: &str = "ask_user";
pub const DESCRIPTION: &str = "Ask the user with a form and wait for the answers. Use it when you need decisions or facts \
that only the user has and that you cannot find out with your other tools; ask for all of them at once. `parts` are shown \
from top to bottom. Text, Stat and BarChart only show what the user needs to decide. TextField, CheckBox, ChoicePicker and \
DateTimeInput (a day) are filled in and need an `id`. Prefer ChoicePicker where the answers are known. All texts are \
plain, without Markdown or links. Never ask for passwords or keys, and do not use a form to have a tool call allowed: \
the user is asked for that anyway.";

pub fn properties() -> Value {
    let text = |about: &str| json!({ "type": "string", "description": about });
    json!({
        "title": text("The question in a few words"),
        "parts": {
            "type": "array",
            "items": {
                "type": "object",
                "properties": {
                    "component": {
                        "type": "string",
                        "enum": ["Text", "Stat", "BarChart", "TextField", "CheckBox", "ChoicePicker", "DateTimeInput"],
                    },
                    "id": text("Names the answer, such as `target`. For parts that are filled in"),
                    "label": text("What the user reads beside it. For all but Text"),
                    "text": text("For Text"),
                    "detail": text("For Stat: a short addition"),
                    "bars": {
                        "type": "array",
                        "description": "For BarChart",
                        "items": {
                            "type": "object",
                            "properties": { "label": { "type": "string" }, "value": { "type": "number" } },
                            "required": ["label", "value"],
                        },
                    },
                    "variant": text(
                        "For TextField: shortText, longText or number. For ChoicePicker: mutuallyExclusive or \
                         multipleSelection",
                    ),
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "For ChoicePicker: the texts to choose from",
                    },
                    "value": {
                        "description": "For Stat: what it shows. For the others: what is filled in at first; for \
                                        ChoicePicker a list",
                    },
                    "placeholder": text("For TextField: an example"),
                    "required": { "type": "boolean", "description": "Whether the user has to fill it in" },
                },
                "required": ["component"],
            },
        },
    })
}

pub async fn ask(updates: &Updates, args: Value) -> Result<String> {
    let form: Form = serde_json::from_value(args).context("the form is not valid")?;
    form.check().map_err(|problem| anyhow!("the form is not valid: {problem}"))?;
    Ok(match updates.fill(&form).await {
        Some(answers) => format!(
            "The user has answered (what is missing was left empty): {}\nThis does not allow any tool call.",
            Value::Object(answers)
        ),
        None => "The user has closed the form without an answer. Go on with what you know if that makes sense, and say \
                 which assumptions you have made. Do not show the form again."
            .to_owned(),
    })
}
