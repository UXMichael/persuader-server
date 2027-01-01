//! Forms: what an agent asks its user in fields and choices instead of in a text.
//!
//! An agent writes a form, so nothing in it is trusted. The parts are a small selection from the basic catalog of A2UI
//! 1.0 with its names, in one plain list, and two of our own for numbers. What could mislead or reach out is not there at
//! all: no links, pictures, buttons or covered fields. All texts are shown as they are. An answer is information for
//! the agent and never allows a tool call.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

const MAX_PARTS: usize = 20;
const MAX_OPTIONS: usize = 30;
const MAX_BARS: usize = 12;
const MAX_LABEL: usize = 200;
const MAX_SHOWN: usize = 4_000;
const MAX_ID: usize = 40;
/// Characters that the user may write into a field with one line, and into one with several.
const MAX_SHORT: usize = 500;
const MAX_LONG: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Form {
    pub title: String,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "component")]
pub enum Part {
    Text {
        text: String,
    },
    /// A number or a short word that the question is about. Not in A2UI.
    Stat {
        label: String,
        #[serde(deserialize_with = "text_or_number")]
        value: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
    /// Numbers side by side. Not in A2UI.
    BarChart {
        label: String,
        bars: Vec<Bar>,
    },
    TextField {
        id: String,
        label: String,
        #[serde(default)]
        variant: TextVariant,
        /// What is in it at first.
        #[serde(default, deserialize_with = "text_or_number", skip_serializing_if = "String::is_empty")]
        value: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        placeholder: String,
        #[serde(default)]
        required: bool,
    },
    CheckBox {
        id: String,
        label: String,
        #[serde(default)]
        value: bool,
    },
    ChoicePicker {
        id: String,
        label: String,
        #[serde(default)]
        variant: ChoiceVariant,
        options: Vec<Choice>,
        /// The values that are chosen at first.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        value: Vec<String>,
        #[serde(default)]
        required: bool,
    },
    /// Only days, no times.
    DateTimeInput {
        id: String,
        label: String,
        /// `2027-03-31`
        #[serde(default, skip_serializing_if = "String::is_empty")]
        value: String,
        #[serde(default)]
        required: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TextVariant {
    #[default]
    ShortText,
    LongText,
    Number,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChoiceVariant {
    #[default]
    MutuallyExclusive,
    MultipleSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub label: String,
    pub value: String,
}

/// Small models write just the text of an option.
impl<'de> Deserialize<'de> for Choice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Written {
            Text(String),
            Full { label: String, value: Option<String> },
        }
        Ok(match Written::deserialize(deserializer)? {
            Written::Text(text) => Self { label: text.clone(), value: text },
            Written::Full { label, value } => Self { value: value.unwrap_or_else(|| label.clone()), label },
        })
    }
}

fn text_or_number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::String(text) => Ok(text),
        Value::Number(number) => Ok(number.to_string()),
        _ => Err(serde::de::Error::custom("expected a text or a number")),
    }
}

/// Words for what belongs into no form, because agents and their models read the answers.
const SECRETS: [&str; 10] = [
    "password",
    "passwort",
    "passphrase",
    "kennwort",
    "api key",
    "api schlüssel",
    "access token",
    "private key",
    "client secret",
    "credentials",
];

fn asks_for_secret(text: &str) -> bool {
    let plain: String =
        text.to_lowercase().chars().map(|c| if matches!(c, '-' | '_') { ' ' } else { c }).collect();
    SECRETS.iter().any(|word| plain.contains(word)) || plain.contains("apikey")
}

/// Whether `text` is a day such as `2027-03-31`.
fn is_day(text: &str) -> bool {
    let bytes = text.as_bytes();
    let is_shaped = bytes.len() == 10
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        });
    if !is_shaped {
        return false;
    }
    let number = |from: usize, to: usize| text[from..to].parse::<u32>().unwrap_or_default();
    let (year, month, day) = (number(0, 4), number(5, 7), number(8, 10));
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(is_leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
}

fn no_longer(text: &str, most: usize) -> bool {
    text.chars().count() <= most
}

impl Part {
    /// Of a part that the user fills in.
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Text { .. } | Self::Stat { .. } | Self::BarChart { .. } => None,
            Self::TextField { id, .. }
            | Self::CheckBox { id, .. }
            | Self::ChoicePicker { id, .. }
            | Self::DateTimeInput { id, .. } => Some(id),
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::Text { .. } => "Text",
            Self::Stat { label, .. }
            | Self::BarChart { label, .. }
            | Self::TextField { label, .. }
            | Self::CheckBox { label, .. }
            | Self::ChoicePicker { label, .. }
            | Self::DateTimeInput { label, .. } => label,
        }
    }

    fn check(&self) -> Result<(), String> {
        let label = self.label().trim();
        if label.is_empty() || !no_longer(label, MAX_LABEL) {
            return Err(format!("each `label` needs 1 to {MAX_LABEL} characters"));
        }
        let wrong = |what: &str| Err(format!("`{label}`: {what}"));
        if let Some(id) = self.id() {
            let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
            if id.is_empty() || id.len() > MAX_ID || !id.chars().all(is_plain) {
                return wrong("its `id` needs 1 to 40 letters, digits, `_` or `-`");
            }
        }
        match self {
            Self::Text { text } if text.trim().is_empty() || !no_longer(text, MAX_SHOWN) => {
                wrong(&format!("it needs 1 to {MAX_SHOWN} characters"))
            }
            Self::Stat { value, detail, .. }
                if value.trim().is_empty()
                    || !no_longer(value, MAX_LABEL)
                    || !no_longer(detail, MAX_LABEL) =>
            {
                wrong("its `value` is missing, or a text is too long")
            }
            Self::BarChart { bars, .. } => {
                let fits = |bar: &Bar| {
                    !bar.label.trim().is_empty()
                        && no_longer(&bar.label, MAX_LABEL)
                        && bar.value.is_finite()
                        && bar.value >= 0.0
                };
                match (1..=MAX_BARS).contains(&bars.len()) && bars.iter().all(fits) {
                    true => Ok(()),
                    false => wrong(&format!("it needs 1 to {MAX_BARS} bars with a label and a value from 0")),
                }
            }
            Self::TextField { id, placeholder, .. } => {
                if [id, label, placeholder].into_iter().any(asks_for_secret) {
                    return wrong(
                        "forms must not ask for passwords, keys or other secrets; the user keeps those in \
                         environment variables",
                    );
                }
                if !no_longer(placeholder, MAX_LABEL) {
                    return wrong("its `placeholder` is too long");
                }
                self.check_first()
            }
            Self::ChoicePicker { options, variant, value, .. } => {
                let fits = |text: &str| !text.trim().is_empty() && no_longer(text, MAX_LABEL);
                if !(2..=MAX_OPTIONS).contains(&options.len())
                    || !options.iter().all(|option| fits(&option.label) && fits(&option.value))
                {
                    return wrong(&format!("it needs 2 to {MAX_OPTIONS} options with a short text"));
                }
                let mut seen = HashSet::new();
                if !options.iter().all(|option| seen.insert(option.value.as_str())) {
                    return wrong("two of its options have the same `value`");
                }
                if *variant == ChoiceVariant::MutuallyExclusive && value.len() > 1 {
                    return wrong("only one option can be chosen");
                }
                self.check_first()
            }
            Self::DateTimeInput { .. } => self.check_first(),
            _ => Ok(()),
        }
    }

    /// What is in it at first has to be an answer, too.
    fn check_first(&self) -> Result<(), String> {
        let first = match self {
            Self::TextField { variant: TextVariant::Number, value, .. } if !value.is_empty() => {
                value.parse::<f64>().map_or(Value::Null, Value::from)
            }
            Self::TextField { value, .. } | Self::DateTimeInput { value, .. } if !value.is_empty() => {
                Value::from(value.clone())
            }
            Self::ChoicePicker { value, .. } if !value.is_empty() => Value::from(value.clone()),
            _ => return Ok(()),
        };
        match self.accept(&first) {
            Some(Some(_)) => Ok(()),
            _ => Err(format!("`{}`: its `value` does not fit", self.label())),
        }
    }

    /// The answer to this part as the agent gets it. `Some(None)`: left empty. None: no answer to this.
    fn accept(&self, value: &Value) -> Option<Option<Value>> {
        let text = |most: usize| {
            let text = value.as_str()?.trim();
            no_longer(text, most).then(|| (!text.is_empty()).then(|| Value::from(text)))
        };
        match self {
            Self::Text { .. } | Self::Stat { .. } | Self::BarChart { .. } => None,
            Self::CheckBox { .. } => value.is_boolean().then(|| Some(value.clone())),
            _ if value.is_null() => Some(None),
            Self::TextField { variant: TextVariant::ShortText, .. } => text(MAX_SHORT),
            Self::TextField { variant: TextVariant::LongText, .. } => text(MAX_LONG),
            Self::TextField { variant: TextVariant::Number, .. } => {
                value.is_number().then(|| Some(value.clone()))
            }
            Self::DateTimeInput { .. } => text(10).filter(|day| match day {
                Some(day) => day.as_str().is_some_and(is_day),
                None => true,
            }),
            Self::ChoicePicker { options, variant, .. } => {
                let chosen: Vec<&str> = value.as_array()?.iter().map(Value::as_str).collect::<Option<_>>()?;
                let mut seen = HashSet::new();
                let is_offered = |value: &&str| options.iter().any(|option| option.value == **value);
                let fits = chosen.iter().all(|value| is_offered(value) && seen.insert(*value))
                    && (*variant == ChoiceVariant::MultipleSelection || chosen.len() <= 1);
                fits.then(|| (!chosen.is_empty()).then(|| value.clone()))
            }
        }
    }

    fn is_required(&self) -> bool {
        match self {
            Self::TextField { required, .. }
            | Self::ChoicePicker { required, .. }
            | Self::DateTimeInput { required, .. } => *required,
            _ => false,
        }
    }
}

impl Form {
    /// Why it cannot be shown, in words for the agent that has made it.
    pub fn check(&self) -> Result<(), String> {
        if self.title.trim().is_empty() || !no_longer(&self.title, MAX_LABEL) {
            return Err(format!("the `title` needs 1 to {MAX_LABEL} characters"));
        }
        if self.parts.len() > MAX_PARTS {
            return Err(format!("a form has at most {MAX_PARTS} parts"));
        }
        let mut ids = HashSet::new();
        for part in &self.parts {
            part.check()?;
            if part.id().is_some_and(|id| !ids.insert(id)) {
                return Err(format!("`{}`: another part has the same `id`", part.label()));
            }
        }
        if ids.is_empty() {
            return Err(
                "there is nothing to fill in; write what you only want to say into your answer".into()
            );
        }
        Ok(())
    }

    /// The answers of the user by the ids of the parts, without what was left empty. An error when they do not fit the
    /// form, whoever has sent them.
    pub fn accept(&self, values: &Value) -> Result<Map<String, Value>, String> {
        let values = values.as_object().ok_or("the answers are missing")?;
        let known: HashSet<&str> = self.parts.iter().filter_map(Part::id).collect();
        if let Some(id) = values.keys().find(|id| !known.contains(id.as_str())) {
            return Err(format!("the form has no field `{id}`"));
        }
        let mut accepted = Map::new();
        for part in &self.parts {
            let Some(id) = part.id() else { continue };
            let given = match (values.get(id), part) {
                (Some(value), _) => part.accept(value),
                (None, Part::CheckBox { .. }) => Some(Some(Value::Bool(false))),
                (None, _) => Some(None),
            };
            match given.ok_or_else(|| format!("the answer to `{}` does not fit", part.label()))? {
                Some(value) => _ = accepted.insert(id.to_owned(), value),
                None if part.is_required() => return Err(format!("`{}` is missing", part.label())),
                None => {}
            }
        }
        Ok(accepted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn form(parts: Value) -> Form {
        serde_json::from_value(json!({ "title": "Release", "parts": parts })).unwrap()
    }

    fn full() -> Form {
        form(json!([
            { "component": "Text", "text": "Two tests fail." },
            { "component": "Stat", "label": "Tests", "value": 214, "detail": "2 failed" },
            { "component": "BarChart", "label": "Failures", "bars": [{ "label": "Mon", "value": 2 }] },
            { "component": "TextField", "id": "note", "label": "Note", "variant": "longText" },
            { "component": "TextField", "id": "most", "label": "Limit", "variant": "number", "value": 5 },
            { "component": "CheckBox", "id": "tag", "label": "Set a tag", "value": true },
            { "component": "ChoicePicker", "id": "way", "label": "Way", "required": true,
              "options": ["Now", { "label": "Next week", "value": "later" }] },
            { "component": "ChoicePicker", "id": "systems", "label": "Systems", "variant": "multipleSelection",
              "options": ["Linux", "macOS", "Windows"], "value": ["Linux"] },
            { "component": "DateTimeInput", "id": "day", "label": "Day" },
        ]))
    }

    #[test]
    fn a_form_keeps_its_meaning_on_the_way() {
        let form = full();
        assert_eq!(form.check(), Ok(()));
        let sent = json!(form);
        assert_eq!(sent["parts"][1]["value"], "214");
        assert_eq!(sent["parts"][6]["options"][0], json!({ "label": "Now", "value": "Now" }));
        assert_eq!(serde_json::from_value::<Form>(sent).unwrap(), form);
    }

    #[test]
    fn only_answers_that_fit_are_accepted() {
        let form = full();
        let answers = form
            .accept(&json!({ "note": " ", "most": 7, "way": ["later"], "systems": [], "day": "2028-02-29" }))
            .unwrap();
        // The box was not ticked, and what is empty is not there.
        assert_eq!(
            Value::Object(answers),
            json!({ "most": 7, "tag": false, "way": ["later"], "day": "2028-02-29" })
        );
        for (wrong, why) in [
            (json!(null), "missing"),
            (json!({}), "`Way` is missing"),
            (json!({ "way": [] }), "`Way` is missing"),
            (json!({ "way": ["never"] }), "`Way` does not fit"),
            (json!({ "way": ["Now", "later"] }), "`Way` does not fit"),
            (json!({ "way": "Now" }), "`Way` does not fit"),
            (json!({ "way": ["Now"], "systems": ["Linux", "Linux"] }), "`Systems` does not fit"),
            (json!({ "way": ["Now"], "most": "7" }), "`Limit` does not fit"),
            (json!({ "way": ["Now"], "tag": "yes" }), "`Set a tag` does not fit"),
            (json!({ "way": ["Now"], "day": "2027-02-29" }), "`Day` does not fit"),
            (json!({ "way": ["Now"], "day": "31.03.2027" }), "`Day` does not fit"),
            (json!({ "way": ["Now"], "note": "x".repeat(MAX_LONG + 1) }), "`Note` does not fit"),
            (json!({ "way": ["Now"], "approved": true }), "no field `approved`"),
        ] {
            let error = form.accept(&wrong).unwrap_err();
            assert!(error.contains(why), "{wrong}: {error}");
        }
    }

    #[test]
    fn what_misleads_or_is_too_much_is_refused() {
        let field = |id: &str, label: &str| json!({ "component": "TextField", "id": id, "label": label });
        let choice = |options: Value, value: Value| json!([{ "component": "ChoicePicker", "id": "a", "label": "A", "options": options, "value": value }]);
        let many: Vec<Value> = (0..=MAX_PARTS).map(|at| field(&format!("f{at}"), "F")).collect();
        for (parts, why) in [
            (json!([]), "nothing to fill in"),
            (json!([{ "component": "Text", "text": "Hello" }]), "nothing to fill in"),
            (json!(many), "at most"),
            (json!([field("a", "A"), field("a", "B")]), "same `id`"),
            (json!([field("a b", "A")]), "`id`"),
            (json!([field("a", " ")]), "`label`"),
            (json!([field("a", "Your API-Key")]), "secrets"),
            (json!([field("db_password", "Word")]), "secrets"),
            (choice(json!(["One"]), json!([])), "2 to"),
            (choice(json!(["One", "One"]), json!([])), "same `value`"),
            (choice(json!(["One", "Two"]), json!(["One", "Two"])), "only one"),
            (choice(json!(["One", "Two"]), json!(["Three"])), "does not fit"),
            (
                json!([{ "component": "DateTimeInput", "id": "a", "label": "A", "value": "soon" }]),
                "does not fit",
            ),
            (
                json!([{ "component": "BarChart", "label": "A", "bars": [{ "label": "x", "value": -1 }] }]),
                "bars",
            ),
        ] {
            let error = form(parts.clone()).check().unwrap_err();
            assert!(error.contains(why), "{parts}: {error}");
        }
        for unknown in ["Image", "Button", "Modal"] {
            let part = json!({ "component": unknown, "id": "a", "label": "A", "url": "https://example.com" });
            assert!(serde_json::from_value::<Part>(part).is_err());
        }
        let covered = json!({ "component": "TextField", "id": "a", "label": "A", "variant": "obscured" });
        assert!(serde_json::from_value::<Part>(covered).is_err());
    }
}
