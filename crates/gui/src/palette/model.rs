//! Owns the palette's saved pages, step state, filtering, and selection rules.
//! The palette card and Workspace call these rules to update rows and handle navigation.

use std::sync::Arc;

use gpui_kit::{App, Context, SharedString, Window};
use rex_core::prompt::{self, Answer, Prompt};
use serde_json::Value;

use super::{Action, Glyph, Group, Item, Palette, SLIDE, rename_rows};
use crate::{
    commands::palette_key_hint,
    dirs::{self, Purpose, RecentPaths, Step},
    fuzzy::{self, Match},
    icons::IconName,
    rename::Target,
    settings::ActivityKind,
    switcher::{self, Entry as PickerEntry, SelectionKey},
    workspace::{Command, PathBrowserConnection, Workspace},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Commands,
    Anything,
    RestoreFloats,
    Sessions,
    AddHost,
    /// Every theme, shown live as the selection moves.
    Themes,
    Modes,
    /// The tabs the pane can move to.
    MoveToTab(String),
    MoveTabToSession(super::TabSessionSource),
    /// A new name for a pane, a tab or the session.
    Rename(Target),
    CheckingRestart,
    RestartServer(crate::server_restart::Target),
    /// A step of an upload or download: what to send, or its confirmation.
    Transfer(crate::workspace::file_transfer::Page),
    Dirs(Purpose),
    /// A question an `init.lua` action asks with `rex.ui`, by its call ID.
    Prompt(String),
    /// Ports to forward from the server's machine, and the forwards running.
    Forward,
    ClosePortForward,
    /// The hosts a host action can act on.
    Hosts(crate::host_picker::HostVerb),
    /// The values a setting can take, or a field for its number or text,
    /// by the setting action's name.
    Setting(&'static str),
    StatusOptions(ActivityKind),
    StatusSound(ActivityKind),
    /// The keys that run one action, to remove one or record another.
    Keybinding {
        id: &'static str,
        title: String,
    },
}

impl Group {
    /// The heading over the group's rows, with or without a query. Typed
    /// matches from the Keys group are listed with the other commands, as
    /// the Mac lists them.
    fn heading(self, typed: bool) -> Option<&'static str> {
        match self {
            Self::Commands if typed => Some("Commands"),
            Self::Commands => None,
            Self::Keys if typed => Some("Commands"),
            Self::Keys => Some("Keys"),
            Self::Pane => Some("Pane"),
            Self::Sessions => Some("Sessions"),
            Self::Tabs => Some("Tabs"),
        }
    }
}

/// A line of the list on the card: a heading, or a listed row by its index
/// in `Palette::shown`. A heading is one row tall.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Line {
    Heading(&'static str),
    Row(usize),
    Picker(usize),
    DisabledHost(usize),
}

/// The lines for `shown`, with typed groups ordered by their best match.
pub(super) fn grouped(items: &[Item], shown: &mut [(usize, Match)], typed: bool) -> Vec<Line> {
    let heading = |i: usize| items[i].group.heading(typed);
    // The first row determines the group's position, even when a later
    // registry entry belongs to an earlier group. Keep rank within each group.
    let mut order = Vec::new();
    for (i, _) in shown.iter() {
        let h = heading(*i);
        if !order.contains(&h) {
            order.push(h);
        }
    }
    shown.sort_by_key(|(i, _)| order.iter().position(|h| *h == heading(*i)));
    headed_lines(shown, heading)
}

pub(super) fn list_lines(mode: &Mode, items: &[Item], shown: &mut [(usize, Match)], typed: bool) -> Vec<Line> {
    match mode {
        Mode::Commands => grouped(items, shown, typed),
        Mode::Anything if !typed && items.iter().any(|item| item.heading.is_some()) => {
            // Leave the picker's ordering intact within each section.
            shown.sort_by_key(|(i, _)| {
                (items[*i].heading.is_none(), matches!(items[*i].action, Action::UnavailableFavorite(_)))
            });
            headed_lines(shown, |i| items[i].heading.or(Some("Other results")))
        }
        Mode::Setting(_) => {
            let heading = |i: usize| items[i].heading;
            if typed && items.iter().any(|item| item.heading.is_some()) {
                // Keep the source section order without losing rank within a section.
                shown.sort_by_cached_key(|(i, _)| items.iter().position(|item| item.heading == heading(*i)));
            }
            headed_lines(shown, heading)
        }
        _ => (0..shown.len()).map(Line::Row).collect(),
    }
}

fn headed_lines(shown: &[(usize, Match)], heading: impl Fn(usize) -> Option<&'static str>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut last = None;
    for (n, (i, _)) in shown.iter().enumerate() {
        let h = heading(*i);
        if h != last
            && let Some(title) = h
        {
            lines.push(Line::Heading(title));
        }
        last = h;
        lines.push(Line::Row(n));
    }
    lines
}

pub(super) fn rank_items(query: &str, items: &[Item], typed_only: usize) -> Vec<(usize, Match)> {
    let mut shown = fuzzy::rank(query, items.iter().map(|i| i.title.as_str()));
    let lowercase = |text: &str| text.chars().flat_map(char::to_lowercase).collect::<String>();
    let query = lowercase(query);
    let terms: Vec<_> = query.split_whitespace().collect();
    if terms.is_empty() {
        shown.truncate(typed_only);
        return shown;
    }

    // Fallback matches come after the title matches and don't highlight the title.
    let mut matched_title = vec![false; items.len()];
    for &(i, _) in &shown {
        matched_title[i] = true;
    }
    shown.extend(items.iter().enumerate().filter_map(|(i, item)| {
        if matched_title[i] {
            return None;
        }
        let title = lowercase(&item.title);
        let keywords = lowercase(&item.keywords);
        let words = title.split_whitespace().chain(keywords.split_whitespace());
        terms
            .iter()
            .all(|term| words.clone().any(|word| word.starts_with(term)))
            .then(|| (i, Match { score: 0, positions: Vec::new() }))
    }));
    shown
}

/// The directory browser's state while a Dirs list is up.
pub struct Browse {
    pub(super) identity: Arc<()>,
    pub(super) request: u64,
    pub purpose: Purpose,
    /// The pane the browser types into.
    pub block: String,
    /// The field's text to begin at, the pane's directory; empty until the
    /// server says where that is.
    pub start: String,
    pub home: String,
    /// The unfiltered listing decides whether to match locally or ask the server.
    pub listing: Option<dirs::Listing>,
    pub(super) narrowed: Option<dirs::Listing>,
    pub(super) asked: Option<dirs::ListQuery>,
    pub(super) host: Option<String>,
    pub(super) session: String,
    pub(super) connection: PathBrowserConnection,
    /// The transfer the browser chooses for, which fixes the pane, session
    /// and connection it lists on.
    pub bound: Option<crate::workspace::file_transfer::BrowseTransfer>,
    /// Entries ticked by exact name in the unfiltered listing's directory.
    pub(super) picked: std::collections::BTreeSet<String>,
}

impl Browse {
    pub(super) fn wanted<'a>(&'a self, query: &'a str) -> (&'a str, &'a str) {
        let (path, name) = if query.is_empty() { (self.start.as_str(), "") } else { dirs::split(query) };
        let partial = self.listing.as_ref().is_some_and(|l| l.query.path == path && l.truncated);
        (path, if partial { name } else { "" })
    }

    pub(super) fn current(&self, query: &str) -> Option<&dirs::Listing> {
        let wanted = self.wanted(query);
        let listing = if wanted.1.is_empty() { &self.listing } else { &self.narrowed };
        listing.as_ref().filter(|l| l.query.matches(wanted))
    }

    pub(super) fn accepts_listing(&self, request: u64, asked: &dirs::ListQuery, query: &str) -> bool {
        self.request == request && self.asked.as_ref() == Some(asked) && asked.matches(self.wanted(query))
    }

    pub(super) fn matches_step(&self, mode: &Mode, identity: &Arc<()>) -> bool {
        *mode == Mode::Dirs(self.purpose) && Arc::ptr_eq(&self.identity, identity)
    }

    pub(super) fn accepts_snapshot(
        &self,
        mode: &Mode,
        identity: &Arc<()>,
        connection: PathBrowserConnection,
        request: u64,
        asked: &dirs::ListQuery,
        query: &str,
    ) -> bool {
        self.matches_step(mode, identity)
            && self.connection == connection
            && self.accepts_listing(request, asked, query)
    }

    pub(super) fn show_listing(&mut self, mut listing: dirs::Listing) {
        if listing.query.prefix.is_empty() {
            if self.listing.as_ref().is_none_or(|old| old.path != listing.path) || listing.status != "ok" {
                self.picked.clear();
            }
            if !listing.home.is_empty() {
                self.home.clone_from(&listing.home);
            }
            self.listing = Some(listing);
            self.narrowed = None;
        } else {
            // A relative path can resolve somewhere else if the shell moved.
            // Don't mix those results with the original directory or its checked roots.
            if listing.status == "ok" && self.listing.as_ref().is_none_or(|base| base.path != listing.path) {
                listing = dirs::Listing::failed(listing.query);
            }
            self.narrowed = Some(listing);
        }
    }

    fn listing_hint(listing: &dirs::Listing) -> Option<&'static str> {
        listing.truncated.then_some(if listing.query.prefix.is_empty() {
            "Partial listing. Type the start of a name to search the server."
        } else {
            "Partial results. Type more of the name."
        })
    }

    /// Ctrl+Enter uses the same selection as the pinned row, or the
    /// highlighted entry when nothing is ticked.
    pub(super) fn download_step(&self, query: &str, step: Step) -> Option<Step> {
        let dir = self.current(query).filter(|l| l.status == "ok")?.path.clone();
        let names = if self.picked.is_empty() {
            let Step::Pick { path, .. } = step else { return None };
            let name = dirs::base_name(&path);
            if dirs::join(&dir, name) != path || !self.current(query)?.entries.iter().any(|e| e.name == name) {
                return None;
            }
            vec![name.to_owned()]
        } else {
            self.picked.iter().cloned().collect()
        };
        Some(Step::Download { dir, names })
    }
}

/// A `rex.ui` question while its list is up.
pub struct Asking {
    pub prompt: Prompt,
    /// The ticked choices of a question that takes several, by index.
    pub(super) ticked: std::collections::BTreeSet<usize>,
    pub(super) host: String,
    /// The choices naming an icon Rex doesn't know, by item id and name, read
    /// once when the question opens so a redraw can't repeat them.
    unknown_icons: Vec<(String, String)>,
}

impl Asking {
    pub(super) fn new(prompt: Prompt, host: String) -> Self {
        let ticked = if prompt.multiple {
            prompt.choices.iter().enumerate().filter(|(_, c)| c.selected).map(|(i, _)| i).collect()
        } else {
            Default::default()
        };
        let unknown_icons = unknown_icons(&prompt);
        let question = question_name(&prompt);
        for (id, name) in &unknown_icons {
            eprintln!("rex-gui: question {question:?}: item {id:?} names an unknown icon {name:?}");
        }
        Self { prompt, ticked, host, unknown_icons }
    }

    /// What the footer says under a question whose items name an icon Rex
    /// doesn't know: the first one, and how many items joined it.
    pub(super) fn icon_notice(&self) -> Option<SharedString> {
        let (id, name) = self.unknown_icons.first()?;
        let more = match self.unknown_icons.len() {
            1 => String::new(),
            2 => ", and one more item does".to_owned(),
            n => format!(", and {} more items do", n - 1),
        };
        let id = notice_id(id);
        Some(format!("Item “{id}” names an unknown icon “{name}”{more}").into())
    }

    /// Every row for `query`, and the ones to show with what matched.
    pub(super) fn rows(&self, query: &str) -> (Vec<Item>, Vec<(usize, Match)>) {
        let p = &self.prompt;
        let unmatched = || Match { score: 0, positions: Vec::new() };
        let typed = |label: Option<&str>| {
            let title = match label {
                Some(label) => label.to_owned(),
                None if query.is_empty() => "Use Empty Text".to_owned(),
                None => format!("Use “{query}”"),
            };
            Item::new(&title, Action::Answer(Answer::Text(query.to_owned())))
        };
        if p.kind == prompt::Kind::Input {
            return (vec![typed(p.confirm.as_deref())], vec![(0, unmatched())]);
        }
        let mut items: Vec<Item> = p
            .choices
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let action = if p.multiple { Action::Tick(i) } else { Action::Answer(Answer::Ids(vec![c.id.clone()])) };
                Item {
                    detail: c.subtitle.clone(),
                    tail: c.detail.clone(),
                    glyph: c.icon.as_deref().map_or(Glyph::None, choice_glyph),
                    current: self.ticked.contains(&i),
                    ..Item::new(&c.title, action)
                }
            })
            .collect();
        let mut shown = fuzzy::rank(query, p.choices.iter().map(|c| c.title.as_str()));
        if p.allow_other && !query.is_empty() {
            shown.push((items.len(), unmatched()));
            items.push(typed(None));
        }
        (items, shown)
    }

    /// The ticked choices' IDs, in the order the question listed them.
    pub(super) fn ticked_ids(&self) -> Vec<String> {
        self.ticked.iter().filter_map(|i| self.prompt.choices.get(*i)).map(|c| c.id.clone()).collect()
    }

    /// The label the question gives the key that submits, else `default`.
    fn confirm_label<'a>(&'a self, default: &'a str) -> &'a str {
        self.prompt.confirm.as_deref().unwrap_or(default)
    }

    /// What Enter on a row that answers says it does.
    pub(super) fn answer_label(&self, answer: &Answer) -> &str {
        match answer {
            // A pick's row of typed text says Use on the row itself.
            Answer::Text(_) if self.prompt.kind == prompt::Kind::Pick => "Use",
            Answer::Text(_) => self.confirm_label("Use"),
            Answer::Ids(_) | Answer::Cancelled => self.confirm_label("Choose"),
        }
    }

    /// What submits a question that takes several, with how many are ticked.
    pub(super) fn submit_label(&self) -> String {
        let label = self.confirm_label("Confirm");
        match self.ticked.len() {
            0 => label.to_owned(),
            n => format!("{label} {n}"),
        }
    }
}

/// How a warning names the question: its title, or the call it asked under
/// when the action gave no title.
fn question_name(prompt: &Prompt) -> &str {
    if prompt.title.is_empty() { &prompt.call_id } else { &prompt.title }
}

/// How many characters of a script-supplied item id the footer shows. Long
/// enough to recognize the row, short enough to leave room for the rest of
/// the notice.
const NOTICE_ID_CHARS: usize = 80;

/// An item id as the footer shows it, ellipsized past [`NOTICE_ID_CHARS`].
fn notice_id(id: &str) -> String {
    if id.chars().count() <= NOTICE_ID_CHARS {
        return id.to_owned();
    }
    let mut short: String = id.chars().take(NOTICE_ID_CHARS - 1).collect();
    short.push('…');
    short
}

/// The choices naming an icon Rex doesn't know, as `customize/custom-ui.md`
/// has them ignored, in the order the question lists them.
fn unknown_icons(prompt: &Prompt) -> Vec<(String, String)> {
    prompt
        .choices
        .iter()
        .filter_map(|c| {
            let name = c.icon.as_deref().filter(|name| choice_icon(name).is_none())?;
            Some((c.id.clone(), name.to_owned()))
        })
        .collect()
}

// Unknown names leave the row without an icon per Custom UI
// (`customize/custom-ui.md`); the API reference doesn't specify the icon field.
fn choice_glyph(name: &str) -> Glyph {
    choice_icon(name).map_or(Glyph::None, Glyph::Icon)
}

fn choice_icon(name: &str) -> Option<IconName> {
    Some(match name {
        "document" => IconName::File,
        "folder" => IconName::Folder,
        "branch" => IconName::GitBranch,
        "terminal" => IconName::Terminal,
        "code" => IconName::Code,
        "server" => IconName::Server,
        "database" => IconName::Database,
        "package" => IconName::Package,
        "globe" => IconName::Globe,
        "link" => IconName::Link,
        "person" => IconName::User,
        "tag" => IconName::Tag,
        "clock" => IconName::Clock,
        "star" => IconName::Star,
        "gear" => IconName::Settings2,
        "plus" => IconName::Plus,
        _ => return None,
    })
}

/// The active step and the lists it covers. The card supplies text and rows;
/// only it applies the resulting actions and restores the field and viewport.
pub struct StepModel {
    pub mode: Mode,
    pub selected: usize,
    pub(super) items: Vec<Item>,
    /// Items from this index on only show once something is typed.
    pub(super) typed_only: usize,
    query: String,
    under: Vec<Page>,
}

struct Page {
    mode: Mode,
    items: Vec<Item>,
    typed_only: usize,
    query: String,
    selected: usize,
    placeholder: String,
    first: usize,
}

impl StepModel {
    pub(super) fn new(mode: Mode, items: Vec<Item>, typed_only: usize) -> Self {
        Self { mode, selected: 0, items, typed_only, query: String::new(), under: Vec::new() }
    }

    fn push(
        &mut self,
        mode: Mode,
        items: Vec<Item>,
        typed_only: usize,
        query: String,
        placeholder: String,
        first: usize,
    ) {
        self.under.push(Page {
            mode: std::mem::replace(&mut self.mode, mode),
            items: std::mem::replace(&mut self.items, items),
            typed_only: std::mem::replace(&mut self.typed_only, typed_only),
            query,
            selected: std::mem::take(&mut self.selected),
            placeholder,
            first,
        });
        self.query.clear();
    }

    fn pop(&mut self) -> Option<(String, String, usize)> {
        let Page { mode, items, typed_only, query, selected, placeholder, first } = self.under.pop()?;
        self.mode = mode;
        self.items = items;
        self.typed_only = typed_only;
        self.query.clone_from(&query);
        self.selected = selected;
        Some((query, placeholder, first))
    }

    fn restore_index(&mut self, selected: usize, len: usize) {
        self.selected = if selected == usize::MAX { selected } else { selected.min(len.saturating_sub(1)) };
    }

    fn move_selection(&mut self, len: usize, by: isize) {
        self.selected = if self.selected == usize::MAX && matches!(self.mode, Mode::Dirs(_)) {
            // A directory list navigates from just past its last row when nothing is selected.
            wrap_step(len, len, by)
        } else if self.selected == usize::MAX
            || (matches!(
                self.mode,
                Mode::Sessions
                    | Mode::Modes
                    | Mode::Forward
                    | Mode::ClosePortForward
                    | Mode::Rename(_)
                    | Mode::Anything
            ) && self.selected >= len)
        {
            if by < 0 { len.saturating_sub(1) } else { 0 }
        } else {
            wrap_step(self.selected, len, by)
        };
    }

    fn select_initial(&mut self, shown: usize, typed_row: bool) {
        self.selected = match self.mode {
            Mode::Rename(Target::Session(_)) if self.query.trim().is_empty() => usize::MAX,
            Mode::Setting(_) | Mode::StatusSound(_) if shown > 0 => {
                step_selection(&self.items, shown, &self.query, typed_row)
            }
            _ => 0,
        };
    }

    fn choose(&self, shown: &[(usize, Match)], sessions: &SessionStep) -> Option<Action> {
        let i = shown.get(self.selected)?.0;
        if self.mode == Mode::Sessions { sessions.chosen(i) } else { Some(self.items.get(i)?.action.clone()) }
    }

    fn refresh_selection(&mut self, before: Selection, shown: &[(usize, Match)], dir: Option<&str>) -> bool {
        if before == Selection::Unset {
            return false;
        }
        self.selected = shown.iter().position(|(i, _)| before.matches(&self.items[*i], dir)).unwrap_or(usize::MAX);
        self.selected != usize::MAX
    }
}

#[derive(PartialEq)]
enum Selection {
    Unset,
    /// Later snapshots must not re-arm Enter, even if the row comes back.
    Lost,
    Row {
        action: Box<Action>,
        directory: Option<String>,
        recent: bool,
    },
}

impl Selection {
    fn row(item: &Item, dir: Option<&str>) -> Self {
        Self::Row {
            action: Box::new(item.action.clone()),
            directory: dir.map(str::to_owned),
            recent: Self::is_recent(item),
        }
    }

    fn is_recent(item: &Item) -> bool {
        matches!(item.action, Action::Dir(_)) && item.detail.as_deref() == Some("Recent")
    }

    fn matches(&self, item: &Item, dir: Option<&str>) -> bool {
        let Self::Row { action, directory, recent } = self else { return false };
        directory.as_deref() == dir
            && *recent == Self::is_recent(item)
            && match (action.as_ref(), &item.action) {
                // The stamp guards dispatch, not the listener's identity across probes.
                (Action::ForwardHint(_, before), Action::ForwardHint(_, after)) => before == after,
                (
                    Action::Run(Command::Setting(crate::setting_actions::FONT_STYLE_ACTION, Some(before))),
                    Action::Run(Command::Setting(crate::setting_actions::FONT_STYLE_ACTION, Some(after))),
                ) => {
                    let style = |v: &Value| v.as_str().and_then(crate::setting_actions::builtin_font_style);
                    before == after || style(before).is_some_and(|before| Some(before) == style(after))
                }
                (before, after) => before == after,
            }
    }
}

#[derive(Default)]
pub(super) struct SessionStep {
    query: String,
    pub(super) entries: Vec<PickerEntry>,
    selection_lost: bool,
}

impl SessionStep {
    pub(super) fn same_results(&self, other: &Self) -> bool {
        self.query == other.query && self.entries == other.entries
    }

    pub(super) fn rows(mut entries: Vec<PickerEntry>, query: &str) -> Self {
        // The popover has its own entry point for adding a host. The palette
        // keeps that action at the root, not mixed in with session choices.
        if matches!(entries.last(), Some(PickerEntry::AddRemoteHost)) {
            entries.pop();
            if matches!(entries.last(), Some(PickerEntry::Separator)) {
                entries.pop();
            }
        }
        Self { query: query.to_owned(), entries, selection_lost: false }
    }

    pub(super) fn chosen(&self, index: usize) -> Option<Action> {
        let entry = self.entries.get(index)?;
        // A deferred action resolves the key again, possibly after the host came back.
        if matches!(entry, PickerEntry::Session { offline: true, .. }) {
            return None;
        }
        entry.selection_key().map(Action::PickSession)
    }

    pub(super) fn new_session_shortcut_target(&self, held: bool) -> Option<SelectionKey> {
        if held {
            return None;
        }
        self.entries
            .iter()
            .find(|entry| matches!(entry, PickerEntry::NewSession { is_current_host: true, .. }))?
            .selection_key()
    }

    fn refresh_selection(&mut self, previous: Option<&SelectionKey>, lost: bool) -> Option<usize> {
        self.selection_lost = lost;
        let selected = self.selection(previous);
        self.selection_lost = selected.is_none() && (lost || previous.is_some());
        selected
    }

    pub(super) fn selection(&self, previous: Option<&SelectionKey>) -> Option<usize> {
        match previous {
            Some(key) => self.entries.iter().position(|entry| entry.selection_key().as_ref() == Some(key)),
            None if self.selection_lost => None,
            None => switcher::first_selection(&self.entries, &self.query),
        }
    }
}

#[derive(Default)]
pub(super) enum HostSave {
    #[default]
    Ready,
    Saving {
        show_result: bool,
    },
    Failed(String),
}

impl HostSave {
    pub(super) fn action(&self, query: &str) -> Option<Action> {
        let address = query.trim();
        (!address.is_empty() && !matches!(self, Self::Saving { .. })).then(|| Action::AddHost(address.to_owned()))
    }

    pub(super) fn change_page(&mut self) {
        *self = match self {
            Self::Saving { .. } => Self::Saving { show_result: false },
            _ => Self::Ready,
        };
    }

    /// Takes the result of a save this step started. `showing` is whether the
    /// Add Host step is still the page on screen.
    pub(super) fn finish(&mut self, showing: bool, error: Option<&str>) -> Finished {
        let Self::Saving { show_result } = *self else { return Finished::Toast };
        let in_step = showing && show_result;
        *self = match error {
            Some(error) if in_step => Self::Failed(error.to_owned()),
            _ => Self::Ready,
        };
        if in_step { Finished::InStep } else { Finished::Toast }
    }
}

/// Where the result of a save goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Finished {
    /// The Add Host step is still on screen, so it shows the result.
    InStep,
    /// The step is gone, so the result has to be a toast.
    Toast,
}

/// The field as a key reaches it.
pub(super) struct Field<'a> {
    /// How many lists lie under the one on screen.
    pub(super) depth: usize,
    /// A root search rather than a standalone prompt or form.
    pub(super) root_search: bool,
    /// The session list, whose Escape clears a typed filter before it backs
    /// out or closes, as the session picker popover's does.
    pub(super) session_picker: bool,
    pub(super) browsing: bool,
    pub(super) query: &'a str,
    /// The caret is after the last character, with nothing selected.
    pub(super) at_end: bool,
}

/// What a key does to the list stack or the directory browser, rather than
/// to the field's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// Back to the list underneath.
    Back,
    Clear,
    Close,
    /// List the directory above.
    Up,
    /// List the selected directory.
    Open,
    /// Go to, or insert, the selected row's path, whatever it is.
    Finish,
}

pub(super) fn key_role(key: &str, ctrl: bool, f: &Field) -> Option<Role> {
    let nothing_narrowed = dirs::split(f.query).1.is_empty();
    // Only at the end of a path that ends in a slash: elsewhere the caret
    // is editing the path.
    let at_dir_end = f.browsing && !ctrl && f.at_end && nothing_narrowed && !f.query.is_empty();
    match key {
        "escape" if f.session_picker && !f.query.is_empty() => Some(Role::Clear),
        "escape" if f.depth > 0 => Some(Role::Back),
        "escape" if f.root_search && !f.query.is_empty() => Some(Role::Clear),
        "escape" => Some(Role::Close),
        "backspace" if f.query.is_empty() && f.depth > 0 => Some(Role::Back),
        "backspace" | "left" if at_dir_end => Some(Role::Up),
        "right" if f.browsing && !ctrl && f.at_end => Some(Role::Open),
        "enter" if f.browsing && ctrl => Some(Role::Finish),
        _ => None,
    }
}

/// The titles of the rows ticked as in use.
pub(super) fn ticked(items: &[Item]) -> Vec<String> {
    items.iter().filter(|i| i.current).map(|i| i.title.clone()).collect()
}

/// Where the selection lands in a setting's step: the ticked preset when
/// nothing is typed, the typed row when the step adds one last, and the
/// first listed row otherwise.
pub(super) fn step_selection(items: &[Item], shown: usize, query: &str, typed_row: bool) -> usize {
    if query.trim().is_empty() {
        items.iter().position(|i| i.current).unwrap_or(0)
    } else if typed_row {
        shown.saturating_sub(1)
    } else {
        0
    }
}

pub(super) fn wrap_step(selected: usize, len: usize, by: isize) -> usize {
    if len == 0 { 0 } else { (selected as isize + by).rem_euclid(len as isize) as usize }
}

impl Palette {
    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// How many lists lie under this one.
    pub fn depth(&self) -> usize {
        self.step.under.len()
    }

    pub fn refilter(&mut self, cx: &App) {
        self.refilter_query(self.query(cx), cx);
    }

    fn refilter_query(&mut self, query: String, cx: &App) {
        self.reset_touch_scroll();
        self.step.query.clone_from(&query);
        let mut typed_row = false;
        self.browse_hint = None;
        match &self.step.mode {
            Mode::Sessions => return,
            Mode::AddHost => {
                self.refilter_tailnet(&query);
                return;
            }
            Mode::Dirs(purpose) => {
                let rows = self.browse.as_ref().and_then(|b| {
                    let listing = b.current(&query).filter(|l| l.status == "ok")?;
                    self.browse_hint = Browse::listing_hint(listing);
                    let filter = dirs::split(&query).1;
                    Some(match purpose {
                        Purpose::Download => {
                            let (items, mut shown) = dirs::pick_rows(listing, filter, &b.picked);
                            // A missing source file must not select a fuzzy match or a folder.
                            if b.bound
                                .as_ref()
                                .and_then(|bound| bound.location.as_ref())
                                .is_some_and(|location| location.path == query)
                            {
                                shown.retain(|(i, _)| match &items[*i].action {
                                    Action::Dir(Step::Pick { dir, .. }) => !dir && items[*i].title == filter,
                                    _ => true,
                                });
                            }
                            (items, shown)
                        }
                        _ => {
                            let recent = if self.settings.recent_paths && filter.is_empty() && !purpose.transfers() {
                                RecentPaths::for_host(cx, b.host.as_deref())
                            } else {
                                Vec::new()
                            };
                            dirs::rows(listing, filter, *purpose, &recent)
                        }
                    })
                });
                (self.items, self.shown) = rows.unwrap_or_default();
            }
            Mode::Rename(target) => {
                self.items = rename_rows(target, query.trim(), self.restore_name);
                self.shown = (0..self.items.len()).map(|i| (i, Match { score: 0, positions: Vec::new() })).collect();
            }
            Mode::Forward | Mode::ClosePortForward => {
                self.items = self.forward.as_ref().map_or_else(Vec::new, |p| {
                    if self.mode == Mode::ClosePortForward { p.stop_rows(&query).collect() } else { p.rows(&query) }
                });
                self.shown = (0..self.items.len()).map(|i| (i, Match { score: 0, positions: Vec::new() })).collect();
            }
            // The answer is the text as typed, spaces and all.
            Mode::Prompt(_) => {
                if let Some(asking) = &self.prompt {
                    (self.items, self.shown) = asking.rows(&query);
                }
            }
            Mode::Setting(name) => {
                match crate::setting_actions::find(name).and_then(|d| d.typed_with(&self.settings, &query)) {
                    Some(mut rows) => {
                        typed_row = true;
                        // Typing changes what the step can run, not what the
                        // setting is, so the tick stays where the step opened.
                        for row in &mut rows {
                            row.current = self.ticks.contains(&row.title);
                        }
                        self.items = rows;
                        self.shown =
                            (0..self.items.len()).map(|i| (i, Match { score: 0, positions: Vec::new() })).collect();
                    }
                    None => self.rank(&query),
                }
            }
            _ => self.rank(&query),
        }
        self.lines = list_lines(&self.step.mode, &self.step.items, &mut self.shown, !query.trim().is_empty());
        self.step.select_initial(self.shown.len(), typed_row);
        self.first = 0;
    }

    fn listed_directory(&self) -> Option<&str> {
        let browse = self.browse.as_ref().filter(|b| self.mode == Mode::Dirs(b.purpose))?;
        Some(browse.current(&self.step.query)?.path.as_str())
    }

    fn selection_for_refresh(&self, keep_empty: bool) -> Selection {
        match self.chosen_item() {
            Some(row) => Selection::row(row, self.listed_directory()),
            None if self.selected == usize::MAX || keep_empty => Selection::Lost,
            None => Selection::Unset,
        }
    }

    fn refilter_refresh(&mut self, before: Selection, cx: &App) {
        let first = self.first;
        // Only a field edit refilters on new text. The live field may contain IME preedit.
        self.refilter_query(self.step.query.clone(), cx);
        let dir = self.listed_directory().map(str::to_owned);
        if self.step.refresh_selection(before, &self.shown, dir.as_deref()) {
            self.first = first;
            self.keep_selected_in_view();
        }
    }

    pub(crate) fn refilter_forward(&mut self, cx: &App) {
        self.refilter_refresh(self.selection_for_refresh(self.mode == Mode::ClosePortForward), cx);
    }

    pub(super) fn refilter_preserving_selection(&mut self, cx: &App) {
        let before = self.selection_for_refresh(false);
        let keep_empty = before == Selection::Unset;
        self.refilter_refresh(before, cx);
        if keep_empty {
            self.selected = self.shown.len();
        }
    }

    pub(super) fn replace_listing(&mut self, listing: dirs::Listing, cx: &App) {
        let before = self.selection_for_refresh(false);
        let Some(browse) = self.browse.as_mut() else { return };
        browse.show_listing(listing);
        self.refilter_refresh(before, cx);
    }

    pub(super) fn replace_sessions(&mut self, mut sessions: SessionStep) {
        let query_changed = self.sessions.query != sessions.query;
        if !query_changed && self.sessions.entries == sessions.entries {
            return;
        }
        let previous = (!query_changed).then(|| self.session_key()).flatten();
        // A probe may remove a choice. Don't turn Enter into a different
        // action unless the user moves the selection or edits the query.
        let selected = sessions.refresh_selection(previous.as_ref(), !query_changed && self.sessions.selection_lost);
        self.shown = sessions
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.is_selectable())
            .map(|(i, _)| (i, Match { score: 0, positions: Vec::new() }))
            .collect();
        self.lines = (0..sessions.entries.len()).map(Line::Picker).collect();
        self.sessions = sessions;
        self.selected = selected.and_then(|i| self.picker_row_index(i)).unwrap_or(self.shown.len());
        if query_changed {
            self.first = 0;
        }
        self.reset_touch_scroll();
        if selected.is_some() {
            self.keep_selected_in_view();
        }
    }

    fn session_key(&self) -> Option<SelectionKey> {
        let index = self.shown.get(self.selected)?.0;
        self.sessions.entries.get(index)?.selection_key()
    }

    pub(super) fn picker_row_index(&self, line: usize) -> Option<usize> {
        self.shown.binary_search_by_key(&line, |(i, _)| *i).ok()
    }

    /// The line a listed row is on.
    pub(super) fn line_of(&self, row: usize) -> usize {
        if self.mode == Mode::Sessions {
            return self.shown.get(row).map_or(0, |(i, _)| *i);
        }
        self.lines.iter().position(|l| *l == Line::Row(row)).unwrap_or(row)
    }

    /// Ticks or unticks a choice, leaving the list where it is.
    pub(super) fn tick(&mut self, choice: usize, cx: &App) {
        let Some(asking) = self.prompt.as_mut() else { return };
        if !asking.ticked.remove(&choice) {
            asking.ticked.insert(choice);
        }
        let (selected, first) = (self.selected, self.first);
        self.refilter(cx);
        self.selected = selected.min(self.shown.len().saturating_sub(1));
        self.first = first;
    }

    /// Ticks or unticks an entry of the listed directory for a download,
    /// keeping the selection on its row as the row that downloads comes
    /// and goes above it.
    pub(super) fn pick(&mut self, path: &str, cx: &App) {
        let query = self.query(cx);
        let Some(b) = self.browse.as_mut() else { return };
        let name = dirs::base_name(path);
        if b.current(&query).is_none_or(|l| {
            l.status != "ok" || dirs::join(&l.path, name) != path || !l.entries.iter().any(|e| e.name == name)
        }) {
            return;
        }
        if !b.picked.remove(name) {
            b.picked.insert(name.to_owned());
        }
        let (chosen, first) = (self.chosen(), self.first);
        let rows = self.shown.len();
        self.refilter(cx);
        if let Some(n) = chosen.and_then(|a| self.shown.iter().position(|(i, _)| self.items[*i].action == a)) {
            self.selected = n;
            // A scrolled list keeps its place under the row that came or
            // went. At the top, the row that downloads stays in view.
            self.first = if first == 0 { 0 } else { (first + self.shown.len()).saturating_sub(rows) };
            self.keep_selected_in_view();
        }
    }

    fn rank(&mut self, query: &str) {
        if self.mode == Mode::Anything {
            self.shown = crate::anything::rank(query, self.items.iter().map(|i| i.place.as_deref()));
            return;
        }
        self.shown = rank_items(query, &self.items, self.typed_only);
        if matches!(self.mode, Mode::MoveTabToSession(_)) {
            self.shown.sort_unstable_by_key(|(index, _)| *index);
        }
    }

    /// Puts fresh rows in place of the list's, keeping the selected row
    /// selected while it is still listed, and the list where it was unless
    /// that row has moved out of view. A row arriving above the first one on
    /// the card stays in view rather than the list scrolling past it.
    pub fn replace_items(&mut self, items: Vec<Item>, cx: &App) {
        let before = self.selection_for_refresh(self.mode == Mode::Modes);
        self.items = items;
        self.refilter_refresh(before, cx);
    }

    pub(super) fn select_action(&mut self, action: &Action) -> bool {
        let Some(row) = self.shown.iter().position(|(i, _)| &self.items[*i].action == action) else { return false };
        self.selected = row;
        true
    }

    /// Updates the key hints rows carry from the effective keymap.
    pub fn refresh_key_hints(&mut self, keys: &crate::keybind::Keymap) {
        let items = self.step.items.iter_mut().chain(self.step.under.iter_mut().flat_map(|p| p.items.iter_mut()));
        for item in items {
            if let Some(cmd) = item.action.shortcut_command() {
                item.keys = palette_key_hint(cmd, keys);
            }
        }
    }

    /// Opens a list over this one, which comes back when that one closes.
    pub fn push(
        &mut self,
        mode: Mode,
        items: Vec<Item>,
        typed_only: usize,
        placeholder: SharedString,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let ticks = ticked(&items);
        self.step.push(mode, items, typed_only, self.query(cx), self.placeholder.to_string(), self.first);
        self.placeholder = placeholder.clone();
        self.pressed_row = None;
        self.tailnet_load = None;
        self.ticks = ticks;
        self.shown.clear();
        self.lines.clear();
        self.first = 0;
        self.host_save.change_page();
        self.key_error = None;
        self.input.update(cx, |i, cx| {
            i.set_value("", window, cx);
            i.set_placeholder(placeholder, window, cx);
        });
        self.refilter(cx);
        self.slide.snap(SLIDE);
        self.slide.set(0.0);
        self.keyboard_pointer = Some(window.mouse_position());
    }

    /// Closes this list for the one under it, as it was left. False when
    /// nothing is under it.
    pub fn pop(&mut self, window: &mut Window, cx: &mut Context<Workspace>) -> bool {
        let Some((query, placeholder, first)) = self.step.pop() else { return false };
        let selected = self.selected;
        self.pressed_row = None;
        self.placeholder = placeholder.into();
        self.browse = None;
        self.sessions = SessionStep::default();
        self.tailnet_load = None;
        self.host_save.change_page();
        self.key_error = None;
        self.input.update(cx, |i, cx| {
            i.set_value(query, window, cx);
            i.set_placeholder(self.placeholder.clone(), window, cx);
        });
        self.refilter(cx);
        self.step.restore_index(selected, self.shown.len());
        self.first = first.min(self.line_of(self.selected));
        self.keep_selected_in_view();
        self.slide.snap(-SLIDE);
        self.slide.set(0.0);
        self.keyboard_pointer = Some(window.mouse_position());
        true
    }

    /// Selects the row checked as in use, if one is listed.
    pub(super) fn select_current(&mut self) {
        if let Some(n) = self.shown.iter().position(|(i, _)| self.items[*i].current) {
            self.selected = n;
            self.keep_selected_in_view();
        }
    }

    pub fn move_selection(&mut self, by: isize) {
        self.step.move_selection(self.shown.len(), by);
        self.keep_selected_in_view();
    }

    pub(crate) fn chosen_item(&self) -> Option<&Item> {
        if self.mode == Mode::Sessions {
            return None;
        }
        self.item_at(self.selected)
    }

    pub(super) fn item_at(&self, row: usize) -> Option<&Item> {
        let (i, _) = self.shown.get(row)?;
        self.items.get(*i)
    }

    pub fn chosen(&self) -> Option<Action> {
        self.step.choose(&self.shown, &self.sessions)
    }
}

#[cfg(test)]
mod tests;
