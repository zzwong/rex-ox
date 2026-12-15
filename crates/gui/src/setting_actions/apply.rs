//! Apply a declared action to `Settings`. The workspace owns saving and live
//! updates; this module resolves the action's value and changes the settings it receives.

use serde_json::{Value, json};

use super::{
    CHARACTER_SPACING, Choice, Decl, Kind, Number, SSH_AGENT, parse_font_fallbacks, schema::parse_spacing, theme_values,
};
use crate::settings::{ActivityKind, ActivityRule, CharacterSpacingUnit, FontStyle, Settings, SoundChoice};

/// What choosing one of SSH Agent's keys does before any setting changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentStep {
    /// The saved path goes back to empty, for SSH_AUTH_SOCK.
    System,
    /// A named agent, whose socket is rechecked before it is saved.
    Named(&'static str),
    /// Remote Hosts > SSH with its Custom editor open; nothing is saved.
    Custom,
    /// A Mac-only integration that this client refuses by name.
    MacOnly,
}

pub fn agent_step(value: &Value) -> Option<AgentStep> {
    Some(match value.as_str()? {
        "system" => AgentStep::System,
        "secretive" => AgentStep::MacOnly,
        "1password" => AgentStep::Named("1password"),
        "bitwarden" => AgentStep::Named("bitwarden"),
        "yubikey_agent" => AgentStep::Named("yubikey_agent"),
        "gpg_agent" => AgentStep::Named("gpg_agent"),
        "custom" => AgentStep::Custom,
        _ => return None,
    })
}

pub(crate) fn builtin_font_style(value: &str) -> Option<FontStyle> {
    let label = value.trim();
    FontStyle::parse(label)
        .or_else(|| FontStyle::ALL.iter().copied().find(|style| style.label().eq_ignore_ascii_case(label)))
}

/// Sets Font style from one of its four keys or labels, or from a face the
/// terminal font installs, which is remembered with the family it belongs to
/// and leaves the fallback slant of its own. False for a name the family has
/// no face for.
///
/// The caller reads the family's faces before any settings file is locked, so
/// this only looks them up.
pub(super) fn set_terminal_font_style(s: &mut Settings, value: &str) -> bool {
    let label = value.trim();
    if let Some(style) = builtin_font_style(label) {
        s.font_style = style;
        s.font_face = None;
        return true;
    }
    let family = s.font_family.clone().unwrap_or_else(|| crate::stage::FONT_FAMILY.to_owned());
    let Some(face) = crate::settings_window::model::installed_face(&family, label) else { return false };
    s.font_style = if face.italic { FontStyle::Italic } else { FontStyle::Regular };
    s.font_face = Some(crate::settings::FontFace { family, style: face.style });
    true
}

pub(super) fn set_theme(s: &mut Settings, name: &str, dark: bool) -> bool {
    if !theme_values(dark).iter().any(|(n, _)| n == name) {
        return false;
    }
    s.set_named_theme(dark, name);
    true
}

fn rule_mut(s: &mut Settings, kind: ActivityKind) -> &mut ActivityRule {
    match kind {
        ActivityKind::Working => &mut s.working_rule,
        ActivityKind::Blocked => &mut s.blocked_rule,
        ActivityKind::Error => &mut s.error_rule,
        ActivityKind::Done => &mut s.done_rule,
    }
}

impl Decl {
    /// Whether a chooser or editor is available, independently of what a
    /// binding with no arguments does.
    pub fn asks(&self) -> bool {
        !matches!(self.kind, Kind::Toggle { .. } | Kind::Status { .. })
    }

    pub fn cycles(&self) -> bool {
        // Font style is text on the Mac and weight is a number, so neither
        // has a list to step through.
        matches!(&self.kind, Kind::Choice(c) if c.fixed && c.step.is_none())
            && !matches!(self.field, "font_style" | "font_weight" | "bold_weight")
    }

    pub fn needs_value(&self) -> bool {
        self.asks() && !self.cycles()
    }

    /// The next distinct setting in schema order, as a local key.
    pub fn next_choice(&self, s: &Settings) -> Option<Value> {
        let Kind::Choice(c) = &self.kind else { return None };
        if !self.cycles() {
            return None;
        }
        let mut keys = Vec::new();
        for value in c.argument_keys() {
            let key = c.local_key(&value);
            if !keys.iter().any(|k| k == key) {
                keys.push(key.to_owned());
            }
        }
        let current = (c.get)(s);
        let next = keys.iter().position(|k| *k == current).and_then(|i| keys.get(i + 1)).or_else(|| keys.first());
        next.map(|key| json!(key))
    }

    /// Sets `s` to `value`, or flips a switch or cycles a choice given none.
    pub fn apply(&self, s: &mut Settings, value: Option<&Value>) -> Result<(), String> {
        let next = if value.is_none() { self.next_choice(s) } else { None };
        let value = value.or(next.as_ref());
        if let Some(v) = value
            && (!v.is_object() || matches!(self.kind, Kind::ValidatedText { .. }))
            && !self.takes(v)
        {
            return if matches!(self.kind, Kind::ValidatedText { .. }) {
                Err(format!("{} needs a text value", self.title))
            } else {
                Err(format!("{} can't be set to {v}", self.title))
            };
        }
        if self.name == SSH_AGENT {
            return match value.and_then(agent_step) {
                Some(AgentStep::System) => {
                    s.ssh_agent_socket.clear();
                    Ok(())
                }
                Some(AgentStep::Named(key)) => {
                    Err(format!("{} is checked before it is saved", crate::known_agents::agent_label(key)))
                }
                Some(AgentStep::Custom) => Err("Choosing Custom opens its socket editor; nothing is saved".to_owned()),
                Some(AgentStep::MacOnly) => Err("Secretive is only on the Mac".to_owned()),
                None => Err(format!("{} needs a value", self.title)),
            };
        }
        match (&self.kind, value) {
            (Kind::Toggle { get, set }, None) => set(s, !get(s)),
            (Kind::Toggle { set, .. }, Some(v)) => set(s, v.as_bool().unwrap_or_default()),
            (Kind::Status { kind }, None) => {
                let rule = rule_mut(s, *kind);
                rule.enabled = !rule.enabled;
            }
            (Kind::Status { kind }, Some(v)) if v.is_boolean() => {
                rule_mut(s, *kind).enabled = v.as_bool().unwrap_or_default()
            }
            (Kind::Status { kind }, Some(v)) => self.apply_status(s, *kind, v)?,
            (Kind::Choice(c), Some(v)) if v.is_object() => self.apply_choice_steps(s, c, v)?,
            (Kind::Choice(c), Some(v)) => {
                let key = if matches!(self.field, "font_weight" | "bold_weight") {
                    self.weight_key(v).unwrap_or_default()
                } else if let Some(points) = v.as_f64() {
                    c.nearest.map(|nearest| nearest(points)).unwrap_or_default()
                } else {
                    c.local_key(v.as_str().unwrap_or_default()).to_owned()
                };
                if !(c.set)(s, &key) {
                    return Err(if c.faces {
                        // A face name is only wrong for a family it isn't in.
                        let family = s.font_family.clone().unwrap_or_else(|| crate::stage::FONT_FAMILY.to_owned());
                        format!("{} has no face “{key}” in {family}", self.title)
                    } else {
                        format!("{} has no “{key}”", self.title)
                    });
                }
            }
            (Kind::Number(n), Some(v)) if v.is_object() && n.step > 0.0 => self.apply_number_steps(s, n, v)?,
            (Kind::Number(_), Some(v)) if v.is_object() => {
                return Err(format!("{} takes no arguments besides a value", self.title));
            }
            (Kind::Number(_), Some(v)) if self.name == CHARACTER_SPACING && v.is_string() => {
                let (value, unit) = parse_spacing(v.as_str().unwrap_or_default(), s.character_spacing_unit)
                    .ok_or_else(|| format!("{} can't be set to {v} in the current unit", self.title))?;
                match unit {
                    CharacterSpacingUnit::Percent => s.character_spacing_pct = value,
                    CharacterSpacingUnit::Pixels => s.character_spacing_px = value,
                }
                s.character_spacing_unit = unit;
            }
            (Kind::Number(n), Some(v)) => {
                n.set_value(s, v.as_f64().unwrap_or_default());
            }
            (Kind::Text { set, .. }, Some(v)) => set(s, v.as_str().unwrap_or_default().trim()),
            (Kind::ValidatedText { set, .. }, Some(v)) => set(s, v.as_str().unwrap_or_default())?,
            (Kind::TextList(list), Some(v)) => (list.set)(s, parse_font_fallbacks(v)?),
            (_, None) => return Err(format!("{} needs a value", self.title)),
        }
        Ok(())
    }

    fn apply_status(&self, s: &mut Settings, kind: ActivityKind, value: &Value) -> Result<(), String> {
        let args = value.as_object().ok_or_else(|| format!("{} needs its arguments as an object", self.title))?;
        let rule = rule_mut(s, kind);
        for (key, value) in args {
            match key.as_str() {
                "value" => rule.enabled = value.as_bool().unwrap_or_default(),
                "dock_badge" => rule.dock_badge = value.as_bool().unwrap_or_default(),
                "notifications" => rule.notifications = value.as_bool().unwrap_or_default(),
                "sound" => rule.play_sound = value.as_bool().unwrap_or_default(),
                "sound_name" => {
                    let name = value.as_str().unwrap_or_default();
                    rule.sound = SoundChoice::parse(name)
                        .ok_or_else(|| format!("{} has no sound named “{name}”", self.title))?;
                }
                "tabs" => rule.tabs = value.as_bool().unwrap_or_default(),
                other => return Err(format!("{} has no argument “{other}”", self.title)),
            }
        }
        Ok(())
    }

    fn apply_number_steps(&self, s: &mut Settings, n: &Number, value: &Value) -> Result<(), String> {
        let args = value.as_object().ok_or_else(|| format!("{} needs its arguments as an object", self.title))?;
        let Some((key, value)) = args.iter().next().filter(|_| args.len() == 1) else {
            return Err(format!("{} takes exactly one of “value”, “increase”, “decrease” or “reset”", self.title));
        };
        match key.as_str() {
            "value" => n.set_value(s, value.as_f64().unwrap_or_default()),
            "increase" | "decrease" => {
                let steps = value.as_i64().unwrap_or_default();
                let signed = if key == "increase" { steps } else { -steps };
                n.set_value(s, (n.get)(s) + n.step * signed as f64);
            }
            "reset" if value.as_bool().unwrap_or(false) => (n.reset)(s),
            "reset" => {}
            other => return Err(format!("{} has no argument “{other}”", self.title)),
        }
        Ok(())
    }

    fn apply_choice_steps(&self, s: &mut Settings, c: &Choice, value: &Value) -> Result<(), String> {
        let args = value.as_object().ok_or_else(|| format!("{} needs its arguments as an object", self.title))?;
        let Some((key, value)) = args.iter().next().filter(|_| args.len() == 1) else {
            return Err(format!("{} takes exactly one of “value”, “increase”, “decrease” or “reset”", self.title));
        };
        match key.as_str() {
            "value" if !value.is_object() => return self.apply(s, Some(value)),
            "increase" | "decrease" if c.step.is_some() => {
                let steps = value.as_i64().unwrap_or_default();
                c.step.unwrap()(s, if key == "increase" { steps } else { steps.saturating_neg() });
            }
            "reset" if value.as_bool().unwrap_or(false) => {
                (c.set)(s, &(c.get)(&Settings::default()));
            }
            "reset" => {}
            other => return Err(format!("{} has no argument “{other}”", self.title)),
        }
        Ok(())
    }
}

impl Number {
    /// Sets `v` as the control would: rounded where the setting is whole, and
    /// moved to the nearest end of its range.
    fn set_value(&self, s: &mut Settings, v: f64) {
        let v = v.clamp(self.min, self.max);
        (self.set)(s, if self.whole { v.round() } else { (v * 10.0).round() / 10.0 });
    }
}
