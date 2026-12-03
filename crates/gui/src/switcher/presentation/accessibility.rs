use gpui_kit::{prelude::*, *};

use crate::a11y::Control;

use super::Entry;

fn option_name(entry: &Entry) -> Option<String> {
    Some(match entry {
        Entry::Session { label, host_name, current, offline, .. } => {
            let current = if *current { ", current session" } else { "" };
            let offline = if *offline { ", offline" } else { "" };
            format!("Session: {label} on {host_name}{current}{offline}")
        }
        Entry::HostHeader { host_name, reconnect: true, .. } => format!("Reconnect to {host_name}"),
        Entry::RetryHost { host_name, .. } => format!("Retry {host_name}"),
        Entry::ResumeHost { host_name, .. } => format!("Resume {host_name}"),
        Entry::Create { query, host_name, .. } => format!("Create “{query}” on {host_name}"),
        Entry::NewSession { query: Some(query), host_name, .. } => format!("New Session “{query}” on {host_name}"),
        Entry::NewSession { host_name, .. } | Entry::HostHeader { host_name, online: true, .. } => {
            format!("New Session on {host_name}")
        }
        Entry::AddRemoteHost => "Add Remote Host…".into(),
        Entry::HostHeader { .. } | Entry::Notice { .. } | Entry::Separator => return None,
    })
}

pub(super) fn picker_option(row: Stateful<Div>, entry: &Entry, selected: bool) -> Control {
    let row = row
        .role(Role::ListItem)
        .aria_label(option_name(entry).expect("picker option"))
        .aria_selected(selected)
        .when_some(if let Entry::RetryHost { reason, .. } = entry { Some(*reason) } else { None }, |row, reason| {
            row.aria_description(reason)
        });
    Control::new(row, !matches!(entry, Entry::Session { offline: true, .. }))
}

pub(crate) fn picker_status(entries: &[Entry], selected: Option<usize>) -> impl IntoElement {
    let entry = selected.and_then(|i| entries.get(i));
    let name = match entry {
        Some(Entry::NewSession { query: Some(_), host_name, .. }) => {
            // Keep this message stable while the user edits an unmatched query.
            format!("No matching live sessions. Press Enter to create a session on {host_name}.")
        }
        _ => entry
            .and_then(option_name)
            .or_else(|| {
                entries.iter().find_map(|entry| match entry {
                    Entry::Notice { text } => Some(text.clone()),
                    _ => None,
                })
            })
            .unwrap_or_else(|| "No result highlighted".into()),
    };
    PickerStatus(name)
}

// The list exposes the highlight on its items, but the input owns focus.
// Announce the highlight directly instead of relying on listbox focus events.
struct PickerStatus(String);

impl Element for PickerStatus {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("session-picker-status".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<Role> {
        Some(Role::Status)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_label(self.0.as_str());
        node.set_live(accesskit::Live::Polite);
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style =
            Style { position: Position::Absolute, size: size(px(0.).into(), px(0.).into()), ..Default::default() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::switcher::{
        HostState, build_entries,
        tests::{entry, host},
    };
    use rex_core::control::ProbeError;

    #[::core::prelude::v1::test]
    fn scoped_options_distinguish_duplicate_sessions_and_keep_offline_selection_disabled() {
        let here = [entry("a", "Quartz")];
        let there = [entry("b", "Quartz")];
        let mut local = host("local", "This Computer", true, HostState::Loaded { sessions: &here, refreshing: false });
        local.current_session = Some("a");
        let remote = host(
            "remote",
            "Studio Host",
            false,
            HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &there },
        );
        let entries = build_entries(&[local, remote], "Quartz");
        let mut sessions = entries.iter().filter(|entry| matches!(entry, Entry::Session { .. }));
        for (entry, name, selected, enabled) in [
            (sessions.next().unwrap(), "Session: Quartz on This Computer, current session", false, true),
            (sessions.next().unwrap(), "Session: Quartz on Studio Host, offline", true, false),
        ] {
            let row = picker_option(div().id("session-option").on_click(|_, _, _| {}), entry, selected);
            let mut node = accesskit::Node::new(row.a11y_role().unwrap());
            row.write_a11y_info(&mut node);
            assert_eq!(node.role(), Role::ListItem);
            assert_eq!(node.label(), Some(name));
            assert_eq!(node.is_selected(), Some(selected));
            assert_eq!(node.is_disabled(), !enabled);
            assert_eq!(node.supports_action(accesskit::Action::Click), enabled);
        }
        assert!(sessions.next().is_none());
    }

    fn status_node(entries: &[Entry], selected: Option<usize>) -> accesskit::Node {
        let status = picker_status(entries, selected).into_element();
        let mut node = accesskit::Node::new(status.a11y_role().unwrap());
        status.write_a11y_info(&mut node);
        assert_eq!(node.role(), Role::Status);
        assert_eq!(node.live(), Some(accesskit::Live::Polite));
        node
    }

    #[::core::prelude::v1::test]
    fn moving_from_host_action_to_session_named_new_session_changes_spoken_status() {
        let sessions = [entry("remote-existing", "New Session")];
        let hosts = [
            host("local", "This Computer", true, HostState::Loaded { sessions: &[], refreshing: false }),
            host("remote", "Studio Host", false, HostState::Loaded { sessions: &sessions, refreshing: false }),
        ];
        let entries = build_entries(&hosts, "New Session");
        assert!(matches!(&entries[..2], [Entry::HostHeader { online: true, .. }, Entry::Session { .. }]));
        for (selected, name) in [(0, "New Session on Studio Host"), (1, "Session: New Session on Studio Host")] {
            assert_eq!(option_name(&entries[selected]).as_deref(), Some(name));
            assert_eq!(status_node(&entries, Some(selected)).label(), Some(name));
        }
    }

    #[::core::prelude::v1::test]
    fn create_status_does_not_deny_cached_matches() {
        let sessions = [entry("remote-cached", "Build")];
        let hosts = [
            host("local", "This Computer", true, HostState::Loaded { sessions: &[], refreshing: false }),
            host(
                "remote",
                "Studio Host",
                false,
                HostState::OfflineWithSessions { error: ProbeError::TimedOut, sessions: &sessions },
            ),
        ];
        let entries = build_entries(&hosts, "Build");
        let cached = entries.iter().position(|entry| matches!(entry, Entry::Session { offline: true, .. })).unwrap();
        let create =
            entries.iter().position(|entry| matches!(entry, Entry::NewSession { query: Some(_), .. })).unwrap();
        assert_eq!(status_node(&entries, Some(cached)).label(), Some("Session: Build on Studio Host, offline"));
        assert_eq!(
            status_node(&entries, Some(create)).label(),
            Some("No matching live sessions. Press Enter to create a session on This Computer.")
        );
        let no_results = Entry::Notice { text: "No matching sessions".into() };
        assert_eq!(status_node(&[no_results], None).label(), Some("No matching sessions"));
    }
}
