//! Argument schemas and value conversion for setting actions. The action registry,
//! shortcut export, and request validation use these methods on `Decl`.

use serde_json::{Value, json};

use super::{CHARACTER_SPACING, Choice, Decl, Kind};
use crate::settings::{
    CHARACTER_SPACING_PCT, CHARACTER_SPACING_PX, CharacterSpacingUnit, SoundChoice, TerminalFontWeight,
};

pub(super) fn parse_spacing(text: &str, current_unit: CharacterSpacingUnit) -> Option<(i16, CharacterSpacingUnit)> {
    let text = text.trim();
    let (digits, unit) = if let Some(digits) = text.strip_suffix('%') {
        (digits, CharacterSpacingUnit::Percent)
    } else if let Some(digits) = text.strip_suffix("px") {
        (digits, CharacterSpacingUnit::Pixels)
    } else {
        (text, current_unit)
    };
    let value = digits.trim().parse::<i16>().ok()?;
    let range = match unit {
        CharacterSpacingUnit::Percent => CHARACTER_SPACING_PCT,
        CharacterSpacingUnit::Pixels => CHARACTER_SPACING_PX,
    };
    range.contains(&value).then_some((value, unit))
}

/// A fallback list the action can take. The Mac sends one comma-separated
/// string; this branch also takes an array of names. Each name is trimmed,
/// exact duplicates keep their first place, and one bad name rejects the
/// whole list rather than saving part of it.
pub fn parse_font_fallbacks(value: &Value) -> Result<Vec<String>, String> {
    let names: Vec<&str> = match value {
        Value::String(text) => text.split(',').map(str::trim).filter(|name| !name.is_empty()).collect(),
        Value::Array(items) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err("Fallback Fonts takes only strings".to_owned());
                };
                let name = name.trim();
                if name.is_empty() {
                    return Err("Fallback Fonts can't hold an empty name".to_owned());
                }
                names.push(name);
            }
            names
        }
        _ => return Err("Fallback Fonts takes a comma-separated string of font names".to_owned()),
    };
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        if name.chars().any(char::is_control) {
            return Err(format!("Fallback Fonts can't hold a control character in “{name}”"));
        }
        if !out.iter().any(|seen| seen == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

/// Every name a weight action takes, key and label, for its argument schema.
fn weight_argument_names() -> Vec<String> {
    let mut names: Vec<String> = TerminalFontWeight::ALL
        .iter()
        .flat_map(|weight| [weight.key().to_owned(), weight.label().to_owned()])
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

const INCREASE_DESCRIPTION: &str = "Move up by this many steps.";
const DECREASE_DESCRIPTION: &str = "Move down by this many steps.";
const RESET_DESCRIPTION: &str = "Set to true to restore the default.";
pub(super) const NUMBER_VALUE_DESCRIPTION: &str =
    "Set a number. Values outside the allowed range stop at its minimum or maximum.";

/// These four actions take the same activity options.
fn status_schema() -> Value {
    json!({
        "properties": {
            "dock_badge": {
                "description": "Count this status in the badge on supported launchers.",
                "type": "boolean",
            },
            "notifications": {
                "description": "Send a desktop notification for this status.",
                "type": "boolean",
            },
            "sound": {
                "description": "Play a sound for this status.",
                "type": "boolean",
            },
            "sound_name": {
                "description": "Choose the sound to play.",
                "enum": ["attention", "warning", "error", "success", "ready", "loading", "tap"],
                "type": "string",
            },
            "tabs": {
                "description": "Show this status in tabs.",
                "type": "boolean",
            },
            "value": {
                "description": "Enable or disable this status without changing its individual options. Run without arguments to toggle it.",
                "type": "boolean",
            },
        },
        "type": "object",
    })
}

impl Choice {
    pub(super) fn local_key<'a>(&self, value: &'a str) -> &'a str {
        self.mac_values.iter().find(|(mac, _)| *mac == value).map_or(value, |(_, local)| local)
    }

    fn argument_key<'a>(&self, local: &'a str) -> &'a str {
        self.mac_values.iter().find(|(_, key)| *key == local).map_or(local, |(mac, _)| mac)
    }

    pub(super) fn argument_keys(&self) -> Vec<String> {
        let mut keys: Vec<_> = self.mac_values.iter().map(|(mac, _)| (*mac).to_owned()).collect();
        let (extras, aliases): (Vec<_>, Vec<_>) = (self.values)()
            .into_iter()
            .map(|(key, _)| key)
            .filter(|key| !keys.contains(key))
            .partition(|key| self.argument_key(key) == key);
        keys.extend(extras);
        keys.extend(aliases);
        keys
    }
}

impl Decl {
    /// A weight argument as the numeric key its choice stores: a number, a
    /// numeric string, or one of the nine names.
    pub(super) fn weight_key(&self, value: &Value) -> Option<String> {
        match value {
            Value::Number(number) => number
                .as_u64()
                .and_then(|number| u16::try_from(number).ok())
                .filter(|number| crate::settings::FONT_WEIGHTS.contains(number))
                .map(|number| number.to_string()),
            Value::String(text) if self.field == "bold_weight" && text == "auto" => Some(text.clone()),
            Value::String(text) => TerminalFontWeight::parse_any(text).map(|weight| weight.number().to_string()),
            _ => None,
        }
    }

    /// The wire spelling for a Settings > Shortcuts ID's local key.
    pub fn shortcut_value<'a>(&self, key: &'a str) -> &'a str {
        match &self.kind {
            Kind::Choice(c) => c.argument_key(key),
            _ => key,
        }
    }

    /// Whether its Settings control steps, so its action takes `increase`,
    /// `decrease` and `reset` as well as `value`.
    pub(crate) fn has_steps(&self) -> bool {
        match &self.kind {
            Kind::Number(n) => n.step > 0.0,
            Kind::Choice(c) => c.step.is_some(),
            _ => false,
        }
    }

    /// Checks a step action's one argument and returns the value its command
    /// carries: the scalar for `value`, or the step or reset object.
    fn step_arguments(&self, map: &serde_json::Map<String, Value>) -> Result<Option<Value>, String> {
        if map.len() != 1 {
            return Err("takes exactly one of “value”, “increase”, “decrease” or “reset”".to_owned());
        }
        let (key, value) = map.iter().next().expect("one argument");
        match key.as_str() {
            "value" if self.takes(value) => Ok(Some(value.clone())),
            "value" => Err(format!("can't be set to {value}")),
            "increase" | "decrease" => {
                if value.as_i64().is_none_or(|n| n < 1) {
                    return Err(format!("needs “{key}” as a whole number of steps from 1"));
                }
                Ok(Some(json!({key: value})))
            }
            "reset" if value.is_boolean() => Ok(Some(json!({"reset": value}))),
            "reset" => Err("needs “reset” as true or false".to_owned()),
            other => Err(format!("has no argument “{other}”")),
        }
    }

    fn status_argument(&self, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "value" | "dock_badge" | "notifications" | "sound" | "tabs" if !value.is_boolean() => {
                Err(format!("needs “{key}” as true or false"))
            }
            "sound_name" => match value.as_str() {
                Some("loading") => Err("plays no Loading sound on Linux".to_owned()),
                Some(name) if SoundChoice::parse(name).is_some() => Ok(()),
                Some(name) => Err(format!("has no sound named “{name}”")),
                None => Err("needs “sound_name” as a string".to_owned()),
            },
            "value" | "dock_badge" | "notifications" | "sound" | "tabs" => Ok(()),
            other => Err(format!("has no argument “{other}”")),
        }
    }

    pub(crate) fn requires_text_argument(&self) -> bool {
        matches!(self.kind, Kind::ValidatedText { required: true, .. })
    }

    /// The local value a request's argument object asks for, or why this
    /// action can't take it. `None` leaves the choice of what to run to the caller.
    pub fn arguments(&self, args: Option<&Value>) -> Result<Option<Value>, String> {
        let missing = || {
            if self.requires_text_argument() { Err("needs a string “value”".to_owned()) } else { Ok(None) }
        };
        let Some(args) = args else { return missing() };
        let Some(map) = args.as_object() else {
            return Err("takes its arguments as a JSON object".to_owned());
        };
        if map.is_empty() {
            return missing();
        }
        if matches!(self.kind, Kind::Status { .. }) {
            for (key, value) in map {
                self.status_argument(key, value)?;
            }
            return Ok(Some(Value::Object(map.clone())));
        }
        if self.has_steps() {
            return self.step_arguments(map);
        }
        if map.len() != 1 || !map.contains_key("value") {
            return Err("has no argument besides “value”".to_owned());
        }
        let value = &map["value"];
        if !self.takes(value) {
            return Err(format!("can't be set to {value}"));
        }
        let value = match (&self.kind, value.as_str()) {
            (Kind::Choice(c), Some(key)) => json!(c.local_key(key)),
            _ => value.clone(),
        };
        Ok(Some(value))
    }

    /// The `value` argument, as `client.keymap` declares it. A stepped action
    /// also lists the Mac's `increase`, `decrease` and `reset`, and a status
    /// action its per-status fields.
    pub fn schema(&self) -> Value {
        if matches!(self.kind, Kind::Status { .. }) {
            return status_schema();
        }
        let value = match &self.kind {
            Kind::Toggle { .. } => json!({"type": "boolean"}),
            Kind::Choice(c) if c.faces => json!({"type": "string", "minLength": 1}),
            Kind::Choice(c) if c.fixed && matches!(self.field, "font_weight" | "bold_weight") => {
                let mut names: Vec<String> = (c.values)().into_iter().map(|(key, _)| key).collect();
                names.extend(weight_argument_names());
                names.sort_unstable();
                names.dedup();
                json!({
                    "oneOf": [
                        {"type": "integer", "minimum": 100, "maximum": 900},
                        {"type": "string", "enum": names},
                    ]
                })
            }
            Kind::Choice(c) if c.fixed && c.nearest.is_some() => {
                let keys: Vec<String> = (c.values)().into_iter().map(|(k, _)| k).collect();
                json!({
                    "oneOf": [
                        {"type": "string", "enum": keys},
                        {"type": "number"},
                    ]
                })
            }
            Kind::Choice(c) if c.fixed => json!({"type": "string", "enum": c.argument_keys()}),
            Kind::Choice(c) if c.key_list.is_some() => {
                json!({"type": "string", "enum": c.key_list.unwrap_or_default()})
            }
            Kind::Choice(_) => json!({"type": "string", "minLength": 1}),
            Kind::Number(n) if self.name == CHARACTER_SPACING => json!({
                "oneOf": [
                    {"type": "integer", "minimum": n.min as i64, "maximum": n.max as i64},
                    {"type": "string", "minLength": 1},
                ],
                "description": format!(
                    "Whole-number text with px ({} to {}) or % ({} to {}), or bare text in the current unit. A JSON integer always means percent.",
                    CHARACTER_SPACING_PX.start(), CHARACTER_SPACING_PX.end(), n.min, n.max,
                ),
            }),
            Kind::Number(n) if n.step > 0.0 => {
                // The Mac describes a stepped number's value as any number;
                // this client clamps it to the control's range on the way in.
                json!({"description": NUMBER_VALUE_DESCRIPTION, "type": "number"})
            }
            Kind::Number(n) if n.whole => {
                json!({"type": "integer", "minimum": n.min as i64, "maximum": n.max as i64})
            }
            Kind::Number(n) => json!({"type": "number", "minimum": n.min, "maximum": n.max}),
            Kind::Status { .. } => Value::Null,
            Kind::Text { .. } | Kind::ValidatedText { .. } => json!({"type": "string"}),
            Kind::TextList(_) => json!({"type": "string"}),
        };
        if self.has_steps() {
            return json!({
                "minProperties": 1,
                "properties": {
                    "decrease": {"description": DECREASE_DESCRIPTION, "type": "integer"},
                    "increase": {"description": INCREASE_DESCRIPTION, "type": "integer"},
                    "reset": {"description": RESET_DESCRIPTION, "type": "boolean"},
                    "value": value,
                },
                "type": "object",
            });
        }
        let mut schema = json!({"type": "object", "properties": {"value": value}, "additionalProperties": false});
        if self.requires_text_argument() {
            schema["required"] = json!(["value"]);
        }
        schema
    }

    /// Whether `value` is one this action can take, before any setting is
    /// read: a theme or a font is only looked for once it runs.
    pub fn takes(&self, value: &Value) -> bool {
        match &self.kind {
            Kind::Toggle { .. } => value.is_boolean(),
            Kind::Status { .. } => value.is_boolean(),
            Kind::Choice(c) if c.faces => value.as_str().is_some_and(|v| !v.trim().is_empty()),
            Kind::Choice(c) if c.fixed && matches!(self.field, "font_weight" | "bold_weight") => {
                self.weight_key(value).is_some()
            }
            Kind::Choice(c) if c.fixed => {
                value.as_str().is_some_and(|k| {
                    c.mac_values.iter().any(|(mac, _)| *mac == k) || (c.values)().iter().any(|(key, _)| key == k)
                }) || (c.nearest.is_some() && value.as_f64().is_some_and(f64::is_finite))
            }
            Kind::Choice(c) if c.key_list.is_some() => {
                value.as_str().is_some_and(|k| c.key_list.unwrap_or_default().contains(&k))
            }
            Kind::Choice(_) => value.as_str().is_some_and(|k| !k.trim().is_empty()),
            Kind::Number(_) if self.name == CHARACTER_SPACING && value.is_string() => {
                // Without the current setting, accept bare text in either range.
                let text = value.as_str().unwrap_or_default();
                parse_spacing(text, CharacterSpacingUnit::Percent).is_some()
                    || parse_spacing(text, CharacterSpacingUnit::Pixels).is_some()
            }
            // A stepped number's schema is the Mac's, which leaves the
            // range to the setting: anything finite moves to the nearest end.
            Kind::Number(n) if n.step > 0.0 => value.as_f64().is_some_and(f64::is_finite),
            Kind::Number(n) => value
                .as_f64()
                .is_some_and(|v| v >= n.min && v <= n.max && (!n.whole || value.is_i64() || value.is_u64())),
            Kind::Text { .. } | Kind::ValidatedText { .. } => value.is_string(),
            Kind::TextList(_) => parse_font_fallbacks(value).is_ok(),
        }
    }

    /// The values a key can be bound to without reading any file: the
    /// choices this build knows, which the page lists one row each. A theme
    /// or a font is looked for on disk, so a key binding cannot name one.
    pub fn bindable_values(&self) -> Vec<String> {
        match &self.kind {
            Kind::Choice(c) if c.fixed => (c.values)().into_iter().map(|(key, _)| key).collect(),
            Kind::Choice(c) if c.key_list.is_some() => {
                c.key_list.unwrap_or_default().iter().map(|key| (*key).to_owned()).collect()
            }
            _ => Vec::new(),
        }
    }
}
