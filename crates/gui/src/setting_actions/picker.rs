//! Rows, current-value labels, and second steps for setting actions. The command
//! registry, palette, and workspace use these views of the declarations.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{
    CHARACTER_SPACING, CHARACTER_SPACING_PX_ACTION, Decl, Kind, NEW_SESSION_DEFAULT_FOLDER_ACTION, Number, SSH_AGENT,
    Shown, find, parse_font_fallbacks, schema::parse_spacing,
};
use crate::{
    commands::palette_key_hint,
    keybind::Keymap,
    palette::{Action, Item},
    settings::{
        CHARACTER_SPACING_PCT, CHARACTER_SPACING_PX, CharacterSpacingUnit, EnumSetting, Settings,
        parse_new_session_default_folder,
    },
    workspace::Command,
};

fn show_spacing(value: i16, unit: CharacterSpacingUnit) -> String {
    match unit {
        CharacterSpacingUnit::Percent => format!("{value}%"),
        CharacterSpacingUnit::Pixels => format!("{value} px"),
    }
}

/// The Font style as its row reads: the face chosen from the terminal font,
/// else the Font style key. Reads the face list from the cache, so drawing a
/// palette row never runs fontconfig.
pub(super) fn current_font_style(s: &Settings) -> String {
    let family = s.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
    match &s.font_face {
        Some(face) if face.family.eq_ignore_ascii_case(family) => {
            crate::settings_window::model::cached_face(family, &face.style)
                .map_or_else(|| s.font_style.value_key().to_owned(), |installed| installed.style)
        }
        _ => s.font_style.value_key().to_owned(),
    }
}

/// The rows for a face list: the terminal font's installed faces, in the
/// order Settings lists them, and the one the terminal draws. `None` until
/// the cache holds a static family's faces, so the four styles stand in.
fn font_face_values(s: &Settings) -> Option<(Vec<(String, String)>, String)> {
    let family = s.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
    let faces = crate::settings_window::model::cached_faces(family)?;
    let faces = faces?;
    let current = crate::settings_window::font_picker::current_face(s, &faces)?;
    Some((faces.into_iter().map(|face| (face.style.clone(), face.style)).collect(), current.style))
}

/// The settings whose rows Developer Mode keeps out of sight. They keep
/// their values while hidden.
pub const DEVELOPER_ONLY_FIELDS: &[&str] = &["terminal_anchoring", "new_quick_switcher"];

/// Whether a setting's row shows with `s`: the experimental ones wait for
/// Developer Mode.
pub fn row_shown(decl: &Decl, s: &Settings) -> bool {
    s.developer_mode || !DEVELOPER_ONLY_FIELDS.contains(&decl.field)
}

/// Whether the terminal font's weight can be changed: a family with a `wght`
/// axis, or a saved weight to return from. A family whose axis hasn't been
/// read yet stays offered, so a variable family is never wrongly disabled.
fn weight_step_shown(s: &Settings) -> bool {
    let family = s.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
    let cached = crate::settings_window::model::cached_weight_axis(family);
    cached.is_none() || crate::settings_window::model::weight_stepper(cached.flatten(), s.font_weight).2
}

/// Whether its palette row opens a second step.
pub fn row_asks(name: &str) -> bool {
    find(name).is_some_and(|d| d.asks() || matches!(d.shown, Some(Shown::Ask(_))))
}

impl Decl {
    pub fn row_title(&self) -> &'static str {
        self.row.unwrap_or(self.title)
    }

    /// Its rows name the value they set, so the change needs no toast to
    /// say what it was.
    pub fn says_its_value(&self) -> bool {
        matches!(self.shown, Some(Shown::Options(_)))
    }

    /// Its palette rows, as they read with the settings `s`.
    pub(crate) fn palette_tail(&self, s: &Settings) -> String {
        match self.activity_kind() {
            Some(kind) => (if s.activity_rule(kind).enabled { "On" } else { "Off" }).to_owned(),
            None => self.state(s),
        }
    }

    pub fn rows(&self, keys: &Keymap, s: &Settings) -> Vec<Item> {
        let cmd = Command::Setting(self.name, None);
        let item = |title: &str, cmd| Item {
            keywords: self.keywords.unwrap_or_default().to_owned(),
            ..Item::new(title, Action::Run(cmd))
        };
        let changing = |title: &str| Item {
            keys: palette_key_hint(&cmd, keys),
            tail: Some(self.palette_tail(s)),
            ..item(title, cmd.clone())
        };
        if self.field == "font_weight" && !weight_step_shown(s) {
            return Vec::new();
        }
        match (self.shown, &self.kind) {
            (Some(Shown::Options(rows)), Kind::Choice(c)) => {
                let current = (c.get)(s);
                rows.iter()
                    .map(|(key, title)| Item { current: *key == current, ..item(title, self.command(json!(key))) })
                    .collect()
            }
            (Some(Shown::Ask(title)), _) => vec![changing(title)],
            (shown, Kind::Toggle { get, .. }) => {
                let (off, on) = match shown {
                    Some(Shown::Switch(off, on)) => (off.to_owned(), on.to_owned()),
                    _ => match self.row_title().strip_prefix("Show ") {
                        Some(what) => (format!("Show {what}"), format!("Hide {what}")),
                        None => (format!("Enable {}", self.row_title()), format!("Disable {}", self.row_title())),
                    },
                };
                vec![Item { keys: keys.hint(&cmd), ..item(if get(s) { &on } else { &off }, cmd.clone()) }]
            }
            (Some(Shown::Change(what)), _) => vec![changing(&format!("Change {what}"))],
            _ => vec![changing(&format!("Change {}", self.row_title()))],
        }
    }

    /// The name its second step goes by: the row's without "Change", which
    /// the step's chip shows and its placeholder names.
    pub fn step_name(&self) -> &'static str {
        match self.shown {
            Some(Shown::Change(what)) => what,
            _ => self.title,
        }
    }

    /// What the setting is now, as its row and the toast after a change
    /// say it.
    pub fn state(&self, s: &Settings) -> String {
        if self.name == SSH_AGENT {
            let path = s.ssh_agent_socket.trim();
            return if path.is_empty() {
                crate::known_agents::agent_label("system").to_owned()
            } else {
                crate::known_agents::cached_label(path)
                    .map_or_else(|| crate::known_agents::agent_label("custom").to_owned(), str::to_owned)
            };
        }
        match &self.kind {
            Kind::Toggle { get, .. } => (if get(s) { "On" } else { "Off" }).to_owned(),
            Kind::Choice(c) => {
                let key = (c.get)(s);
                let label = c.fixed.then(|| (c.values)().into_iter().find(|(k, _)| *k == key).map(|(_, l)| l));
                label.flatten().unwrap_or(key)
            }
            Kind::Number(_)
                if self.name == CHARACTER_SPACING && s.character_spacing_unit == CharacterSpacingUnit::Pixels =>
            {
                show_spacing(s.character_spacing_px, CharacterSpacingUnit::Pixels)
            }
            Kind::Number(n) => n.show((n.get)(s)),
            Kind::Status { kind } => s.activity_rule(*kind).summary(),
            Kind::Text { get, empty, .. } => {
                Some(get(s)).filter(|t| !t.is_empty()).unwrap_or_else(|| (*empty).to_owned())
            }
            Kind::ValidatedText { is_set, empty, filled, .. } => (if is_set(s) { *filled } else { *empty }).to_owned(),
            Kind::TextList(list) => {
                let families = (list.get)(s);
                if families.is_empty() { "Default".to_owned() } else { families.join(", ") }
            }
        }
    }

    fn command(&self, value: Value) -> Command {
        Command::Setting(self.name, Some(value))
    }

    /// The rows of its second palette step: every value of a choice, the
    /// current one checked, or what a number or text field offers before
    /// anything is typed.
    pub fn values(&self, s: &Settings) -> Vec<Item> {
        match &self.kind {
            Kind::Choice(c) => {
                // Font style lists the terminal font's own faces where the
                // cache holds them, as Settings does, and the four styles
                // otherwise.
                if c.faces
                    && let Some((values, current)) = font_face_values(s)
                {
                    return self.choice_rows(values, &current, None);
                }
                if self.name == super::BOLD_WEIGHT_ACTION {
                    use crate::settings_window::model;
                    let family = s.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
                    let weights = match (model::cached_weight_axis(family), model::cached_faces(family)) {
                        (Some(axis), Some(faces)) => model::bold_weights(axis, faces.as_deref(), s.bold_weight),
                        // Until the family is known, only offer reset and the saved request.
                        _ => std::iter::once(None).chain(s.bold_weight.map(Some)).collect(),
                    };
                    return weights
                        .into_iter()
                        .map(|weight| {
                            // Numeric arguments cover every face. String keys name only presets.
                            let value = weight.map_or_else(|| json!("auto"), |n| json!(n));
                            Item {
                                current: weight == s.bold_weight,
                                ..Item::new(&model::bold_weight_label(weight), Action::Run(self.command(value)))
                            }
                        })
                        .collect();
                }
                let current = (c.get)(s);
                // The font list already reads fontconfig once for mono and
                // once for all families; don't read mono a second time to
                // group it.
                let (values, mono) = if c.grouped {
                    let mono = crate::settings_window::model::installed_mono_fonts();
                    let all = crate::settings_window::model::installed_all_fonts();
                    (crate::settings_window::model::font_choice_values(&mono, &all), Some(mono))
                } else {
                    ((c.values)(), None)
                };
                self.choice_rows(values, &current, mono.as_deref())
            }
            Kind::Toggle { get, .. } => [(false, "Off"), (true, "On")]
                .into_iter()
                .map(|(on, label)| Item {
                    current: on == get(s),
                    ..Item::new(label, Action::Run(self.command(json!(on))))
                })
                .collect(),
            Kind::Number(_) | Kind::Text { .. } | Kind::ValidatedText { .. } | Kind::TextList(_) => {
                self.typed_rows(Some(s), "").unwrap_or_default()
            }
            Kind::Status { .. } => Vec::new(),
        }
    }

    pub(crate) fn choice_rows(
        &self,
        values: Vec<(String, String)>,
        current: &str,
        mono: Option<&[String]>,
    ) -> Vec<Item> {
        let hints = self.theme_hints();
        values
            .into_iter()
            .map(|(key, label)| {
                let heading = mono.map(|names| {
                    if names.iter().any(|n| n.eq_ignore_ascii_case(&key)) { "Monospaced Fonts" } else { "Other Fonts" }
                });
                Item {
                    current: key == current,
                    heading,
                    detail: hints.get(&key).cloned(),
                    ..Item::new(&label, Action::Run(self.command(json!(key))))
                }
            })
            .collect()
    }

    /// The hint each theme row shows in the Light and Dark Theme lists, where
    /// two rows that would read the same need telling apart. Empty for every
    /// other choice, so the theme catalog is read only where it is listed.
    fn theme_hints(&self) -> BTreeMap<String, String> {
        if !matches!(self.name, "client.setting.themes.light.palette" | "client.setting.themes.dark.palette") {
            return BTreeMap::new();
        }
        crate::themes::catalog().into_iter().filter_map(|entry| Some((entry.name, entry.hint?.to_owned()))).collect()
    }

    /// The rows for what is typed in a number or text field, for tests that
    /// don't need the settings in use. `None` for a list of values, which the
    /// palette filters as it does any list. A number keeps its presets above
    /// what is typed, and adds the typed value below them.
    #[cfg(test)]
    pub fn typed(&self, query: &str) -> Option<Vec<Item>> {
        self.typed_rows(None, query)
    }

    /// The same rows with the settings in use, which a bare Character
    /// Spacing number reads its unit from.
    pub fn typed_with(&self, settings: &Settings, query: &str) -> Option<Vec<Item>> {
        self.typed_rows(Some(settings), query)
    }

    /// `current` reads the tick on a preset that is the value in use.
    fn typed_rows(&self, current: Option<&Settings>, query: &str) -> Option<Vec<Item>> {
        let query = if self.name == NEW_SESSION_DEFAULT_FOLDER_ACTION {
            let Ok(folder) = parse_new_session_default_folder(query) else { return Some(Vec::new()) };
            folder
        } else {
            query.trim()
        };
        let reset = |value: Value, shown: String| Item {
            tail: Some(shown),
            ..Item::new("Reset to Default", Action::Run(self.command(value)))
        };
        Some(match &self.kind {
            Kind::Number(n) if query.is_empty() => {
                let default = (n.get)(&Settings::default());
                let mut rows = n.preset_rows(self, current);
                // A stepped number resets every field it owns, which the
                // blink interval's speed needs too.
                let action = if n.step > 0.0 { json!({"reset": true}) } else { n.json(default) };
                rows.push(reset(action, n.show(default)));
                rows
            }
            Kind::Number(_) if self.name == CHARACTER_SPACING => self.spacing_rows(current, query),
            Kind::Number(n) => {
                let digits = query.trim_end_matches(|c: char| c.is_alphabetic() || c == '%' || c.is_whitespace());
                match digits.parse::<f64>() {
                    Ok(v) if v >= n.min && v <= n.max && (!n.whole || v.fract() == 0.0) => {
                        let mut rows = n.preset_rows(self, None);
                        rows.push(Item::new(&format!("Set to {}", n.show(v)), Action::Run(self.command(n.json(v)))));
                        rows
                    }
                    _ => Vec::new(),
                }
            }
            Kind::Text { empty, .. } | Kind::ValidatedText { empty, .. } if query.is_empty() => {
                vec![reset(json!(""), (*empty).to_owned())]
            }
            Kind::Text { .. } => vec![Item::new(&format!("Use “{query}”"), Action::Run(self.command(json!(query))))],
            Kind::ValidatedText { set_title, .. } => {
                vec![Item::new(set_title, Action::Run(self.command(json!(query))))]
            }
            Kind::TextList(_) if query.is_empty() => vec![
                Item::new("Edit in Advanced Font Settings", Action::Run(Command::EditFallbackFonts)),
                reset(json!([]), "Default".to_owned()),
            ],
            Kind::TextList(_) => {
                let parsed = if query.starts_with('[') {
                    serde_json::from_str::<Value>(query).ok().map(|value| parse_font_fallbacks(&value))
                } else {
                    Some(parse_font_fallbacks(&json!(query)))
                };
                match parsed {
                    Some(Ok(names)) => {
                        vec![Item::new("Use these fonts", Action::Run(self.command(json!(names.join(", ")))))]
                    }
                    _ => Vec::new(),
                }
            }
            Kind::Toggle { .. } | Kind::Choice(_) | Kind::Status { .. } => return None,
        })
    }

    /// The rows for Character Spacing, whose one step takes either the
    /// percent or the pixel range: the suffix typed decides, and a bare
    /// number takes the unit in use.
    fn spacing_rows(&self, current: Option<&Settings>, query: &str) -> Vec<Item> {
        let selected = current.map_or_else(CharacterSpacingUnit::default, |s| s.character_spacing_unit);
        let Some((value, unit)) = parse_spacing(query, selected) else { return Vec::new() };
        // Run the unit that the palette showed, even if it's no longer selected.
        let name = match unit {
            CharacterSpacingUnit::Percent => self.name,
            CharacterSpacingUnit::Pixels => CHARACTER_SPACING_PX_ACTION,
        };
        let shown = show_spacing(value, unit);
        vec![Item::new(&format!("Set to {shown}"), Action::Run(Command::Setting(name, Some(json!(value)))))]
    }

    /// The field's placeholder in its second step: the choice it offers, or
    /// the range it takes, as the Mac app names it.
    pub fn placeholder(&self) -> String {
        match &self.kind {
            Kind::Number(_) if self.name == CHARACTER_SPACING => format!(
                "{}–{} px or {}–{}%",
                CHARACTER_SPACING_PX.start(),
                CHARACTER_SPACING_PX.end(),
                CHARACTER_SPACING_PCT.start(),
                CHARACTER_SPACING_PCT.end()
            ),
            Kind::Number(n) if n.presets_are_every_value() => format!("Select {}…", self.step_name()),
            Kind::Number(n) if !n.presets.is_empty() => {
                format!("Preset or {}–{}…", n.show(n.min), n.show(n.max))
            }
            Kind::Number(n) => format!("{}–{}", n.show(n.min), n.show(n.max)),
            Kind::Text { .. } => "Type a value…".to_owned(),
            Kind::ValidatedText { empty, .. } => (*empty).to_owned(),
            Kind::TextList(_) => "Noto Sans Mono, Noto Color Emoji".to_owned(),
            Kind::Toggle { .. } | Kind::Choice(_) | Kind::Status { .. } => format!("Select {}…", self.step_name()),
        }
    }
}

impl Number {
    fn json(&self, v: f64) -> Value {
        if self.whole { json!(v.round() as i64) } else { json!(v) }
    }

    fn show(&self, v: f64) -> String {
        let shown = if self.whole || v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.1}") };
        format!("{shown}{}", self.unit)
    }

    /// Its preset rows, the one in use ticked when `s` says.
    fn preset_rows(&self, decl: &Decl, s: Option<&Settings>) -> Vec<Item> {
        let current = s.map(|s| (self.get)(s));
        self.presets
            .iter()
            .map(|p| {
                let run = match p.sets {
                    Some((name, key)) => Command::Setting(name, Some(json!(key))),
                    None => decl.command(self.json(p.value)),
                };
                Item {
                    current: current.is_some_and(|current| (current - p.value).abs() < 0.5),
                    tail: p.tail.map(str::to_owned),
                    ..Item::new(p.label, Action::Run(run))
                }
            })
            .collect()
    }

    /// Whether its presets are every value it takes, so the step reads as a
    /// list of them rather than a field with presets.
    fn presets_are_every_value(&self) -> bool {
        self.whole
            && self.presets.len() as f64 == self.max - self.min + 1.0
            && self.presets.iter().enumerate().all(|(i, p)| p.value == self.min + i as f64)
    }
}
