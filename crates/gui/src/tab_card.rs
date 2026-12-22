//! The pane lines of a tab's hover card follow its icon order. They use the
//! foreground process and working directory the window already knows.

use gpui_kit::SharedString;
use gpui_kit::{prelude::*, *};
use rex_core::{block_view::View, hosts::pane::ANOTHER_HOST, session, view};

use crate::{
    activity::{Activity, Record, TabMark, Terminal},
    block_view::{Presentation, interface_presentation},
    dirs,
    icons::IconName,
    sidebar::{CachedTab, SessionTabsState},
    theme::Theme,
    toolbar::IconFocus,
    tooltip,
    workspace::Workspace,
};

/// A tab as its row or chip names it, and where the card reads its panes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tab {
    pub title: SharedString,
    pub source: Source,
}

/// Where a tab's card can find its panes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Source {
    /// A tab of the session the window shows.
    Live { window: SharedString },
    /// A tab of another session on this host, as the sidebar cached it.
    Session { session: SharedString, window: SharedString },
    /// A tab on another host: only what that host's snapshot holds.
    Host { host: SharedString, session: SharedString, window: SharedString },
}

impl Source {
    fn cached<'a>(&self, ws: &'a Workspace) -> Option<(&'a CachedTab, &'a Activity)> {
        match self {
            Self::Live { .. } => None,
            Self::Session { session, window } => {
                let SessionTabsState::Loaded { tabs, .. } = ws.sidebar_state.tabs_of(session)? else { return None };
                Some((tabs.iter().find(|t| t.id == window.as_ref())?, &ws.activity))
            }
            Self::Host { host, session, window } => ws.observed_tab(host, session, window),
        }
    }
}

pub(crate) struct Pane<'a> {
    pub terminal: Option<&'a Terminal>,
    pub title: String,
    pub host: Option<&'a str>,
    pub focus: IconFocus,
    /// False for a stale focused pane, which the pane card lists ahead of the tab's panes.
    pub in_tab: bool,
    view: View,
    mark: Option<TabMark>,
}

impl Pane<'_> {
    fn text(&self) -> (String, Option<String>) {
        let name = match self.mark {
            Some(TabMark::Icon(IconName::Folder)) => Some("File Browser".to_owned()),
            _ => (self.view != View::Terminal).then(|| self.title.clone()),
        };
        pane_text(self.terminal, name)
    }

    pub(crate) fn line(&self, ws: &Workspace, theme: &Theme) -> tooltip::Line {
        let (text, dir) = self.text();
        tooltip::Line {
            icon: ws.tab_card_icon(self.mark.as_ref(), self.focus, theme),
            text: text.into(),
            host: self.host.map(Into::into),
            detail: dir.map(Into::into),
            progress: None,
            soft: false,
        }
    }
}

/// An Activity row as its card names it: the tab's name, the program's
/// record, and the block to read the process and directory from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ActivityRow {
    pub title: SharedString,
    pub block: SharedString,
    pub record: Record,
}

/// A line of an Activity row's card, in the order the Rex app lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RowLine {
    Process { text: String, progress: Option<u8> },
    Message(String),
    Directory(String),
}

/// The process, then the message, then the directory a row's card shows.
/// The percentage is the record's own: a card is about the program that
/// reported it, not about the rest of its tab.
pub(crate) fn activity_lines(terminal: Option<&Terminal>, record: &Record) -> Vec<RowLine> {
    let (process, dir) = pane_text(terminal, None);
    let mut lines = vec![RowLine::Process { text: process, progress: record.progress }];
    if let Some(msg) = record.msg.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        lines.push(RowLine::Message(msg.to_owned()));
    }
    lines.extend(dir.map(RowLine::Directory));
    lines
}

/// The panes a tab lists, focused first and then in the tab's own order, as
/// the icons it shows are ordered.
pub(crate) fn pane_order<'a>(focused: Option<&'a str>, blocks: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut order: Vec<&'a str> = focused.into_iter().collect();
    order.extend(blocks.into_iter().filter(|block| Some(*block) != focused));
    order
}

/// What one pane's line says: the program in front of its shell, or the name
/// of whatever else the pane shows, and the shell's directory written the
/// user's way. A pane nothing is known about reads as a terminal.
pub(crate) fn pane_text(terminal: Option<&Terminal>, pane_name: Option<String>) -> (String, Option<String>) {
    let Some(t) = terminal else {
        return (pane_name.unwrap_or_else(|| "Terminal".to_owned()), None);
    };
    let running = t.front.first().map(crate::activity::process_name);
    let text = running.or(pane_name).unwrap_or_else(|| "Terminal".to_owned());
    let dir = t.cwd.as_deref().map(|cwd| dirs::abbreviate(cwd, t.home.as_deref().unwrap_or_default()));
    (text, dir)
}

impl Workspace {
    /// The lines of an Activity row's card: the process with its progress,
    /// the message and the directory, sharing the tab card's look.
    pub(crate) fn activity_card_lines(&self, row: &ActivityRow, theme: &Theme) -> Vec<tooltip::Line> {
        let block = row.block.as_ref();
        let terminal = self.activity.terminals.get(block);
        let focus = terminal.map_or_else(IconFocus::default, |t| self.activity_card_focus(&t.session, block));
        activity_lines(terminal, &row.record)
            .into_iter()
            .map(|line| match line {
                RowLine::Process { text, progress } => tooltip::Line {
                    icon: self.tab_card_icon(self.activity.tab_mark(block).as_ref(), focus, theme),
                    text: text.into(),
                    host: None,
                    detail: None,
                    progress,
                    soft: false,
                },
                RowLine::Message(text) | RowLine::Directory(text) => tooltip::Line {
                    icon: div().into_any_element(),
                    text: text.into(),
                    host: None,
                    detail: None,
                    progress: None,
                    soft: true,
                },
            })
            .collect()
    }

    fn activity_card_focus(&self, session: &str, block: &str) -> IconFocus {
        if session == self.shown_id() {
            return self.snapshot().windows().find(|tab| tab.blocks().any(|b| b.id() == Some(block))).map_or_else(
                IconFocus::default,
                |tab| IconFocus {
                    tab_active: tab.id().is_some_and(|id| self.stage_tab().and_then(|shown| shown.id()) == Some(id)),
                    pane_focused: tab.focused_block_id() == Some(block),
                },
            );
        }
        let pane_focused = match self.sidebar_state.tabs_of(session) {
            Some(SessionTabsState::Loaded { tabs, .. }) => tabs
                .iter()
                .any(|tab| tab.focused_block_id.as_deref() == Some(block) && tab.blocks.iter().any(|b| b == block)),
            _ => false,
        };
        IconFocus { tab_active: false, pane_focused }
    }

    pub(crate) fn toolbar_tab_lines(&self, window: &str, theme: &Theme) -> Vec<tooltip::Line> {
        self.live_tab_panes(window).iter().map(|pane| pane.line(self, theme)).collect()
    }

    /// A tab may belong to the live view or to a different session or host.
    pub(crate) fn tab_panes(&self, source: &Source) -> Vec<Pane<'_>> {
        if let Source::Live { window } = source {
            return self.live_tab_panes(window);
        }
        let Some((tab, activity)) = source.cached(self) else { return Vec::new() };
        let focused = tab.focused_block_id.as_deref();
        let ids: Vec<&str> = tab.blocks.iter().map(String::as_str).collect();
        let live_focus = focused.filter(|id| ids.contains(id));
        let can_resolve =
            matches!(source, Source::Session { session, .. } if self.sidebar_state.has_fresh_host_rows(session));
        pane_order(focused, ids.iter().copied())
            .into_iter()
            .map(|block| {
                let p = interface_presentation(&tab.interface(block), tab.labels.get(block).map(String::as_str));
                let terminal = activity.terminals.get(block);
                let mark =
                    crate::toolbar::tab_mark_for_presentation(&p, terminal.and_then(|_| activity.tab_mark(block)));
                let view = p.view;
                let mut title = p.title;
                if view == View::Terminal {
                    title = tab.terminal_name(block, activity, self.settings.prefer_generated).unwrap_or(title);
                }
                Pane {
                    mark,
                    title,
                    host: tab
                        .host_ids
                        .get(block)
                        .map(|id| if can_resolve { self.resolved_pane_host(id) } else { ANOTHER_HOST }),
                    view,
                    terminal,
                    focus: IconFocus { tab_active: false, pane_focused: Some(block) == live_focus },
                    in_tab: ids.contains(&block),
                }
            })
            .collect()
    }

    fn live_tab_panes(&self, window: &str) -> Vec<Pane<'_>> {
        let Some(w) = session::windows(self.snapshot().raw()).find(|w| w["window_id"].as_str() == Some(window)) else {
            return Vec::new();
        };
        let tab = view::Window::of(w);
        let focused = w["focused_block_id"].as_str();
        let tab_active = self.stage_tab().and_then(|tab| tab.id()) == Some(window);
        let blocks: Vec<&str> = session::window_blocks(w).filter_map(|b| b["block_id"].as_str()).collect();
        let live_focus = focused.filter(|id| !id.is_empty() && blocks.contains(id));
        pane_order(focused, blocks.iter().copied())
            .into_iter()
            .map(|block| {
                let Presentation { view, title, .. } = self.block_presentation(block);
                Pane {
                    mark: self.pane_tab_mark(block),
                    title,
                    host: tab.block(block).and_then(|row| row.host()).map(|id| self.resolved_pane_host(id)),
                    view,
                    terminal: self.activity.terminals.get(block),
                    focus: IconFocus { tab_active, pane_focused: Some(block) == live_focus },
                    in_tab: blocks.contains(&block),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use rex_core::block_view::View;

    use super::{Pane, RowLine, activity_lines, pane_order, pane_text};
    use crate::{
        activity::{Activity, TabMark},
        icons::IconName,
        toolbar::IconFocus,
    };

    fn activity(process: serde_json::Value) -> Activity {
        let mut activity = Activity::default();
        activity.load_front("s", "b", &process, 1);
        activity
    }

    fn record(state: &str, msg: Option<&str>, progress: Option<u8>) -> crate::activity::Record {
        crate::activity::Record {
            state: match state {
                "working" => crate::activity::State::Working,
                "blocked" => crate::activity::State::Blocked,
                "done" => crate::activity::State::Done,
                "error" => crate::activity::State::Error,
                _ => crate::activity::State::Idle,
            },
            kind: None,
            progress,
            app: None,
            reported_app: None,
            title: None,
            msg: msg.map(str::to_owned),
            owner: None,
            since: None,
            at: None,
            transition: None,
            inferred: false,
            inferred_from: None,
        }
    }

    fn shell() -> Activity {
        activity(json!({
            "child": {"pid": 10, "name": "zsh", "cwd": "/home/u"},
            "foreground": {"pid": 10, "name": "zsh", "cwd": "/home/u"},
            "home": "/home/u"
        }))
    }

    #[test]
    fn a_rows_card_lists_the_process_then_the_message_then_the_directory() {
        let shell = shell();
        let lines = activity_lines(shell.terminals.get("b"), &record("working", Some("Pushing"), Some(25)));
        assert_eq!(
            lines,
            [
                RowLine::Process { text: "zsh".to_owned(), progress: Some(25) },
                RowLine::Message("Pushing".to_owned()),
                RowLine::Directory("~".to_owned()),
            ]
        );
    }

    #[test]
    fn a_row_without_progress_or_a_message_keeps_its_process_and_directory() {
        let shell = shell();
        let lines = activity_lines(shell.terminals.get("b"), &record("done", Some("Finished"), None));
        assert_eq!(
            lines,
            [
                RowLine::Process { text: "zsh".to_owned(), progress: None },
                RowLine::Message("Finished".to_owned()),
                RowLine::Directory("~".to_owned()),
            ]
        );
        let quiet = activity_lines(shell.terminals.get("b"), &record("error", None, None));
        assert_eq!(
            quiet,
            [RowLine::Process { text: "zsh".to_owned(), progress: None }, RowLine::Directory("~".to_owned()),],
            "a failure with no message and no percentage is just where it ran"
        );
    }

    #[test]
    fn a_blocked_record_shows_the_question_and_any_progress_it_has() {
        let shell = shell();
        let lines = activity_lines(shell.terminals.get("b"), &record("blocked", Some("Approve deploy?"), Some(80)));
        assert_eq!(
            lines,
            [
                RowLine::Process { text: "zsh".to_owned(), progress: Some(80) },
                RowLine::Message("Approve deploy?".to_owned()),
                RowLine::Directory("~".to_owned()),
            ]
        );
    }

    #[test]
    fn a_row_with_nothing_known_still_names_a_terminal() {
        let empty = Activity::default();
        let lines = activity_lines(empty.terminals.get("b"), &record("working", Some("  "), Some(10)));
        assert_eq!(lines, [RowLine::Process { text: "Terminal".to_owned(), progress: Some(10) }], "blank message");
    }

    fn text(activity: &Activity) -> (String, Option<String>) {
        pane_text(activity.terminals.get("b"), None)
    }

    #[test]
    fn a_file_browser_is_named_until_a_program_is_in_front() {
        let pane = |terminal, mark| Pane {
            terminal,
            title: "/srv/app".to_owned(),
            host: None,
            focus: IconFocus::default(),
            in_tab: true,
            view: View::Terminal,
            mark,
        };
        let folder = || Some(TabMark::Icon(IconName::Folder));
        assert_eq!(pane(None, folder()).text(), ("File Browser".to_owned(), None));
        assert_eq!(pane(None, None).text(), ("Terminal".to_owned(), None));
        let shell = shell();
        assert_eq!(pane(shell.terminals.get("b"), folder()).text(), ("zsh".to_owned(), Some("~".to_owned())));
    }

    #[test]
    fn a_single_pane_tab_lists_its_one_pane() {
        assert_eq!(pane_order(None, ["b"]), ["b"]);
        let shell = activity(json!({
            "child": {"pid": 10, "name": "zsh", "cwd": "/home/u"},
            "foreground": {"pid": 10, "name": "zsh", "cwd": "/home/u"},
            "home": "/home/u"
        }));
        assert_eq!(text(&shell), ("zsh".to_owned(), Some("~".to_owned())));
    }

    #[test]
    fn a_split_tab_lists_the_focused_pane_first_then_the_rest_in_order() {
        assert_eq!(pane_order(Some("b2"), ["b1", "b2", "b3"]), ["b2", "b1", "b3"]);
        assert_eq!(pane_order(Some("gone"), ["b1", "b2"]), ["gone", "b1", "b2"], "a stale focus still leads");
    }

    #[test]
    fn a_pane_whose_program_is_unknown_reads_as_a_terminal() {
        assert_eq!(pane_text(None, None), ("Terminal".to_owned(), None));
        let empty = Activity::default();
        assert_eq!(text(&empty), ("Terminal".to_owned(), None));
        let no_front = activity(json!({"child": {"pid": 10, "name": "zsh", "cwd": "/srv/app"}}));
        assert_eq!(text(&no_front), ("Terminal".to_owned(), Some("/srv/app".to_owned())));
        let shell = activity(json!({
            "child": {"pid": 10, "name": "zsh", "cwd": "/srv/app"},
            "foreground": {"pid": 10, "name": "zsh", "cwd": "/srv/app"},
            "home": "/home/u"
        }));
        assert_eq!(text(&shell), ("zsh".to_owned(), Some("/srv/app".to_owned())));
    }

    #[test]
    fn a_directory_under_home_is_written_with_a_tilde() {
        let under = activity(json!({
            "child": {"pid": 10, "name": "zsh", "cwd": "/home/u/src/rex"},
            "home": "/home/u"
        }));
        assert_eq!(text(&under).1.as_deref(), Some("~/src/rex"));
        let outside = activity(json!({
            "child": {"pid": 10, "name": "zsh", "cwd": "/var/tmp"},
            "home": "/home/u"
        }));
        assert_eq!(text(&outside).1.as_deref(), Some("/var/tmp"));
        let no_home = activity(json!({"child": {"pid": 10, "name": "zsh", "cwd": "/home/u"}}));
        assert_eq!(text(&no_home).1.as_deref(), Some("/home/u"));
    }

    #[test]
    fn the_program_in_front_names_the_pane_and_the_shell_sets_the_directory() {
        let mut running = activity(json!({
            "child": {"pid": 10, "name": "zsh", "cwd": "/home/u"},
            "foreground": {"pid": 10, "name": "zsh", "cwd": "/home/u"},
            "home": "/home/u"
        }));
        running.apply_front(
            "s",
            "b",
            &json!({
                "foreground": {"pid": 22, "name": "sleep", "cwd": "/var/tmp"},
                "ancestors": [{"pid": 10, "name": "zsh", "cwd": "/var/tmp"}]
            }),
            2,
        );
        assert_eq!(running.tab_mark("b"), Some(crate::activity::TabMark::Shell(crate::shell_roles::ShellRole::Sleep)));
        assert_eq!(text(&running), ("sleep".to_owned(), Some("/var/tmp".to_owned())), "home kept from the read");
        let lines = activity_lines(running.terminals.get("b"), &record("working", None, Some(25)));
        assert_eq!(lines[0], RowLine::Process { text: "sleep".to_owned(), progress: Some(25) });
        running.apply_front(
            "s",
            "b",
            &json!({
                "foreground": {"pid": 23, "name": "cat", "cwd": "/home/u"},
                "ancestors": [{"pid": 10, "name": "zsh", "cwd": "/home/u"}]
            }),
            3,
        );
        assert_eq!(text(&running), ("cat".to_owned(), Some("~".to_owned())));
    }
}
