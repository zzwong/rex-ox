//! Copy mode's wire arguments, shared by action discovery and Shortcut labels.

use rex_core::{
    copy_mode::{Act, Motion, Shape},
    copy_motion::FindChar,
};
use serde_json::{Value, json};

use super::object_schema;
use crate::workspace::Command;

#[derive(Clone, Copy, Debug)]
pub enum CopyAction {
    Move,
    Select,
    Search,
    SearchAgain,
    Find,
    FindAgain,
    Count,
}

// The second column is the old Linux value under `motion`, not an alias for `to`.
const MOTIONS: &[(&str, &str, Motion)] = &[
    ("left", "left", Motion::Left),
    ("right", "right", Motion::Right),
    ("up", "up", Motion::Up),
    ("down", "down", Motion::Down),
    ("word_forward", "next_word", Motion::WordForward),
    ("word_backward", "previous_word", Motion::WordBackward),
    ("word_end", "next_word_end", Motion::WordEnd),
    ("big_word_forward", "next_big_word", Motion::BigWordForward),
    ("big_word_backward", "previous_big_word", Motion::BigWordBackward),
    ("big_word_end", "next_big_word_end", Motion::BigWordEnd),
    ("line_start", "start_of_line", Motion::LineStart),
    ("line_first_non_blank", "first_non_blank", Motion::FirstNonBlank),
    ("line_end", "end_of_line", Motion::LineEnd),
    ("screen_top", "top_of_screen", Motion::ScreenTop),
    ("screen_middle", "middle_of_screen", Motion::ScreenMiddle),
    ("screen_bottom", "bottom_of_screen", Motion::ScreenBottom),
    ("half_page_up", "half_page_up", Motion::HalfPageUp),
    ("half_page_down", "half_page_down", Motion::HalfPageDown),
    ("page_up", "page_up", Motion::PageUp),
    ("page_down", "page_down", Motion::PageDown),
    ("scroll_up", "scroll_up", Motion::ScrollUp),
    ("scroll_down", "scroll_down", Motion::ScrollDown),
    ("history_top", "top", Motion::Top),
    ("history_bottom", "bottom", Motion::Bottom),
    ("paragraph_backward", "previous_paragraph", Motion::ParagraphBackward),
    ("paragraph_forward", "next_paragraph", Motion::ParagraphForward),
    ("matching_bracket", "matching_bracket", Motion::MatchingBracket),
];
const MODES: &[(&str, Shape)] = &[("char", Shape::Chars), ("line", Shape::Lines), ("block", Shape::Block)];
const DIRECTIONS: &[(&str, bool)] = &[("forward", false), ("backward", true)];
const REPEATS: &[(&str, bool)] = &[("same", false), ("opposite", true)];

fn choice<T: Copy>(choices: &[(&str, T)], name: &str) -> Option<T> {
    choices.iter().find(|(key, _)| *key == name).map(|(_, value)| *value)
}

impl CopyAction {
    pub fn argument(self) -> &'static str {
        match self {
            Self::Move => "to",
            Self::Select => "mode",
            Self::Count => "digit",
            Self::Search | Self::SearchAgain | Self::Find | Self::FindAgain => "direction",
        }
    }

    pub(super) fn schema(self) -> Value {
        let property = match self {
            Self::Move => enum_schema(MOTIONS.iter().map(|&(name, _, _)| name)),
            Self::Select => enum_schema(MODES.iter().map(|&(name, _)| name)),
            Self::Search | Self::Find => enum_schema(DIRECTIONS.iter().map(|&(name, _)| name)),
            Self::SearchAgain | Self::FindAgain => enum_schema(REPEATS.iter().map(|&(name, _)| name)),
            Self::Count => json!({
                "type": "integer", "minimum": 0, "maximum": 9,
                "description": "The digit to add to the count, from 0 through 9.",
            }),
        };
        let mut schema = object_schema(self.argument(), property);
        match self {
            Self::Move => {
                schema["properties"]["count"] = json!({
                    "type": "integer", "minimum": 1,
                    "description": "How many times to repeat the motion. The default is the count typed before it, or 1.",
                })
            }
            Self::Find => {
                schema["properties"]["till"] = json!({
                    "type": "boolean",
                    "description": "Whether to stop one character short of the match. The default is false.",
                })
            }
            _ => {}
        }
        schema
    }

    // The server may still send old Linux bindings. Remote requests are
    // checked against the canonical schema before reaching this decoder.
    pub(super) fn command(self, args: &Value) -> Option<Command> {
        let value = args.get(self.argument());
        let act = match self {
            Self::Move => {
                let (name, legacy) = match value {
                    Some(to) => (to.as_str()?, false),
                    None => (args.get("motion")?.as_str()?, true),
                };
                let motion = MOTIONS.iter().find(|&&(to, old, _)| name == if legacy { old } else { to })?.2;
                let count = match args.get("count") {
                    Some(count) => Some(count.as_u64().filter(|&n| n > 0)?),
                    None => None,
                };
                return Some(Command::InCopyMode(Act::Move(motion), count));
            }
            Self::Select => {
                let mode = match value {
                    Some(mode) => mode.as_str()?,
                    None => match args.get("shape")?.as_str()? {
                        "character" => "char",
                        shape @ ("line" | "block") => shape,
                        _ => return None,
                    },
                };
                Act::Select(choice(MODES, mode)?)
            }
            Self::Search => Act::Search { back: choice(DIRECTIONS, value?.as_str()?)? },
            Self::SearchAgain | Self::FindAgain => {
                let direction = match value?.as_str()? {
                    "reverse" => "opposite",
                    direction => direction,
                };
                let reverse = choice(REPEATS, direction)?;
                if matches!(self, Self::SearchAgain) {
                    Act::SearchAgain { reverse }
                } else {
                    Act::FindAgain { reverse }
                }
            }
            Self::Find => {
                let (back, default_till) = match value?.as_str()? {
                    "till_forward" => (false, true),
                    "till_backward" => (true, true),
                    direction => (choice(DIRECTIONS, direction)?, false),
                };
                let till = match args.get("till") {
                    Some(till) => till.as_bool()?,
                    None => default_till,
                };
                Act::Find(FindChar { back, till })
            }
            Self::Count => {
                let digit = match value? {
                    Value::String(s) if let [d @ b'0'..=b'9'] = s.as_bytes() => d - b'0',
                    n => n.as_u64().filter(|&n| n <= 9)? as u8,
                };
                Act::Count(digit)
            }
        };
        Some(Command::InCopyMode(act, None))
    }

    pub fn default_choices(self) -> Vec<(String, Act)> {
        let row = |value, act| (format!("{}: {value}", self.argument()), act);
        match self {
            Self::Move => MOTIONS.iter().map(|&(name, _, motion)| row(name, Act::Move(motion))).collect(),
            Self::Select => MODES.iter().map(|&(name, shape)| row(name, Act::Select(shape))).collect(),
            Self::Search => DIRECTIONS.iter().map(|&(name, back)| row(name, Act::Search { back })).collect(),
            Self::SearchAgain => {
                REPEATS.iter().map(|&(name, reverse)| row(name, Act::SearchAgain { reverse })).collect()
            }
            Self::FindAgain => REPEATS.iter().map(|&(name, reverse)| row(name, Act::FindAgain { reverse })).collect(),
            Self::Find => [false, true]
                .into_iter()
                .flat_map(|till| {
                    DIRECTIONS.iter().map(move |&(name, back)| {
                        let (mut label, act) = row(name, Act::Find(FindChar { back, till }));
                        if till {
                            label.push_str(", till: true");
                        }
                        (label, act)
                    })
                })
                .collect(),
            Self::Count => (0..=9).map(|digit| (format!("digit: {digit}"), Act::Count(digit))).collect(),
        }
    }
}

fn enum_schema(names: impl Iterator<Item = &'static str>) -> Value {
    json!({"type": "string", "enum": names.collect::<Vec<_>>()})
}
