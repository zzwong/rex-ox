//! Go to Anything ranks sessions, tabs, panes and programs on the current
//! server, plus sessions and tabs already seen by the sidebar on other hosts.

use std::time::Instant;

use gpui_kit::{prelude::*, *};
use rex_core::session;
use serde_json::{Value, json};

use crate::{
    activity::{Progress, Record, State, TabMark, process_name},
    fuzzy::{self, Match},
    icons::{IconName, icon},
    palette::{Action, Glyph, Item},
    sidebar::SessionTabsState,
    theme::{Theme, alpha, color},
    toolbar::{IconFocus, TAB_ICON, TabIconStyle},
    workspace::{Command, Workspace},
};

pub(crate) mod favorites;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Session,
    Tab,
    Pane,
}

/// What a session should show once it is on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Aim {
    Tab(String),
    Pane(String),
}

impl Aim {
    /// The call that makes this what `session` shows. `session.focus_block`
    /// also makes the pane's tab active, in the same revision.
    pub fn focus(&self, session: &str) -> (&'static str, Value) {
        match self {
            Aim::Tab(w) => ("session.focus_window", json!({"session_id": session, "window_id": w})),
            Aim::Pane(b) => ("session.focus_block", json!({"session_id": session, "block_id": b})),
        }
    }
}

/// One row of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub(crate) pin: Option<favorites::Pin>,
    pub kind: Kind,
    /// Canonical address for an observed host; the live workspace owns all other rows.
    pub host: Option<String>,
    pub session: String,
    pub tab: Option<String>,
    /// The pane a pane row stands for, or the only pane of a tab row's tab.
    pub pane: Option<String>,
    pub title: String,
    /// Where it is, such as `Tab 2 · web`.
    pub detail: String,
    /// What else finds it, a word at a time: the names of the program in
    /// its pane, and the state its badge shows.
    pub names: Vec<String>,
    /// The names of the tab and session it is in, which find it too, for
    /// less than its own names do.
    pub within: Vec<String>,
    /// In the session on screen.
    pub current: bool,
    /// The pane in focus now.
    pub here: bool,
    /// How far back in Navigate Back's history it was last visited, 0 for
    /// the visit before this one.
    pub recent: Option<usize>,
    /// The state of the program in its own pane. A session, or a tab of
    /// several panes, has none: its panes have rows of their own.
    pub state: Option<State>,
    /// No tile means the row shows its plain glyph, as when tab icons are off.
    tile: Option<Tile>,
    /// The badges at its right edge, as its tab or session row shows them.
    pub records: Vec<Record>,
    pub progress: Option<Progress>,
}

#[derive(Clone, Debug, PartialEq)]
struct Tile {
    /// No mark means the tile shows a shell.
    mark: Option<TabMark>,
    focus: IconFocus,
}

impl Place {
    pub fn action(&self) -> Action {
        if let Some(favorites::Pin::Missing(target)) = &self.pin {
            return Action::UnavailableFavorite(target.clone());
        }
        if let Some(host) = &self.host {
            return Action::GoObserved { host: host.clone(), session: self.session.clone(), tab: self.tab.clone() };
        }
        match (self.kind, &self.tab, &self.pane) {
            (Kind::Pane, _, Some(b)) => Action::Go(self.session.clone(), Aim::Pane(b.clone())),
            (Kind::Tab, Some(w), _) => Action::Go(self.session.clone(), Aim::Tab(w.clone())),
            _ => Action::Switch(self.session.clone()),
        }
    }

    /// Whether its badges move, which keeps the list redrawing.
    pub fn animates(&self, each: bool) -> bool {
        self.records.iter().any(|r| match r.state {
            State::Working => self.badge_progress(r, each).is_none(),
            State::Blocked => true,
            _ => false,
        })
    }

    fn badge_progress(&self, r: &Record, each: bool) -> Option<Progress> {
        let progress = if each { crate::activity::progress([r]) } else { self.progress };
        progress.filter(|p| r.state == State::Working && !p.blocked)
    }
}

/// What a visit adds to a match, for the most recent visit; each visit
/// further back adds one less. With [`CURRENT`] it stays below the 12 that
/// starting a word earns a letter, so the two order matches that are equal,
/// or differ only in how far into the title they start, and never a better
/// match.
const RECENT: i32 = 6;
/// What being in the session on screen adds to a match.
const CURRENT: i32 = 4;
/// What a match on a name the row doesn't show gives up, so a title, which
/// it does show, wins a tie.
const UNSEEN: i32 = 2;
/// What a query word that is a whole name, not the start of one, adds.
const WHOLE_WORD: i32 = 6;
/// How many of the latest visits lead the list when nothing is typed.
const OPENING_RECENT: usize = 5;

/// The places that match `query`, best first, with the title letters each
/// matched. `places` are in the sidebar's order, which settles ties.
///
/// A place matches when the whole query matches its title, as everywhere in
/// the palette, or when each word of the query matches its title, starts
/// one of its names (its program, the state its badge shows) or, for half
/// as much, starts the name of the tab or session it's in. So `claude`
/// finds a pane running Claude Code whatever its title, `blocked` the panes
/// whose program waits for an answer, and `web logs` the logs tab of
/// session web.
///
/// A visit in Navigate Back's history and being in the session on screen
/// add a little to a match; the pane in focus gets neither. With nothing
/// typed the list opens on the latest visits, then the programs that want
/// attention, then everything in the sidebar's order: see [`opening`].
pub fn rank<'a>(query: &str, places: impl IntoIterator<Item = Option<&'a Place>>) -> Vec<(usize, Match)> {
    let query = query.trim();
    let places = places.into_iter().enumerate().filter_map(|(i, p)| Some((i, p?)));
    if query.is_empty() {
        let mut order: Vec<(usize, (u8, usize))> = places.map(|(i, p)| (i, opening(p))).collect();
        order.sort_by_key(|&(i, key)| (key, i));
        return order.into_iter().map(|(i, _)| (i, Match { score: 0, positions: Vec::new() })).collect();
    }
    let mut hits: Vec<(usize, i32, Match)> =
        places.filter_map(|(i, p)| matches(query, p).map(|m| (i, m.score + boost(p), m))).collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    hits.into_iter().map(|(i, _, m)| (i, m)).collect()
}

fn boost(p: &Place) -> i32 {
    if p.here {
        return 0;
    }
    let recent = p.recent.map_or(0, |r| (RECENT - r as i32).max(1));
    recent + if p.current { CURRENT } else { 0 }
}

/// Where a place stands when nothing is typed, lowest first: one of the
/// latest visits, nearest first; then a program that wants attention, by
/// how much (blocked, failed, working, done); then everything else, which
/// keeps the sidebar's order, the session on screen first. The pane in
/// focus stays in its place.
fn opening(p: &Place) -> (u8, usize) {
    if p.here {
        return (2, 0);
    }
    match (p.recent, p.state) {
        (Some(r), _) if r < OPENING_RECENT => (0, r),
        (_, Some(State::Blocked)) => (1, 0),
        (_, Some(State::Error)) => (1, 1),
        (_, Some(State::Working)) => (1, 2),
        (_, Some(State::Done)) => (1, 3),
        _ => (2, 0),
    }
}

/// How well `query` matches `p`, as [`rank`] describes, without the bonuses.
fn matches(query: &str, p: &Place) -> Option<Match> {
    let whole = fuzzy::score(query, &p.title);
    let mut each = Match { score: 0, positions: Vec::new() };
    for term in query.split_whitespace() {
        let named = p.names.iter().filter_map(|n| word_start(term, n)).max().map(|s| s - UNSEEN);
        let within = p.within.iter().filter_map(|n| word_start(term, n)).max().map(|s| s / 2 - UNSEEN);
        let other = named.max(within);
        match fuzzy::score(term, &p.title) {
            Some(m) if other.is_none_or(|s| m.score >= s) => {
                each.score += m.score;
                each.positions.extend(m.positions);
            }
            _ => each.score += other?,
        }
    }
    each.positions.sort_unstable();
    each.positions.dedup();
    Some(match whole {
        Some(w) if w.score >= each.score => w,
        _ => each,
    })
}

/// What `term` scores as the start of `name` or of one of its words, as a
/// fuzzy match there would, and a little more for a whole word.
fn word_start(term: &str, name: &str) -> Option<i32> {
    let term = term.to_lowercase();
    let length = term.chars().count();
    let name = name.to_lowercase();
    std::iter::once(name.as_str())
        .chain(name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()))
        .filter(|w| w.starts_with(&term))
        .filter_map(|w| {
            let m = fuzzy::score(&term, w)?;
            Some(m.score + if w.chars().count() == length { WHOLE_WORD } else { 0 })
        })
        .max()
}

/// The panes of `recent`, nearest first, each once.
fn recent_panes<'a>(recent: impl IntoIterator<Item = &'a crate::history::Location>) -> Vec<(&'a str, &'a str)> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    for l in recent {
        let place = (l.session.as_str(), l.pane.as_str());
        if !out.contains(&place) {
            out.push(place);
        }
    }
    out
}

/// What the program in a pane is called, and what finds it.
struct Pane {
    title: String,
    names: Vec<String>,
    /// The title names something in the pane rather than its shell.
    telling: bool,
}

/// A tab as the list sees it, from the view on screen or the sidebar's cache.
struct Tab<'a> {
    session: &'a str,
    session_name: &'a str,
    current: bool,
    active: bool,
    index: usize,
    id: &'a str,
    name: String,
    /// Its panes, with their custom labels.
    blocks: Vec<(&'a str, Option<String>)>,
    focused: Option<&'a str>,
    records: Vec<Record>,
    progress: Option<Progress>,
}

/// Go to Anything's rows: the current host first, then other observed hosts
/// in the sidebar's order.
pub fn items(ws: &Workspace, include_current_session: bool) -> Vec<Item> {
    let mut places = places(ws, include_current_session);
    if !include_current_session {
        favorites::decorate(ws, &mut places);
    }
    places.into_iter().map(item).collect()
}

fn item(p: Place) -> Item {
    let glyph = Glyph::Icon(match p.kind {
        Kind::Session => IconName::Layers2,
        Kind::Tab | Kind::Pane => IconName::AppWindow,
    });
    let mut row = Item::new(&p.title, p.action());
    if p.pin.as_ref().is_some_and(favorites::Pin::pinned) {
        row.heading = Some("Pinned");
        row.tail = Some("Pinned".into());
    }
    if p.host.is_some() {
        row.sub = Some(p.detail.clone());
    } else {
        row.detail = Some(p.detail.clone());
    }
    Item { glyph, current: p.here, place: Some(Box::new(p)), ..row }
}

#[cfg(feature = "terminal-bench")]
pub(crate) fn bench_row(item: &Item, ordinal: usize, selected: bool) {
    let Some(place) = item.place.as_ref().filter(|p| p.kind == Kind::Tab) else { return };
    let stale = item.sub.as_deref().is_some_and(|subtitle| {
        // Only classify the fixed notes immediately before the tab number.
        subtitle
            .rsplit(" · ")
            .nth(2)
            .is_some_and(|note| matches!(note, "Offline" | "Reconnecting…" | "Last seen" | "Not connected"))
    });
    crate::terminal_bench::anything(place.host.is_some(), ordinal, &item.title, stale, selected);
}

fn places(ws: &Workspace, include_current_session: bool) -> Vec<Place> {
    let mut out = Vec::new();
    if !matches!(ws.status(), crate::workspace::Link::Paused { .. }) && !ws.settings.is_host_paused(ws.endpoint()) {
        push_current_host(ws, include_current_session, &mut out);
    }
    for (host, snapshot, note) in ws.anything_hosts() {
        for s in &snapshot.sessions {
            let title = if s.label.is_empty() { "untitled" } else { &s.label };
            let tabs = snapshot.loaded_tabs(&s.id);
            let detail = tabs.map_or_else(|| "Session".to_owned(), |tabs| session_detail(tabs.len()));
            out.push(observed_place(&host.canonical, &host.name, &s.id, title, detail, note));
            for (index, tab) in tabs.into_iter().flatten().enumerate() {
                // The observer can confirm the session list before rereading its tabs.
                let tab_note = note.or_else(|| (!snapshot.badge_views.contains_key(&s.id)).then_some("Last seen"));
                let name = tab.name_after_handoff(index, &snapshot.activity, ws.settings.prefer_generated);
                let mut place = observed_place(
                    &host.canonical,
                    &host.name,
                    &s.id,
                    &name,
                    format!("Tab {} · {title}", index + 1),
                    tab_note,
                );
                place.kind = Kind::Tab;
                place.tab = Some(tab.id.clone());
                place.within.push(title.to_owned());
                out.push(place);
            }
        }
    }
    out
}

fn observed_place(host: &str, name: &str, session: &str, title: &str, detail: String, note: Option<&str>) -> Place {
    let detail = match note {
        Some(note) => format!("{name} · {note} · {detail}"),
        None => format!("{name} · {detail}"),
    };
    Place {
        pin: None,
        kind: Kind::Session,
        host: Some(host.to_owned()),
        session: session.to_owned(),
        tab: None,
        pane: None,
        title: title.to_owned(),
        detail,
        names: Vec::new(),
        // Keep the numbered suffix of a duplicate display name searchable, too.
        within: std::iter::once(name).chain(name.split_whitespace()).map(str::to_owned).collect(),
        current: false,
        here: false,
        recent: None,
        state: None,
        tile: None,
        records: Vec::new(),
        progress: None,
    }
}

fn push_current_host(ws: &Workspace, include_current_session: bool, out: &mut Vec<Place>) {
    if !ws.main_stage_requires_address() {
        return push_current_host_ordinary(ws, include_current_session, out);
    }
    push_presenter_host(ws, include_current_session, out);
}

fn push_presenter_host(ws: &Workspace, include_current_session: bool, out: &mut Vec<Place>) {
    let first = out.len();
    push_current_host_ordinary(ws, include_current_session, out);
    let focused = ws.main_focused_block();
    for place in out[first..].iter_mut().filter(|place| place.session == ws.shown_id()) {
        place.here = place.pane.is_some() && place.pane.as_deref() == focused;
    }
}

fn push_current_host_ordinary(ws: &Workspace, include_current_session: bool, out: &mut Vec<Place>) {
    let recent = recent_panes(ws.history.recent());
    let snapshot = ws.snapshot().raw();
    let focused = session::focused_block(snapshot);
    let active_tab = ws.stage_tab().and_then(|tab| tab.id());
    let here = ws.shown_id();
    let here_name = ws.session_label();
    if include_current_session {
        let tabs = session::windows(snapshot).count();
        out.push(session_place(ws, here, here_name.clone(), session_detail(tabs)));
    }
    for (i, w) in session::windows(snapshot).enumerate() {
        let Some(id) = w["window_id"].as_str() else { continue };
        let blocks = rex_core::view::Window::of(w)
            .blocks()
            .filter_map(|b| Some((b.id()?, session::block_label(b).map(str::to_owned))))
            .collect();
        let tab = Tab {
            session: here,
            session_name: &here_name,
            current: true,
            active: active_tab == Some(id),
            index: i,
            id,
            name: ws.window_name(w, i),
            blocks,
            focused: w["focused_block_id"].as_str(),
            records: ws.tab_activities(w),
            progress: ws.tab_progress(w),
        };
        push_tab(ws, out, tab, &recent, focused.as_deref());
    }
    for s in ws.sessions.entries.iter().filter(|s| s.id != here) {
        let name = ws.session_name(&s.id);
        let state = ws.sidebar_state.tabs_of(&s.id);
        let detail = match state {
            Some(SessionTabsState::Loaded { tabs, .. }) => session_detail(tabs.len()),
            Some(SessionTabsState::Unavailable(_)) => "Session · its tabs couldn't be read".to_owned(),
            Some(SessionTabsState::Loading) | None => "Session · reading its tabs…".to_owned(),
        };
        out.push(session_place(ws, &s.id, name.clone(), detail));
        let Some(SessionTabsState::Loaded { tabs, .. }) = state else { continue };
        for (i, t) in tabs.iter().enumerate() {
            let (records, progress) = ws.cached_tab_activity(&s.id, &t.id);
            let tab = Tab {
                session: &s.id,
                session_name: &name,
                current: false,
                active: false,
                index: i,
                id: &t.id,
                name: t.name_after_handoff(i, &ws.activity, ws.settings.prefer_generated),
                blocks: t.blocks.iter().map(|b| (b.as_str(), t.labels.get(b).cloned())).collect(),
                focused: t.focused_block_id.as_deref(),
                records,
                progress,
            };
            push_tab(ws, out, tab, &recent, None);
        }
    }
}

fn session_detail(tabs: usize) -> String {
    let unit = if tabs == 1 { "tab" } else { "tabs" };
    format!("Session · {tabs} {unit}")
}

fn session_place(ws: &Workspace, id: &str, title: String, detail: String) -> Place {
    let records: Vec<Record> = ws.session_activity(id).into_iter().collect();
    Place {
        pin: None,
        kind: Kind::Session,
        host: None,
        session: id.to_owned(),
        tab: None,
        pane: None,
        title,
        detail,
        names: Vec::new(),
        // Its badge stands for a program in one of its panes, whose own
        // row should come first for the same word.
        within: state_words(&records),
        current: id == ws.shown_id(),
        here: false,
        recent: None,
        state: None,
        tile: None,
        records,
        progress: None,
    }
}

/// The picker has one tile. If it skips the focused shell for a known
/// program, the resulting mark still belongs to the unfocused pane.
fn pick_tab_tile<'a>(
    blocks: &[&'a str],
    focused: Option<&'a str>,
    tab_active: bool,
    mut mark_for: impl FnMut(&str) -> Option<TabMark>,
) -> Tile {
    let focused = focused.filter(|id| blocks.contains(id));
    let mut order = focused.into_iter().chain(blocks.iter().copied().filter(|b| Some(*b) != focused));
    let lead = order.next();
    let lead_mark = lead.and_then(&mut mark_for);
    let (block, mark) = if matches!(lead_mark, Some(TabMark::Known(_) | TabMark::Block(_))) {
        (lead, lead_mark)
    } else {
        order
            .find_map(|block| match mark_for(block) {
                mark @ Some(TabMark::Known(_) | TabMark::Block(_)) => Some((Some(block), mark)),
                _ => None,
            })
            .unwrap_or((lead, lead_mark))
    };
    let pane_focused = focused.is_some() && block == focused;
    Tile { mark, focus: IconFocus { tab_active, pane_focused } }
}

/// A tab's row, and a row for each of its panes when it has several.
fn push_tab(ws: &Workspace, out: &mut Vec<Place>, tab: Tab, recent: &[(&str, &str)], focused: Option<&str>) {
    let show_icons = ws.settings.show_tab_icons > 0;
    let visited = |pane: &str| recent.iter().position(|&(s, p)| s == tab.session && p == pane);
    let panes: Vec<Pane> =
        tab.blocks.iter().enumerate().map(|(n, (b, label))| pane(ws, b, label.clone(), tab.current, n)).collect();
    let blocks: Vec<&str> = tab.blocks.iter().map(|(b, _)| *b).collect();
    let only = (blocks.len() == 1).then(|| blocks[0]);
    // A tab nobody named, holding one pane that runs something, goes by
    // what it runs: two rows called Tab 3 say nothing about which is which.
    let unnamed = tab.name == format!("Tab {}", tab.index + 1);
    let title = match &panes[..] {
        [p] if unnamed && p.telling => p.title.clone(),
        _ => tab.name.clone(),
    };
    let mut names = Vec::new();
    if only.is_some() {
        names.extend(panes[0].names.iter().cloned());
        names.push(panes[0].title.clone());
        names.extend(state_words(&tab.records));
    }
    out.push(Place {
        pin: None,
        kind: Kind::Tab,
        host: None,
        session: tab.session.to_owned(),
        tab: Some(tab.id.to_owned()),
        pane: only.map(str::to_owned),
        detail: if title == tab.name && unnamed {
            tab.session_name.to_owned()
        } else {
            format!("Tab {} · {}", tab.index + 1, tab.session_name)
        },
        title,
        names,
        within: vec![tab.session_name.to_owned()],
        current: tab.current,
        here: only.is_some() && only == focused,
        recent: only.and_then(visited),
        state: only.and(headline_state(&tab.records)),
        tile: show_icons.then(|| pick_tab_tile(&blocks, tab.focused, tab.active, |b| ws.pane_tab_mark(b))),
        records: tab.records.clone(),
        progress: tab.progress,
    });
    if only.is_some() {
        return;
    }
    for (b, p) in blocks.iter().zip(panes) {
        let records = ws.tab_records(&[b], None);
        let mut names = p.names;
        names.extend(state_words(&records));
        out.push(Place {
            pin: None,
            kind: Kind::Pane,
            host: None,
            session: tab.session.to_owned(),
            tab: Some(tab.id.to_owned()),
            pane: Some((*b).to_owned()),
            title: p.title,
            detail: format!("Pane in {} · {}", tab.name, tab.session_name),
            names,
            within: vec![tab.name.clone(), tab.session_name.to_owned()],
            current: tab.current,
            here: Some(*b) == focused,
            recent: visited(b),
            state: headline_state(&records),
            tile: show_icons.then(|| Tile {
                mark: ws.pane_tab_mark(b),
                focus: IconFocus { tab_active: tab.active, pane_focused: Some(*b) == tab.focused },
            }),
            progress: ws.blocks_progress(&[b], None),
            records,
        });
    }
}

/// The most urgent state among `records`.
fn headline_state(records: &[Record]) -> Option<State> {
    records.iter().map(|r| r.state).max()
}

/// The words that find a program by its state: `blocked`, `working`, and
/// what its tab says, such as "Needs approval".
fn state_words(records: &[Record]) -> Vec<String> {
    let mut words = Vec::new();
    for r in records {
        words.push(r.state.heading().to_owned());
        if r.state == State::Error {
            words.push("failed".to_owned());
        }
        words.extend(r.word().map(str::to_owned));
    }
    words
}

/// A pane's name: the label the user gave it, its terminal's title, the
/// name of the program running in it, or its shell's. The names it's also
/// found by are its program's, as `rex_core::program` and the status it
/// reports name it, and the command in front.
fn pane(ws: &Workspace, block: &str, label: Option<String>, current: bool, index: usize) -> Pane {
    let presentation = ws.block_presentation(block);
    if presentation.view != rex_core::block_view::View::Terminal {
        return Pane { title: presentation.title, names: Vec::new(), telling: true };
    }
    let t = ws.activity.terminals.get(block);
    let program = t.and_then(|t| t.program());
    let reported = t.and_then(|t| t.reported()).map(str::to_owned);
    let front = t.map(|t| t.front.as_slice()).unwrap_or_default();
    // The front lists the foreground process first and the terminal's own
    // program last, so two or more means something runs over the shell.
    let running = (front.len() > 1).then(|| process_name(&front[0]));
    let shell = front.last().map(process_name);
    let headline = ws.activity.headline(block);
    let title = current.then(|| ws.terminals.get(block).and_then(|t| t.pane.title())).flatten();
    let mut names: Vec<String> = Vec::new();
    if let Some(p) = program {
        names.push(p.name().to_owned());
        names.push(p.key().to_owned());
    }
    names.extend(reported.clone());
    names.extend(running.clone());
    names.extend(headline.and_then(|r| r.app.clone()));
    names.extend(headline.and_then(|r| r.title.clone()));
    names.dedup();
    let telling = label.is_some() || program.is_some() || reported.is_some() || running.is_some();
    let title = label
        .or(title)
        .or_else(|| program.map(|p| p.name().to_owned()))
        .or(reported)
        .or(running)
        .or(shell)
        .unwrap_or_else(|| format!("Pane {}", index + 1));
    Pane { title, names, telling }
}

impl Workspace {
    /// Asks for the tabs of the sessions this window hasn't read, or
    /// couldn't, so Go to Anything lists them once they arrive.
    pub fn read_unlisted_sessions(&mut self) {
        let ids: Vec<String> = self
            .sessions
            .entries
            .iter()
            .map(|s| s.id.clone())
            .filter(|id| *id != self.shown_id())
            .filter(|id| matches!(self.sidebar_state.tabs_of(id), None | Some(SessionTabsState::Unavailable(_))))
            .collect();
        for id in ids {
            self.sidebar_state.prepare_retry(&id);
            self.request_session_view(&id, u64::MAX);
        }
    }

    /// Shows a tab or pane of any session on this server.
    pub fn go_to_place(&mut self, session: String, aim: Aim, cx: &mut Context<Self>) {
        match aim {
            Aim::Tab(tab) => self.go_to_anything_tab(session, tab, cx),
            Aim::Pane(block) if session == self.shown_id() => self.command(Command::FocusBlock(block), cx),
            pane => self.switch_to_place(session, Some(pane)),
        }
    }
}

/// What a row draws with, from the settings that style tabs.
pub struct Look {
    icons: TabIconStyle,
    /// Each program in a tab gets its own figure, as on tab rows.
    pub each: bool,
    pub moving: bool,
    pub now: Instant,
    pub show_artwork: bool,
}

impl Look {
    pub fn of(ws: &Workspace, now: Instant) -> Self {
        Self {
            icons: ws.tab_icon_style(),
            each: ws.settings.show_each_process_in_tabs,
            moving: ws.motion != crate::motion::Style::Off,
            now,
            show_artwork: true,
        }
    }
}

/// The row's left edge: its tab's mark, or the session glyph.
pub fn lead(p: &Place, plain_ink: Hsla, theme: &Theme, look: &Look) -> AnyElement {
    if let Some(tile) = &p.tile {
        return crate::toolbar::tab_icon(theme, tile.mark.as_ref(), tile.focus, look.icons, look.show_artwork)
            .into_any_element();
    }
    let name = match p.kind {
        Kind::Session => IconName::Layers2,
        Kind::Tab | Kind::Pane => IconName::AppWindow,
    };
    div()
        .w(px(TAB_ICON))
        .flex_shrink_0()
        .flex()
        .justify_center()
        .child(icon(name).text_color(plain_ink))
        .into_any_element()
}

/// The row's right edge: what its tab would say about its programs, the
/// word and then the badges.
pub fn trail(p: &Place, lit: bool, theme: &Theme, look: &Look) -> Option<AnyElement> {
    let first = p.records.first()?;
    let soft =
        if lit { theme.on_accent().opacity(if theme.high_contrast { 1.0 } else { 0.85 }) } else { color(theme.muted) };
    let word = crate::toolbar::pill_word(first, p.progress);
    let badges = p.records.iter().map(|r| {
        let badge = match p.badge_progress(r, look.each) {
            Some(g) => crate::chrome::progress_pie(f32::from(g.percent) / 100.0, color(theme.accent)),
            None => crate::chrome::activity_badge(r, look.now, theme, look.moving),
        };
        // Keep the badges legible against the selected row's accent fill.
        div()
            .size(px(18.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .when(lit, |d| d.bg(alpha(theme.raised, 0.9)))
            .child(badge)
    });
    Some(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.0))
            .children(word.map(|w| div().text_size(px(12.0)).text_color(soft).child(w)))
            .children(badges)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_core::program::Process;

    fn place(kind: Kind, session: &str, title: &str) -> Place {
        Place {
            pin: None,
            kind,
            host: None,
            session: session.to_owned(),
            tab: (kind != Kind::Session).then(|| format!("{session}/{title}")),
            pane: (kind != Kind::Session).then(|| format!("{session}/{title}/p")),
            title: title.to_owned(),
            detail: String::new(),
            names: Vec::new(),
            within: vec![session.to_owned()],
            current: false,
            here: false,
            recent: None,
            state: None,
            tile: None,
            records: Vec::new(),
            progress: None,
        }
    }

    fn tab(session: &str, title: &str) -> Place {
        place(Kind::Tab, session, title)
    }

    fn named(mut p: Place, names: &[&str]) -> Place {
        p.names = names.iter().map(|n| (*n).to_owned()).collect();
        p
    }

    fn in_state(mut p: Place, state: State) -> Place {
        p.state = Some(state);
        p.names.extend(state_words(&[Record {
            state,
            kind: None,
            progress: None,
            app: None,
            reported_app: None,
            title: None,
            msg: None,
            owner: None,
            since: None,
            at: None,
            transition: None,
            inferred: false,
            inferred_from: None,
        }]));
        p
    }

    fn titles(query: &str, places: &[Place]) -> Vec<String> {
        rank(query, places.iter().map(Some)).into_iter().map(|(i, _)| places[i].title.clone()).collect()
    }

    #[::core::prelude::v1::test]
    fn the_highlighted_tab_keeps_its_marks_real_pane_and_tab_focus() {
        use crate::{settings::TabIconColor, toolbar::icon_tinted};
        use rex_core::program::Program;

        use crate::shell_roles::ShellRole;

        let blocks = ["shell", "lua"];
        let role = TabMark::Shell(ShellRole::Manual);
        let mark = |block: &str| Some(if block == "lua" { TabMark::Known(Program::Lua) } else { role.clone() });
        let only_shell = pick_tab_tile(&["shell"], Some("shell"), false, mark);
        assert_eq!(only_shell.mark, Some(role.clone()));
        assert_eq!(only_shell.focus, IconFocus { tab_active: false, pane_focused: true });
        let preferred = pick_tab_tile(&blocks, Some("shell"), false, mark);
        assert_eq!(preferred.mark, Some(TabMark::Known(Program::Lua)));
        assert_eq!(preferred.focus, IconFocus::default());
        let focused = pick_tab_tile(&blocks, Some("lua"), false, mark);
        assert_eq!(focused.focus, IconFocus { tab_active: false, pane_focused: true });
        let active = pick_tab_tile(&blocks, Some("shell"), true, mark);
        assert_eq!(active.focus, IconFocus { tab_active: true, pane_focused: false });
        let unknown = pick_tab_tile(&["shell"], Some("lua"), false, mark);
        assert!(!unknown.focus.pane_focused);

        let mut background = named(tab("lab", "Examples"), &["Lua"]);
        background.current = true;
        background.tile = Some(preferred);
        let places = [tab("lab", "Notes"), background];
        let (highlighted, _) = rank("Lua", places.iter().map(Some))[0];
        assert_eq!(highlighted, 1);
        let tile = places[highlighted].tile.as_ref().unwrap();
        for (mode, expected) in [
            (TabIconColor::Always, true),
            (TabIconColor::ActiveOnly, false),
            (TabIconColor::ActivePanes, false),
            (TabIconColor::Never, false),
        ] {
            let allowed = icon_tinted(mode, tile.focus.tab_active, tile.focus.pane_focused);
            assert_eq!(allowed, expected);
        }
    }

    #[::core::prelude::v1::test]
    fn a_program_is_found_by_its_name_whatever_its_title() {
        let places = [
            named(tab("api", "Tab 1"), &["Claude Code", "claude-code"]),
            named(tab("api", "Tab 2"), &["Pi", "pi"]),
            named(tab("web", "build"), &["cargo"]),
            tab("web", "pipeline"),
            tab("web", "notes"),
        ];
        assert_eq!(titles("claude", &places), ["Tab 1"]);
        assert_eq!(titles("cargo", &places), ["build"]);
        // The whole word ranks above a title it only starts.
        assert_eq!(titles("pi", &places), ["Tab 2", "pipeline"]);
        // A name is found from the start of one of its words, never from
        // letters scattered through it.
        assert_eq!(titles("code", &places), ["Tab 1"]);
        assert!(titles("lude", &places).is_empty());
    }

    #[::core::prelude::v1::test]
    fn a_state_word_finds_the_programs_in_that_state() {
        let places = [
            in_state(named(tab("api", "Tab 1"), &["Claude Code"]), State::Blocked),
            in_state(tab("api", "deploy"), State::Working),
            in_state(tab("web", "tests"), State::Error),
            tab("web", "blog"),
        ];
        assert_eq!(titles("blocked", &places), ["Tab 1"]);
        assert_eq!(titles("working", &places), ["deploy"]);
        assert_eq!(titles("failed", &places), ["tests"]);
        // Words of the query each find something: the program and its state.
        assert_eq!(titles("claude blocked", &places), ["Tab 1"]);
        assert!(titles("claude working", &places).is_empty());
        // A title still wins on its own letters.
        assert_eq!(titles("blo", &places)[0], "blog");
    }

    #[::core::prelude::v1::test]
    fn a_session_name_narrows_to_its_tabs_and_ranks_below_a_title() {
        let places = [
            place(Kind::Session, "web", "web"),
            tab("api", "logs"),
            tab("web", "logs"),
            tab("web", "server"),
            tab("api", "webhooks"),
        ];
        assert_eq!(titles("web logs", &places), ["logs"]);
        let (i, _) = rank("web logs", places.iter().map(Some))[0];
        assert_eq!(places[i].session, "web");
        // The session's own row, then the title that starts with it, then
        // what is only in it.
        assert_eq!(titles("web", &places), ["web", "webhooks", "logs", "server"]);
    }

    #[::core::prelude::v1::test]
    fn equal_matches_rank_the_latest_visits_then_the_session_on_screen() {
        let mut here = tab("api", "logs");
        here.current = true;
        let mut visited = tab("ops", "logs");
        visited.recent = Some(1);
        let mut latest = tab("db", "logs");
        latest.recent = Some(0);
        let elsewhere = tab("web", "logs");
        let places = [elsewhere, here, visited, latest];
        let sessions = |q: &str| -> Vec<String> {
            rank(q, places.iter().map(Some)).into_iter().map(|(i, _)| places[i].session.clone()).collect()
        };
        assert_eq!(sessions("logs"), ["db", "ops", "api", "web"]);

        // A better match elsewhere still wins.
        let places = [tab("web", "logs"), {
            let mut p = tab("api", "blogs");
            p.current = true;
            p.recent = Some(0);
            p
        }];
        assert_eq!(titles("logs", &places), ["logs", "blogs"]);
    }

    #[::core::prelude::v1::test]
    fn nothing_typed_opens_on_visits_then_what_wants_attention_then_the_sidebar_order() {
        let mut places = vec![
            tab("api", "here"),
            tab("api", "server"),
            in_state(tab("api", "deploy"), State::Working),
            tab("web", "logs"),
            in_state(tab("web", "agent"), State::Blocked),
            in_state(tab("web", "tests"), State::Done),
            in_state(tab("ops", "migrate"), State::Error),
            tab("ops", "shell"),
        ];
        places[0].here = true;
        places[0].recent = Some(1);
        places[3].recent = Some(0);
        places[7].recent = Some(2);
        assert_eq!(
            titles("", &places),
            ["logs", "shell", "agent", "migrate", "deploy", "tests", "here", "server"],
            "the pane in focus keeps its place even though it was visited"
        );
        // Only the latest few visits lead.
        places[7].recent = Some(OPENING_RECENT);
        assert_eq!(titles("", &places)[1], "agent");
    }

    #[::core::prelude::v1::test]
    fn each_row_aims_at_what_it_names() {
        let p = place(Kind::Pane, "s", "p");
        assert_eq!(p.action(), Action::Go("s".into(), Aim::Pane("s/p/p".into())));
        assert_eq!(tab("s", "t").action(), Action::Go("s".into(), Aim::Tab("s/t".into())));
        assert_eq!(place(Kind::Session, "s", "s").action(), Action::Switch("s".into()));
        assert_eq!(
            Aim::Pane("b".into()).focus("s"),
            ("session.focus_block", json!({"session_id": "s", "block_id": "b"}))
        );
    }

    #[::core::prelude::v1::test]
    fn visits_count_once_each_nearest_first() {
        use crate::history::Location;
        let visits = [Location::new("s", "t1", "a"), Location::new("s", "t2", "b"), Location::new("s", "t1", "a")];
        assert_eq!(recent_panes(&visits), [("s", "a"), ("s", "b")]);
    }

    #[::core::prelude::v1::test]
    fn a_process_goes_by_its_script_then_the_name_it_was_started_by() {
        let p = |name: &str, argv0: Option<&str>, script: Option<&str>| Process {
            pid: 1,
            name: name.into(),
            argv0: argv0.map(str::to_owned),
            script: script.map(str::to_owned),
            invoked_path: None,
        };
        assert_eq!(process_name(&p("2.1.331", Some("claude"), None)), "claude");
        assert_eq!(process_name(&p("node", Some("node"), Some("/srv/app/server.js"))), "server.js");
        assert_eq!(process_name(&p("zsh", Some("-zsh"), None)), "zsh");
        assert_eq!(process_name(&p("htop", None, None)), "htop");
    }

    /// Fifty sessions of eight tabs, two of them split in two: 50 session
    /// rows, 400 tab rows and 200 pane rows.
    fn many() -> Vec<Place> {
        let programs = [&["Claude Code", "claude-code"][..], &["Pi", "pi"], &["cargo"], &["vim"], &[]];
        let mut places = Vec::new();
        for s in 0..50 {
            let session = format!("project-{s}");
            places.push(place(Kind::Session, &session, &session));
            for t in 0..8 {
                let name = ["server", "logs", "build", "agent", "notes", "tests", "deploy", "shell"][t];
                let mut p = named(tab(&session, name), programs[(s + t) % programs.len()]);
                if t == 3 {
                    p = in_state(p, State::Blocked);
                }
                places.push(p);
                if t < 2 {
                    for pane in ["left", "right"] {
                        let mut p = named(place(Kind::Pane, &session, &format!("{name} {pane}")), &["zsh"]);
                        p.within = vec![name.to_owned(), session.clone()];
                        places.push(p);
                    }
                }
            }
        }
        places
    }

    #[::core::prelude::v1::test]
    fn ranking_hundreds_of_rows_stays_instant() {
        use rustix::time::{ClockId, clock_gettime};
        use std::time::Duration;

        let places = many();
        assert_eq!(places.len(), 650);
        let queries = ["", "c", "claude", "logs", "project-42 build", "blocked", "zzz", "pi", "srv"];
        // Parallel tests can preempt this thread on a shared runner. Count
        // the time spent ranking, not the time spent waiting to run.
        let started = clock_gettime(ClockId::ThreadCPUTime);
        let rounds = 20;
        for _ in 0..rounds {
            for q in queries {
                std::hint::black_box(rank(q, places.iter().map(Some)));
            }
        }
        let elapsed = Duration::try_from(clock_gettime(ClockId::ThreadCPUTime).checked_sub(started).unwrap()).unwrap();
        let each = elapsed / (rounds * queries.len() as u32);
        eprintln!("ranking {} rows: {each:?} CPU time a query", places.len());
        assert!(each.as_millis() < 16, "{each:?} a query");
        assert_eq!(titles("project-42 build", &places), ["build"]);
    }
}
