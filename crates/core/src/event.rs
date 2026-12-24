//! The names of the control events the clients act on.
//!
//! `DroppedState::from_event` lists every variant without a wildcard, so a
//! name added here does not compile until its repair is decided.

use serde_json::Value;

macro_rules! event_names {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $wire:literal,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum $name {
            $($variant,)*
        }

        impl $name {
            pub(crate) fn named(name: &str) -> Option<Self> {
                match name {
                    $($wire => Some(Self::$variant),)*
                    _ => None,
                }
            }

            #[cfg(test)]
            pub(crate) const ALL: &[(&str, Self)] = &[$(($wire, Self::$variant),)*];
        }
    };
}

event_names! {
    /// A control event's outer `type`.
    ServerEvent {
        SessionCreated = "session_created",
        SessionDestroyed = "session_destroyed",
        SessionMoved = "session_moved",
        Session = "session_event",
        HostsChanged = "hosts_changed",
        KeymapChanged = "keymap_changed",
        BlockCreatorsChanged = "block_creators_changed",
        TailscaleStatusChanged = "tailscale_status_changed",
        PromptRequested = "client_prompt_requested",
        PromptEnded = "client_prompt_ended",
        PerformRequested = "client_perform_requested",
        CallRequested = "client_call_requested",
        Dropped = "event_dropped",
    }
}

event_names! {
    /// The `type` inside a `session_event`.
    SessionEvent {
        ViewChanged = "session_view_changed",
        LabelChanged = "session_label_changed",
        WindowCreated = "window_created",
        WindowClosed = "window_closed",
        WindowLabelChanged = "window_label_changed",
        ActiveWindowChanged = "active_window_changed",
        BlockClosed = "block_closed",
        AvailabilityChanged = "block_availability_changed",
        ClientConnected = "client_connected",
        CreatorChanged = "creator_changed",
        Block = "block_event",
    }
}

event_names! {
    /// The `name` inside a `block_event`.
    BlockEvent {
        ProgramStatusChanged = "program_status_changed",
        ProgramStatusRemoved = "program_status_removed",
        ProcessChanged = "process_changed",
        TitleChanged = "title_changed",
        PortsChanged = "ports_changed",
        ClipboardWritten = "clipboard_written",
        DesktopNotification = "desktop_notification",
        ChildExited = "child_exited",
        Bell = "bell",
        StepChanged = "step_changed",
    }
}

impl ServerEvent {
    pub(crate) fn of(event: &Value) -> Option<Self> {
        Self::named(event["type"].as_str()?)
    }
}

impl SessionEvent {
    pub(crate) fn of(event: &Value) -> Option<Self> {
        Self::named(event["type"].as_str()?)
    }
}

/// Names the server's event reference lists and no client handles.
#[cfg(test)]
pub(crate) const UNHANDLED: &[&str] = &[
    "client_changed",
    "client_joined",
    "client_left",
    "client_performed",
    "client_script_events_dropped",
    "client_connection_changed",
    "client_disconnected",
    "plugins_changed",
    "network_plugins_changed",
    "block_created",
    "block_owner_changed",
    "program_resume_changed",
    "pwd_changed",
];

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn each_name_belongs_to_one_level_and_reads_back() {
        let mut seen = std::collections::HashSet::new();
        for &(name, event) in ServerEvent::ALL {
            assert!(seen.insert(name), "{name}");
            assert_eq!(ServerEvent::of(&json!({"type": name, "payload": 7})), Some(event), "{name}");
            assert_eq!(SessionEvent::named(name), None, "{name}");
        }
        for &(name, event) in SessionEvent::ALL {
            assert!(seen.insert(name), "{name}");
            assert_eq!(SessionEvent::of(&json!({"type": name})), Some(event), "{name}");
            assert_eq!(ServerEvent::named(name), None, "{name}");
        }
        for &(name, event) in BlockEvent::ALL {
            assert!(seen.insert(name), "{name}");
            assert_eq!(BlockEvent::named(name), Some(event), "{name}");
        }
        for name in UNHANDLED {
            assert!(seen.insert(name), "{name}");
        }
    }

    #[test]
    fn a_missing_or_malformed_type_is_no_event() {
        for event in
            [json!(null), json!([]), json!("session_event"), json!({}), json!({"type": null}), json!({"type": 4})]
        {
            assert_eq!(ServerEvent::of(&event), None, "{event}");
            assert_eq!(SessionEvent::of(&event), None, "{event}");
        }
    }
}
