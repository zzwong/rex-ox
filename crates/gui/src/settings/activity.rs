//! Which statuses can notify, through which channels, and with which sound.

use serde_json::Value;

use super::{EnumSetting, Settings};

// The sound a status plays. The Mac's names come first, and each maps onto a
// freedesktop sound-theme event `canberra-gtk-play` plays (see
// `notify::sound_spec`). Default, Subtle, Chime and Glass are names earlier
// versions offered: a saved one still plays, and the popup leaves them out.
str_enum! {
    pub enum SoundChoice {
        #[default]
        Attention => ("attention", "Attention"),
        Warning => ("warning", "Warning"),
        Error => ("error", "Error"),
        Success => ("success", "Success"),
        Ready => ("ready", "Ready"),
        Tap => ("tap", "Tap"),
        Default => ("default", "Default"),
        Subtle => ("subtle", "Subtle"),
        Chime => ("chime", "Chime"),
        Glass => ("glass", "Glass"),
    }
}

impl SoundChoice {
    /// What the Sound popup offers: the Mac's names that a sound theme has an
    /// event for. Loading has no event for progress, so it stays out.
    pub const OFFERED: &'static [Self] =
        &[Self::Attention, Self::Warning, Self::Error, Self::Success, Self::Ready, Self::Tap];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Working,
    Blocked,
    Error,
    Done,
}

impl ActivityKind {
    pub const ALL: [Self; 4] = [Self::Working, Self::Blocked, Self::Error, Self::Done];

    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Done => "done",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Blocked => "Blocked",
            Self::Error => "Error",
            Self::Done => "Done",
        }
    }

    pub const fn accent_color(self) -> u32 {
        match self {
            Self::Working => 0x1d7dfa,
            Self::Blocked => 0xf59e0b,
            Self::Error => 0xe8483c,
            Self::Done => 0x34c759,
        }
    }

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Working => "•••",
            Self::Blocked => "!",
            Self::Error => "▲",
            Self::Done => "✓",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityRule {
    /// Masks this status without changing its saved channel choices.
    pub enabled: bool,
    pub tabs: bool,
    pub notifications: bool,
    pub dock_badge: bool,
    pub play_sound: bool,
    pub sound: SoundChoice,
}

impl ActivityRule {
    pub fn default_for(kind: ActivityKind) -> Self {
        match kind {
            // The Mac's Working page starts with no sound, so its Sound row is hidden.
            ActivityKind::Working => Self {
                enabled: true,
                tabs: true,
                notifications: false,
                dock_badge: false,
                play_sound: false,
                sound: SoundChoice::Attention,
            },
            ActivityKind::Blocked => Self {
                enabled: true,
                tabs: true,
                notifications: true,
                dock_badge: true,
                play_sound: true,
                sound: SoundChoice::Attention,
            },
            ActivityKind::Error => Self {
                enabled: true,
                tabs: true,
                notifications: true,
                dock_badge: true,
                play_sound: true,
                sound: SoundChoice::Error,
            },
            ActivityKind::Done => Self {
                enabled: true,
                tabs: true,
                notifications: true,
                dock_badge: true,
                play_sound: true,
                sound: SoundChoice::Success,
            },
        }
    }

    /// What the status row lists as on, independent of global channel settings.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.enabled && self.tabs {
            parts.push("Tabs");
        }
        if self.enabled && self.notifications {
            parts.push("Notifications");
        }
        if self.enabled && self.dock_badge {
            parts.push("Dock Badge");
        }
        if self.enabled && self.play_sound {
            parts.push("Sound");
        }
        if parts.is_empty() { "Off".to_owned() } else { parts.join(", ") }
    }

    pub(super) fn parse(v: &Value, kind: ActivityKind) -> Self {
        let def = Self::default_for(kind);
        let saved_sound = v["sound"].as_str();
        Self {
            enabled: v["enabled"].as_bool().unwrap_or(def.enabled),
            tabs: v["tabs"].as_bool().unwrap_or(def.tabs),
            notifications: v["notifications"].as_bool().unwrap_or(def.notifications),
            dock_badge: v["dock_badge"].as_bool().unwrap_or(def.dock_badge),
            // A file from before the Play sound switch silenced a status by
            // choosing the None sound, which is no longer a choice.
            play_sound: v["play_sound"].as_bool().unwrap_or(match saved_sound {
                Some("none") => false,
                Some(_) => true,
                None => def.play_sound,
            }),
            sound: saved_sound.and_then(SoundChoice::parse).unwrap_or(def.sound),
        }
    }
}

impl Settings {
    pub fn activity_rule(&self, kind: ActivityKind) -> &ActivityRule {
        match kind {
            ActivityKind::Working => &self.working_rule,
            ActivityKind::Blocked => &self.blocked_rule,
            ActivityKind::Error => &self.error_rule,
            ActivityKind::Done => &self.done_rule,
        }
    }
}
