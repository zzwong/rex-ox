use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use crate::{a11y::Control, workspace::Workspace};

use crate::switcher::{PickerSurface, SelectionKey};

use super::Entry;

const PICKER_SPEECH_PAUSE: Duration = Duration::from_millis(200);

/// Number duplicates by ID so sidebar reordering doesn't change what a choice is called.
pub(crate) fn duplicate_session_suffixes<'a>(
    sessions: impl Iterator<Item = (usize, &'a str, &'a str, &'a str)>,
) -> impl Iterator<Item = (usize, String)> {
    let mut by_name: HashMap<(&str, &str), Vec<(&str, usize)>> = HashMap::new();
    for (index, host, label, id) in sessions {
        by_name.entry((host, label)).or_default().push((id, index));
    }
    by_name.into_values().filter(|group| group.len() > 1).flat_map(|mut group| {
        group.sort_unstable();
        let count = group.len();
        group.into_iter().enumerate().map(move |(i, (_, index))| (index, format!(", session {} of {count}", i + 1)))
    })
}

/// Resolve names once from the current list, before clipping or reordering visible rows.
pub(crate) struct PickerLabels(Vec<Option<String>>);

impl PickerLabels {
    pub(crate) fn new(entries: &[Entry]) -> Self {
        let mut names: Vec<_> = entries.iter().map(option_name).collect();
        let sessions = entries.iter().enumerate().filter_map(|(index, entry)| match entry {
            Entry::Session { host_canonical, id, label, offline: false, .. } => {
                Some((index, host_canonical.as_str(), label.as_str(), id.as_str()))
            }
            _ => None,
        });
        for (index, suffix) in duplicate_session_suffixes(sessions) {
            if let Some(name) = &mut names[index] {
                name.push_str(&suffix);
            }
        }
        Self(names)
    }

    pub(crate) fn get(&self, index: usize) -> Option<&str> {
        self.0.get(index)?.as_deref()
    }

    pub(crate) fn selected(&self, entries: &[Entry], selected: Option<usize>) -> SpeechTarget {
        let entry = selected.and_then(|i| entries.get(i));
        let name = match entry {
            Some(Entry::NewSession { query: Some(_), host_name, .. }) => {
                // Keep this message stable while the user edits an unmatched query.
                format!("No matching live sessions. Press Enter to create a session on {host_name}.")
            }
            _ => selected
                .and_then(|i| self.get(i))
                .map(str::to_owned)
                .or_else(|| {
                    entries.iter().find_map(|entry| match entry {
                        Entry::Notice { text } => Some(text.clone()),
                        _ => None,
                    })
                })
                .unwrap_or_else(|| "No result highlighted".into()),
        };
        SpeechTarget { key: entry.and_then(Entry::selection_key), name }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SpeechTarget {
    key: Option<SelectionKey>,
    name: String,
}

#[derive(Default)]
struct SpeechState {
    observed: Option<SpeechTarget>,
    pending: Option<(u64, Instant)>,
    generation: u64,
    live: String,
}

impl SpeechState {
    fn observe(&mut self, target: SpeechTarget, now: Instant) -> Option<(u64, Instant)> {
        if self.observed.as_ref() == Some(&target) {
            return None;
        }
        self.observed = Some(target);
        self.generation = self.generation.wrapping_add(1);
        let pending = (self.generation, now + PICKER_SPEECH_PAUSE);
        self.pending = Some(pending);
        Some(pending)
    }

    fn settle(&mut self, generation: u64, now: Instant, current: &SpeechTarget) -> bool {
        if self.observed.as_ref() != Some(current)
            || !self.pending.is_some_and(|(latest, after)| latest == generation && now >= after)
        {
            return false;
        }
        self.pending = None;
        let name = &current.name;
        if self.live.as_str() == name.as_str() {
            return false;
        }
        self.live.clone_from(name);
        true
    }

    fn cancel(&mut self, selected: Option<SpeechTarget>) {
        self.pending = None;
        self.observed = selected;
        self.live.clear();
    }
}

#[derive(Default)]
pub(crate) struct PickerSpeech {
    state: SpeechState,
    task: Option<Task<()>>,
}

impl PickerSpeech {
    pub(crate) fn observe(
        &mut self,
        target: SpeechTarget,
        surface: PickerSurface,
        input: EntityId,
        cx: &mut Context<Workspace>,
    ) {
        if let Some((generation, after)) = self.state.observe(target, Instant::now()) {
            self.task = Some(cx.spawn(async move |workspace, cx| {
                cx.background_executor().timer(after.saturating_duration_since(Instant::now())).await;
                let _ = workspace.update(cx, |ws, cx| {
                    let changed = match surface {
                        PickerSurface::Popover => ws.settle_switcher_picker_speech(input, generation, cx),
                        PickerSurface::Palette => ws.settle_palette_picker_speech(input, generation, cx),
                    };
                    if changed {
                        cx.notify();
                    }
                });
            }));
        }
    }

    pub(crate) fn settle(&mut self, generation: u64, current: &SpeechTarget) -> bool {
        self.state.settle(generation, Instant::now(), current)
    }

    pub(crate) fn cancel(&mut self, selected: Option<SpeechTarget>) {
        self.task = None;
        self.state.cancel(selected);
    }

    pub(crate) fn status(&self) -> impl IntoElement + use<> {
        PickerStatus(self.state.live.clone())
    }
}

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

pub(super) fn picker_option(row: Stateful<Div>, entry: &Entry, selected: bool, label: Option<&str>) -> Control {
    let row = row
        .role(Role::ListItem)
        .aria_label(label.map(str::to_owned).or_else(|| option_name(entry)).expect("picker option"))
        .aria_selected(selected)
        .when_some(if let Entry::RetryHost { reason, .. } = entry { Some(*reason) } else { None }, |row, reason| {
            row.aria_description(reason)
        });
    Control::new(row, !matches!(entry, Entry::Session { offline: true, .. }))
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
            let row = picker_option(div().id("session-option").on_click(|_, _, _| {}), entry, selected, None);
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
        let status = PickerStatus(PickerLabels::new(entries).selected(entries, selected).name);
        let mut node = accesskit::Node::new(status.a11y_role().unwrap());
        status.write_a11y_info(&mut node);
        assert_eq!(node.role(), Role::Status);
        assert_eq!(node.live(), Some(accesskit::Live::Polite));
        node
    }

    #[::core::prelude::v1::test]
    fn qualified_create_announces_the_unavailable_host_status() {
        let mut hosts = [
            host("local", "This Computer", true, HostState::Loaded { sessions: &[], refreshing: false }),
            host("build", "Build", false, HostState::Disconnected("Not connected")),
        ];
        hosts[1].disconnected = true;
        let query = "Build: deploy";
        let entries = build_entries(&hosts, query);
        let selected = crate::switcher::first_selection(&entries, query);
        assert_eq!(status_node(&entries, selected).label(), Some("Build: Not connected"));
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
    fn rapid_highlights_only_publish_the_latest_destination() {
        let now = Instant::now();
        let later = now + Duration::from_millis(55);
        let mut speech = SpeechState::default();
        let target = |id: &str| SpeechTarget {
            key: Some(SelectionKey::Session { host_canonical: "local".into(), id: id.into() }),
            name: format!("Session {id}"),
        };
        let (first, first_deadline) = speech.observe(target("first"), now).unwrap();
        let (second, second_deadline) = speech.observe(target("second"), later).unwrap();
        assert_eq!(second_deadline, later + PICKER_SPEECH_PAUSE);
        assert!(!speech.settle(first, first_deadline, &target("second")));
        assert!(!speech.settle(second, first_deadline, &target("second")));
        assert!(speech.live.is_empty());
        assert_eq!(speech.observed.as_ref(), Some(&target("second")));
        assert!(!speech.settle(second, second_deadline, &target("not yet rendered")));
        assert!(speech.settle(second, second_deadline, &target("second")));
        assert_eq!(speech.live, "Session second");
        assert!(!speech.settle(second, second_deadline, &target("second")));

        let (cancelled, deadline) = speech.observe(target("first"), second_deadline).unwrap();
        speech.cancel(Some(target("first")));
        assert!(!speech.settle(cancelled, deadline, &target("first")));
        assert!(speech.observe(target("first"), deadline).is_none());
        assert!(speech.live.is_empty());

        let (closed, deadline) = speech.observe(target("second"), deadline).unwrap();
        speech.cancel(None);
        let (reopened, reopened_deadline) = speech.observe(target("second"), deadline).unwrap();
        assert!(!speech.settle(closed, reopened_deadline, &target("second")));
        assert!(speech.settle(reopened, reopened_deadline, &target("second")));
        assert_eq!(speech.live, "Session second");
    }

    #[::core::prelude::v1::test]
    fn same_host_duplicate_rows_and_status_share_stable_distinct_names() {
        let local = [entry("b", "Quartz"), entry("a", "Quartz")];
        let remote = [entry("c", "Quartz")];
        let hosts = [
            host("local", "This Computer", true, HostState::Loaded { sessions: &local, refreshing: false }),
            host("remote", "Studio Host", false, HostState::Loaded { sessions: &remote, refreshing: false }),
        ];
        let mut entries = build_entries(&hosts, "Quartz");
        for _ in 0..2 {
            let labels = PickerLabels::new(&entries);
            for (id, expected) in [
                ("a", "Session: Quartz on This Computer, session 1 of 2"),
                ("b", "Session: Quartz on This Computer, session 2 of 2"),
                ("c", "Session: Quartz on Studio Host"),
            ] {
                let index = entries
                    .iter()
                    .position(|entry| matches!(entry, Entry::Session { id: key, .. } if key == id))
                    .unwrap();
                let row = picker_option(div().id("session-option"), &entries[index], true, labels.get(index));
                let mut node = accesskit::Node::new(row.a11y_role().unwrap());
                row.write_a11y_info(&mut node);
                assert_eq!(node.label(), Some(expected));
                assert_eq!(labels.selected(&entries, Some(index)).name, expected);
            }
            entries.reverse();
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
