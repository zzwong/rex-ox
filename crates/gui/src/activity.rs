//! What programs in the terminals say they're doing, from OSC 7501 reports
//! that Rex keeps as records per terminal, in every session on the server.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::{Duration, Instant, SystemTime},
};

use rex_core::{
    program::{self, Owner, Process, Program, Report, status::Status},
    session::shell_cwd as session_cwd,
};
use serde_json::Value;

use crate::{attention::TabFlags, settings::Settings};

pub use rex_core::program::status::State;

/// Whether a record the server took away belonged to a program that ended:
/// a shell's foreground job leaving, or a tab's own command exiting. `clear`,
/// `reset`, `prompt` and `evicted` are the server tidying up, not a program
/// finishing.
fn ends(reason: &str) -> bool {
    matches!(reason, "foreground" | "child_exited")
}

fn removed_ids(payload: &Value) -> impl Iterator<Item = &str> {
    payload["ids"].as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn removes_root(payload: &Value) -> bool {
    removed_ids(payload).any(str::is_empty)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub state: State,
    pub kind: Option<String>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    /// Keep the reported ID so a tree can resolve inheritance from current ancestors.
    pub(crate) reported_app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
    /// The foreground process when the report arrived.
    pub owner: Option<Owner>,
    /// When the program entered this state, as far as anyone here knows:
    /// the server's time of the report, kept while later reports only move
    /// the progress or the message.
    pub since: Option<SystemTime>,
    /// When the server took the report this record holds, by its clock.
    pub at: Option<SystemTime>,
    /// A state or owner change witnessed here, not just the time of a hydration sample.
    pub(crate) transition: Option<SystemTime>,
    /// Made here from the program leaving rather than reported, so a
    /// `program_status` read never lists it and can't take it away.
    pub inferred: bool,
    /// The root report that ended, shared by windows that infer the same finish.
    pub(crate) inferred_from: Option<SystemTime>,
}

impl Record {
    fn parse(v: &Value) -> Self {
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let at = v["updated_at"].as_str().and_then(parse_rfc3339);
        let Status { state, progress } = Status::parse(v);
        Self {
            state,
            kind: text("kind"),
            progress,
            app: text("effective_app").or_else(|| text("app")),
            reported_app: text("app"),
            title: text("title"),
            msg: text("msg"),
            owner: Owner::parse(&v["owner"]),
            since: at.or_else(|| Some(SystemTime::now())),
            at,
            transition: None,
            inferred: false,
            inferred_from: None,
        }
    }

    /// The finish made here when a working or blocked program leaves: the
    /// server drops its record rather than writing a done one. The program's
    /// name stays, so a row can say what ended; its message goes, since a
    /// blocked one asked a question and a working one described work that
    /// stopped. The mark says the program ended, not that it succeeded.
    fn ended(self) -> Option<Self> {
        if !matches!(self.state, State::Working | State::Blocked) {
            return None;
        }
        let now = SystemTime::now();
        Some(Self {
            state: State::Done,
            kind: None,
            progress: None,
            msg: None,
            since: Some(now),
            at: Some(now),
            transition: Some(now),
            inferred: true,
            inferred_from: self.at,
            ..self
        })
    }

    /// Takes the start of the state from the record this one replaces, when
    /// the state hasn't changed between them.
    fn continuing(mut self, before: Option<&Record>) -> Self {
        if let Some(b) = before {
            let same_owner = b.owner.as_ref().zip(self.owner.as_ref()).is_none_or(|(a, b)| a == b);
            if b.state == self.state && same_owner && !b.inferred {
                self.since = match (b.since, self.since) {
                    (Some(a), Some(c)) => Some(a.min(c)),
                    (a, c) => a.or(c),
                };
                self.transition = b.transition;
            } else {
                self.transition = self.since;
            }
        }
        self
    }

    pub(crate) fn is_outcome(&self) -> bool {
        self.state.is_outcome()
    }

    pub(crate) fn is_unseen(&self, seen: Option<SystemTime>) -> bool {
        Self::is_unseen_at(self.at, seen)
    }

    pub(crate) fn is_unseen_at(at: Option<SystemTime>, seen: Option<SystemTime>) -> bool {
        match (seen, at) {
            (None, _) => true,
            (Some(seen), Some(at)) => at > seen,
            (Some(_), None) => false,
        }
    }

    /// A few words for a tab: what a waiting program waits for, or how a
    /// finished one ended.
    pub fn word(&self) -> Option<&'static str> {
        match self.state {
            State::Blocked => Some(match self.kind.as_deref() {
                Some("permission") => "Needs approval",
                Some("question") => "Question",
                Some("auth") => "Needs sign-in",
                _ => "Needs input",
            }),
            State::Error => Some("Failed"),
            State::Done => Some("Done"),
            State::Working | State::Idle => None,
        }
    }

    /// What a blocked program is waiting for in the Activity list.
    pub fn waiting_reason(&self) -> &'static str {
        match self.kind.as_deref() {
            Some("permission") => "Waiting for permission",
            Some("question") => "Waiting for an answer",
            Some("auth") => "Waiting for sign-in",
            _ => "Waiting for input",
        }
    }

    /// The program's name for a list row.
    pub fn name(&self) -> &str {
        self.app
            .as_deref()
            .or(self.title.as_deref())
            .or_else(|| self.owner.as_ref().map(|o| o.name.as_str()))
            .unwrap_or("Program")
    }

    /// One line for a toast or a notification.
    pub fn summary(&self) -> String {
        let who = self.app.clone().or_else(|| self.title.clone()).unwrap_or_else(|| "A program".into());
        let what = match self.state {
            State::Done => "finished",
            State::Error => "failed",
            State::Blocked => match self.kind.as_deref() {
                Some("permission") => "wants permission",
                Some("auth") => "needs a password",
                _ => "is waiting for you",
            },
            State::Working => "is working",
            State::Idle => "is idle",
        };
        match &self.msg {
            Some(m) => format!("{who} {what}: {m}"),
            None => format!("{who} {what}"),
        }
    }
}

/// An icon that can replace the tab's default terminal prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabMark {
    Block(rex_core::block_view::View),
    Known(Program),
    Shell(crate::shell_roles::ShellRole),
}

/// A process's own name: the script an interpreter runs, else the name it was
/// started by, which for a versioned install such as Claude Code's is the
/// command rather than the version its executable is named for. It is what a
/// pane's header and its tab's hover card call the pane.
pub(crate) fn process_name(p: &Process) -> String {
    let base = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    p.script
        .as_deref()
        .map(base)
        .or_else(|| p.argv0.as_deref().map(|a| base(a.trim_start_matches('-'))))
        .unwrap_or_else(|| p.name.clone())
}

/// Title identity is independent of status attribution: status can keep a
/// shell directory across events, but a new job must never inherit it here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TitleProcess {
    pub owner: Owner,
    pub name: String,
    pub shell: bool,
    pub cwd: Option<String>,
    pub raw_cwd: Option<String>,
}

impl TitleProcess {
    fn parse(sample: &Value) -> Option<Self> {
        let foreground = &sample["foreground"];
        let shells = sample.get("child").into_iter().chain(sample["ancestors"].as_array().into_iter().flatten());
        let shell = shells.filter_map(|v| Some((v, Process::parse(v)?))).find(|(_, p)| interactive_shell(p));
        let process = Process::parse(foreground).or_else(|| {
            let (_, shell) = shell.as_ref()?;
            // A live child alone doesn't establish what owns the foreground.
            (foreground["pid"].as_u64() == Some(shell.pid) && foreground["name"].is_null()).then(|| shell.clone())
        })?;
        if process.name.rsplit('/').next() == Some("login") {
            return None;
        }
        let cwd = |v: &Value| v["cwd"].as_str().and_then(clean_title_text);
        let raw_cwd = foreground["cwd"]
            .as_str()
            .or_else(|| shell.as_ref().and_then(|(v, _)| v["cwd"].as_str()))
            .filter(|s| s.len() <= 4096 && s.starts_with('/') && !s.chars().any(char::is_control))
            .map(str::to_owned);
        Some(Self {
            name: clean_title_text(&process_name(&process)).or_else(|| clean_title_text(&process.name))?,
            shell: interactive_shell(&process),
            cwd: cwd(foreground).or_else(|| shell.and_then(|(shell, _)| cwd(shell))),
            raw_cwd,
            owner: Owner { pid: process.pid, name: process.name },
        })
    }
}

pub(crate) fn shell_name(name: &str) -> bool {
    matches!(name, "sh" | "bash" | "dash" | "ash" | "zsh" | "ksh" | "mksh" | "fish" | "csh" | "tcsh" | "nu")
}

fn interactive_shell(process: &Process) -> bool {
    process.script.is_none() && process.name.rsplit('/').next().is_some_and(shell_name)
}

pub(crate) fn clean_title_text(text: &str) -> Option<String> {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OscTitle {
    pub text: String,
    pub owner: Option<Owner>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TerminalTitles {
    pub process: Option<TitleProcess>,
    pub process_sampled: bool,
    pub home: Option<String>,
    /// None means no control sample yet; an empty sample is a reset.
    pub control: Option<OscTitle>,
    pub mirror: Option<String>,
    process_order: Option<ProcessOrder>,
    title_seq: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessOrder {
    through: u64,
    unsequenced_event: bool,
}

impl TerminalTitles {
    fn update_process(&mut self, sample: &Value, seq: u64, event: bool) -> bool {
        let newer = self.process_order.is_none_or(|last| match (seq, event) {
            (0, true) => true,
            (0, false) => last.through == 0 && !last.unsequenced_event,
            (_, true) => seq > last.through,
            // A reply at the watermark cannot include an unsequenced event after it.
            (_, false) => seq > last.through || (seq == last.through && !last.unsequenced_event),
        });
        if !event
            && (newer || self.home.is_none())
            && let Some(home) = sample["home"].as_str()
        {
            self.home = clean_title_text(home);
        }
        let reports_process = sample.get("foreground").is_some()
            || sample.get("child").is_some_and(|child| child.is_object() || child.is_null())
            || sample.get("last_exit").is_some();
        if newer && reports_process {
            self.process = TitleProcess::parse(sample);
            self.process_sampled = true;
            let through = self.process_order.map_or(seq, |last| last.through.max(seq));
            self.process_order = Some(ProcessOrder { through, unsequenced_event: seq == 0 && event });
            return true;
        }
        false
    }

    fn update_title(&mut self, sample: &Value, seq: u64, event: bool) {
        if let Some(title) = sample["title"].as_str()
            && title_sample_is_new(self.title_seq, seq, event)
        {
            let text = clean_title_text(title).unwrap_or_default();
            let owner = (!text.is_empty()).then(|| Owner::parse(&sample["owner"])).flatten();
            self.control = Some(OscTitle { text, owner });
            self.title_seq = Some(seq);
        }
    }

    pub(crate) fn rebase(&mut self) {
        self.process_order = None;
        self.title_seq = None;
    }
}

fn title_sample_is_new(previous: Option<u64>, seq: u64, event: bool) -> bool {
    // A reply includes the events through its sequence. For unsequenced
    // messages, prefer events once seen rather than an overlapping read.
    previous.is_none_or(|previous| seq > previous || (event && seq == 0) || (!event && seq == previous && seq != 0))
}

/// A read's issue time orders it against activity accepted by another client.
pub struct StatusSample {
    pub value: Value,
    pub seq: u64,
    pub requested_at: Instant,
}

#[derive(Clone, Debug, PartialEq)]
struct SampledRoot {
    report: Record,
    through: u64,
}

/// A terminal's records by ID; the root record's ID is empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Terminal {
    pub session: String,
    pub records: BTreeMap<String, Record>,
    /// Events have arrived for it, which are newer than any list read
    /// before them.
    pub live: bool,
    pub(crate) status_at: Option<Instant>,
    /// A complete status sample can retire records, unlike a single report event.
    pub(crate) status_sampled: Option<Instant>,
    pub(crate) status_removed: BTreeMap<String, Instant>,
    status_sample_seq: Option<u64>,
    status_events: BTreeMap<String, (u64, Instant)>,
    root_before_sample: Option<SampledRoot>,
    /// The foreground process, then the processes between it and the
    /// terminal's program.
    pub front: Vec<Process>,
    /// The directory the shell is in, as the last process read or event
    /// said, and the home directory to write paths against.
    pub cwd: Option<String>,
    pub home: Option<String>,
    pub titles: TerminalTitles,
}

impl Terminal {
    /// The record that says most about the terminal: the most urgent
    /// state, and for a tie the first by ID, which puts parents first.
    pub fn headline(&self) -> Option<&Record> {
        self.headline_where(|_| true)
    }

    pub fn headline_where(&self, keep: impl Fn(&Record) -> bool) -> Option<&Record> {
        self.records
            .values()
            .filter(|r| r.state != State::Idle && keep(r))
            .max_by(|a, b| a.state.cmp(&b.state).then(std::cmp::Ordering::Greater))
    }

    /// The known program running in the terminal, by `program::identify`.
    pub fn program(&self) -> Option<Program> {
        program::identify(&self.front, self.reports())
    }

    fn tab_mark(&self) -> Option<TabMark> {
        self.program().map(TabMark::Known).or_else(|| crate::shell_roles::identify(&self.front).map(TabMark::Shell))
    }

    /// What a program in front reported itself as, by `program::reported`.
    pub fn reported(&self) -> Option<&str> {
        program::reported(&self.front, self.reports())
    }

    /// When the newest finish or failure it holds was reported: what
    /// seeing the terminal now covers.
    pub fn newest_outcome(&self) -> Option<SystemTime> {
        self.outcomes().filter_map(|r| r.at).max()
    }

    /// The most urgent finish or failure reported after `seen`, the time of
    /// the newest one already seen, and for a tie the first by ID. One the
    /// server gave no time for is unseen only while nothing here has been.
    #[cfg(test)]
    pub fn unseen(&self, seen: Option<SystemTime>) -> Option<&Record> {
        self.unseen_where(seen, |_| true)
    }

    pub fn unseen_where(&self, seen: Option<SystemTime>, keep: impl Fn(&Record) -> bool) -> Option<&Record> {
        self.unseen_outcomes(seen)
            .filter(|r| keep(r))
            .max_by(|a, b| a.state.cmp(&b.state).then(std::cmp::Ordering::Greater))
    }

    fn outcomes(&self) -> impl Iterator<Item = &Record> {
        self.records.values().filter(|r| r.is_outcome())
    }

    pub fn unseen_outcomes(&self, seen: Option<SystemTime>) -> impl Iterator<Item = &Record> {
        self.outcomes().filter(move |r| r.is_unseen(seen))
    }

    fn reports(&self) -> impl Iterator<Item = Report<'_>> {
        self.records.values().filter_map(|r| Some(Report { app: r.app.as_deref()?, owner: r.owner.as_ref() }))
    }
}

/// A change worth telling the user about: a terminal's headline moved to a
/// state that wants attention.
#[derive(Clone, Debug, PartialEq)]
pub struct Arrival {
    pub block: String,
    pub record: Record,
}

/// What a session not on screen leads with in the palette: the most urgent
/// of its terminals' live states (working, blocked) and the finish or failure
/// it had while unseen, ranked blocked > error > working > done. A program
/// waiting for the user comes first, then one that failed, then one still
/// going; a finish shows only when nothing else does. On a tie the first one
/// wins.
pub fn aggregate<'r>(live: impl IntoIterator<Item = &'r Record>, outcome: Option<&'r Record>) -> Option<&'r Record> {
    live.into_iter()
        .filter(|r| matches!(r.state, State::Working | State::Blocked))
        .chain(outcome.filter(|r| matches!(r.state, State::Done | State::Error)))
        .max_by(|a, b| a.state.cmp(&b.state).then(std::cmp::Ordering::Greater))
}

/// How far along the work in a tab is, as its mark and its tooltip say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// From 0 to 100.
    pub percent: u8,
    /// The program that reported it is waiting for the user, so the tab's
    /// mark says that instead and the figure only accompanies it.
    pub blocked: bool,
}

/// The one activity or unread mark a tab shows, apart from its mute indicator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabStatusMark {
    Blocked { percent: Option<u8> },
    Error,
    Progress(u8),
    Working,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TabStatus {
    pub mark: Option<TabStatusMark>,
    pub muted: bool,
    /// A blocked program's message, when it gave one.
    pub message: Option<String>,
}

impl From<TabFlags> for TabStatus {
    fn from(flags: TabFlags) -> Self {
        Self { mark: flags.unread.then_some(TabStatusMark::Done), muted: flags.muted, message: None }
    }
}

/// One mark per tab: blocked > error > progress > working > done/unread.
/// Muting affects alerts, not this ordering.
fn select_tab_status<'r>(records: impl IntoIterator<Item = &'r Record>, flags: TabFlags) -> TabStatus {
    use TabStatusMark as Mark;
    let mut message = None;
    let (state, percent) = strongest_progress(records.into_iter().inspect(|&r| {
        if r.state == State::Blocked && message.is_none() {
            message = r.msg.as_deref().map(str::trim).filter(|s| !s.is_empty());
        }
    }));
    let mark = match state {
        State::Blocked => Some(Mark::Blocked { percent }),
        State::Error => Some(Mark::Error),
        State::Working => Some(percent.map_or(Mark::Working, Mark::Progress)),
        State::Done => Some(Mark::Done),
        State::Idle => return flags.into(),
    };
    TabStatus { mark, muted: flags.muted, message: message.map(str::to_owned) }
}

/// What a session's row in the picker, the session chip and the Activity
/// button say about a set of tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SummaryMark {
    Blocked,
    /// A finished or unread tab.
    Done,
    /// The only unseen mark is a failure.
    Failed,
}

/// The summary a set of tabs produces, from the marks [`select_tab_status`]
/// gives them. Work and progress alone leave it plain, and a muted tab
/// raises nothing, as its programs take no part in its session's status.
/// A blocked program needs input even if another tab has finished.
pub(crate) fn summary_mark(tabs: impl IntoIterator<Item = TabStatus>) -> Option<SummaryMark> {
    let mut result = None;
    for tab in tabs {
        match tab.mark.filter(|_| !tab.muted) {
            Some(TabStatusMark::Blocked { .. }) => return Some(SummaryMark::Blocked),
            Some(TabStatusMark::Done) => result = Some(SummaryMark::Done),
            Some(TabStatusMark::Error) => result = result.or(Some(SummaryMark::Failed)),
            Some(TabStatusMark::Progress(_) | TabStatusMark::Working) | None => {}
        }
    }
    result
}

/// The progress a tab shows, from the records of the programs in it and its
/// unseen finish or failure, or for a single row, from one record.
///
/// The most urgent state decides, ranked as everywhere else: blocked >
/// error > working > done. A failure or a finish shows no progress. Among
/// the records in that state, the least far along of those that gave a
/// percentage is shown, since the tab's work is done only when its slowest
/// part is; one without a percentage doesn't hide one with. 0 and 100 are
/// shown as reported: a program at 100 that hasn't said it's done is still
/// working.
pub fn progress<'r>(records: impl IntoIterator<Item = &'r Record>) -> Option<Progress> {
    let (top, percent) = strongest_progress(records);
    if !matches!(top, State::Working | State::Blocked) {
        return None;
    }
    Some(Progress { percent: percent?, blocked: top == State::Blocked })
}

fn strongest_progress<'r>(records: impl IntoIterator<Item = &'r Record>) -> (State, Option<u8>) {
    let Status { state, progress } =
        program::status::strongest(records.into_iter().map(|r| Status { state: r.state, progress: r.progress }));
    (state, progress)
}

#[derive(Debug, Default)]
pub struct Activity {
    pub terminals: HashMap<String, Terminal>,
    /// Blocks that closed, when, and in which session, so a list read before
    /// they did can't bring them back. Undo Close restores a block under the
    /// same ID, so [`Activity::reopen`] and [`Activity::reopen_session`] lift
    /// the mark once the block is known to be live.
    closed: HashMap<String, (Instant, String)>,
}

/// Longer than any `program_status` read takes, so a block's closing
/// outlives the reads that could bring it back.
const CLOSED_KEPT: Duration = Duration::from_secs(60);

impl Activity {
    /// Replaces a terminal's records with the result of `program_status`.
    #[cfg(test)]
    pub fn load(&mut self, session: &str, block: &str, result: &Value) {
        self.load_at(session, block, result, Instant::now());
    }

    pub(crate) fn load_at(&mut self, session: &str, block: &str, result: &Value, requested_at: Instant) {
        if self.is_closed(block) {
            return;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        t.session = session.to_owned();
        if !t.live {
            Self::accept_status_sample(t, result, None, requested_at);
        }
    }

    pub(crate) fn load_sequenced(&mut self, session: &str, block: &str, sample: &StatusSample) {
        let StatusSample { value, seq, requested_at } = sample;
        let seq = *seq;
        if seq == 0 {
            self.load_at(session, block, value, *requested_at);
            return;
        }
        if self.is_closed(block) {
            return;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        if t.status_sample_seq.is_some_and(|last| seq < last) {
            return;
        }
        t.session = session.to_owned();
        Self::accept_status_sample(t, value, Some(seq), *requested_at);
    }

    pub(crate) fn note_status_entry(&mut self, block: &str, id: &str, event: &Value) {
        let entry = Record::parse(event);
        if let Some(current) = self.terminals.get_mut(block).and_then(|t| t.records.get_mut(id))
            && !current.inferred
            && current.state == entry.state
            && current.owner.as_ref().zip(entry.owner.as_ref()).is_none_or(|(a, b)| a == b)
            && let Some(since) = entry.since
            && current.at.is_some_and(|at| since <= at)
            && current.transition.is_none_or(|previous| since > previous)
        {
            current.since = Some(since);
            current.transition = Some(since);
        }
    }

    fn accept_status_sample(t: &mut Terminal, result: &Value, seq: Option<u64>, requested_at: Instant) {
        let newer_event = |id: &str| {
            seq.is_some_and(|seq| t.status_events.get(id).is_some_and(|&(event, _)| event == 0 || event > seq))
        };
        let mut listed: BTreeMap<String, Record> = result["records"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let id = r["id"].as_str().unwrap_or_default();
                if newer_event(id) {
                    None
                } else {
                    Some((id.to_owned(), Record::parse(r).continuing(t.records.get(id))))
                }
            })
            .collect();
        for (id, record) in &t.records {
            // A sample cannot list an inferred finish, and an event beyond
            // its sequence owns only that event's record, not the whole map.
            if record.inferred || newer_event(id) {
                listed.entry(id.clone()).or_insert_with(|| record.clone());
            }
        }
        if let Some(seq) = seq {
            if listed.contains_key("") {
                t.root_before_sample = None;
            } else if let Some(root) = t.records.get("").filter(|r| matches!(r.state, State::Working | State::Blocked))
            {
                // The sample has no removal reason. The corresponding event
                // can still say this was a program exit rather than a clear.
                let through = t.status_sample_seq.unwrap_or(0).max(t.status_events.get("").map_or(0, |(seq, _)| *seq));
                t.root_before_sample = Some(SampledRoot { report: root.clone(), through });
            }
            t.status_sample_seq = Some(seq);
            t.status_events.retain(|_, (event, _)| *event == 0 || *event > seq);
        }
        if t.records != listed || t.status_sampled.is_none() {
            let now = Instant::now();
            t.status_at = Some(now);
            t.status_sampled = Some(requested_at);
            t.records = listed;
        }
    }

    /// Applies a block event from a session. Returns an arrival when the
    /// terminal's headline enters working, done, error or blocked.
    pub fn apply(&mut self, session: &str, block: &str, name: &str, payload: &Value) -> Option<Arrival> {
        let before = self.state(block);
        Self::arrival(block, name, before, self.apply_event(session, block, name, payload)?.headline())
    }

    pub(crate) fn apply_sequenced_with_alert_filter(
        &mut self,
        session: &str,
        block: &str,
        name: &str,
        payload: &Value,
        seq: u64,
        keep: impl Fn(&Record) -> bool,
    ) -> (Option<Arrival>, Option<Arrival>) {
        if self.is_closed(block) {
            return (None, None);
        }
        let terminal = self.terminals.entry(block.to_owned()).or_default();
        if seq != 0 && terminal.status_sample_seq.is_some_and(|sample| seq <= sample) {
            if name == "program_status_changed"
                && payload["id"].as_str().unwrap_or_default().is_empty()
                && let Some(root) = &mut terminal.root_before_sample
                && seq > root.through
            {
                // Keep the last report for exit inference without putting
                // a record back into the already-sampled view.
                root.through = seq;
                root.report = Record::parse(&payload["record"]);
            }
            if name == "program_status_removed"
                && removes_root(payload)
                && let Some(root) = terminal.root_before_sample.take()
                && ends(payload["reason"].as_str().unwrap_or_default())
                && let Some(record) = root.report.ended()
            {
                terminal.status_at = Some(Instant::now());
                terminal.records.insert(String::new(), record.clone());
                let alert = keep(&record) && terminal.headline_where(&keep) == Some(&record);
                let arrival = Arrival { block: block.to_owned(), record };
                return (Some(arrival.clone()), alert.then_some(arrival));
            }
            return (None, None);
        }
        let now = Instant::now();
        terminal
            .status_events
            .retain(|id, (_, at)| terminal.records.contains_key(id) || now.duration_since(*at) < CLOSED_KEPT);
        match name {
            "program_status_changed" => {
                terminal.status_events.insert(payload["id"].as_str().unwrap_or_default().to_owned(), (seq, now));
            }
            "program_status_removed" => {
                for id in removed_ids(payload) {
                    terminal.status_events.insert(id.to_owned(), (seq, now));
                }
            }
            _ => {}
        }
        self.apply_with_alert_filter(session, block, name, payload, keep)
    }

    /// Applies the event once. Attention keeps fresh outcomes even when
    /// they are not the raw headline; alerts consider only eligible arrivals.
    pub fn apply_with_alert_filter(
        &mut self,
        session: &str,
        block: &str,
        name: &str,
        payload: &Value,
        keep: impl Fn(&Record) -> bool,
    ) -> (Option<Arrival>, Option<Arrival>) {
        let before = self.state(block);
        let before_alert = self.terminals.get(block).and_then(|t| t.headline_where(&keep)).map(|r| r.state);
        let Some(t) = self.apply_event(session, block, name, payload) else { return (None, None) };
        let fresh = match name {
            "program_status_changed" => t.records.get(payload["id"].as_str().unwrap_or_default()),
            "program_status_removed" => t.records.get("").filter(|r| {
                r.inferred && payload["ids"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some("")))
            }),
            _ => None,
        };
        // Removing or masking a winner can expose an old record. That is
        // news for the view, not a new alert from the newly visible program.
        let headline = t.headline_where(keep).filter(|r| fresh.is_some_and(|f| std::ptr::eq(*r, f)));
        let raw = fresh
            .filter(|r| r.is_outcome())
            .map(|record| Arrival { block: block.to_owned(), record: record.clone() })
            .or_else(|| Self::arrival(block, name, before, t.headline()));
        (raw, Self::arrival(block, name, before_alert, headline))
    }

    fn apply_event(&mut self, session: &str, block: &str, name: &str, payload: &Value) -> Option<&Terminal> {
        if self.is_closed(block) {
            return None;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        t.session = session.to_owned();
        t.live = true;
        let now = Instant::now();
        t.status_at = Some(now);
        t.status_removed.retain(|_, at| now.duration_since(*at) < CLOSED_KEPT);
        match name {
            "program_status_changed" => {
                let id = payload["id"].as_str().unwrap_or_default().to_owned();
                if id.is_empty() {
                    t.root_before_sample = None;
                }
                let mut record = Record::parse(&payload["record"]).continuing(t.records.get(&id));
                if t.status_removed.remove(&id).is_some() {
                    record.transition = record.since;
                }
                t.records.insert(id, record);
            }
            "program_status_removed" => {
                // A shell's foreground job or a tab's own command leaving is
                // the program ending. Only the root record is the terminal's
                // own program; a child record goes as the server says.
                let ended = ends(payload["reason"].as_str().unwrap_or_default());
                for id in removed_ids(payload) {
                    t.status_removed.insert(id.to_owned(), now);
                    let previous_root = if id.is_empty() { t.root_before_sample.take() } else { None };
                    let Some(record) = t.records.remove(id).or_else(|| previous_root.map(|root| root.report)) else {
                        continue;
                    };
                    if ended
                        && id.is_empty()
                        && let Some(finish) = record.ended()
                    {
                        t.status_removed.remove(id);
                        t.records.insert(id.to_owned(), finish);
                    }
                }
            }
            _ => return None,
        }
        Some(t)
    }

    fn arrival(block: &str, name: &str, before: Option<State>, headline: Option<&Record>) -> Option<Arrival> {
        let record = headline?;
        let arrived = match record.state {
            State::Done | State::Error | State::Blocked => Some(record.state) != before,
            State::Working => {
                name == "program_status_changed" && !matches!(before, Some(State::Working | State::Blocked))
            }
            State::Idle => false,
        };
        arrived.then(|| Arrival { block: block.to_owned(), record: record.clone() })
    }

    /// Replaces a terminal's processes with the result of `process`.
    pub fn load_front(&mut self, session: &str, block: &str, result: &Value, seq: u64) {
        if self.is_closed(block) {
            return;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        t.session = session.to_owned();
        // The home directory never changes: take it even when an event has
        // already said more about the processes than this read can.
        if let Some(home) = result["home"].as_str() {
            t.home = Some(home.to_owned());
        }
        if t.titles.update_process(result, seq, false) {
            t.front = program::front(result);
            t.cwd = session_cwd(result);
        } else if t.cwd.is_none() {
            t.cwd = session_cwd(result);
        }
    }

    /// Apply a `process_changed` event unless the terminal already has a newer sample.
    pub fn apply_front(&mut self, session: &str, block: &str, payload: &Value, seq: u64) -> bool {
        if self.is_closed(block) {
            return false;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        if !t.titles.update_process(payload, seq, true) {
            return false;
        }
        t.session = session.to_owned();
        t.front = program::front(payload);
        if let Some(cwd) = session_cwd(payload) {
            t.cwd = Some(cwd);
        }
        true
    }

    pub(crate) fn titles(&self, block: &str) -> Option<&TerminalTitles> {
        self.terminals.get(block).map(|t| &t.titles)
    }

    pub(crate) fn sample_title(&mut self, session: &str, block: &str, sample: &Value, seq: u64, event: bool) {
        if self.is_closed(block) || !sample["title"].is_string() {
            return;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        if t.session.is_empty() || t.session == session {
            t.session = session.to_owned();
            t.titles.update_title(sample, seq, event);
        }
    }

    pub(crate) fn carry_mirror_title(&mut self, session: &str, block: &str, title: Option<String>) {
        if self.is_closed(block) {
            return;
        }
        let t = self.terminals.entry(block.to_owned()).or_default();
        if t.session.is_empty() || t.session == session {
            t.session = session.to_owned();
            t.titles.mirror = title;
        }
    }

    // A validated host handoff can keep the pair, but observer sequence
    // numbers must never order messages on the replacement connection.
    pub(crate) fn rebase_titles(&mut self) {
        for t in self.terminals.values_mut() {
            t.titles.rebase();
            if let Some(process) = &mut t.titles.process {
                process.raw_cwd = None;
            }
        }
    }

    pub(crate) fn clear_titles(&mut self) {
        for t in self.terminals.values_mut() {
            t.titles = TerminalTitles::default();
        }
    }

    #[cfg(test)]
    pub fn sampled_title(&self, block: &str) -> Option<&str> {
        Some(self.titles(block)?.control.as_ref()?.text.as_str())
    }

    #[cfg(test)]
    pub fn title(&self, block: &str) -> Option<&str> {
        self.sampled_title(block).filter(|s| !s.is_empty())
    }

    #[cfg(test)]
    pub fn program(&self, block: &str) -> Option<Program> {
        self.terminals.get(block)?.program()
    }

    pub fn tab_mark(&self, block: &str) -> Option<TabMark> {
        self.terminals.get(block)?.tab_mark()
    }

    /// Uses every program in the tab, not the terminal headlines or a session summary.
    pub(crate) fn tab_status<'b>(
        &self,
        settings: &Settings,
        blocks: impl IntoIterator<Item = &'b str>,
        flags: TabFlags,
        pending: Option<&Record>,
        unseen: impl Fn(&str, &Record) -> bool,
    ) -> TabStatus {
        if !settings.show_activity_in_tabs {
            return flags.into();
        }
        let records = blocks
            .into_iter()
            .filter_map(|b| Some((b, self.terminals.get(b)?)))
            .flat_map(|(b, t)| t.records.values().map(move |r| (b, r)))
            .filter_map(|(b, r)| match r.state {
                State::Blocked | State::Working => Some(r),
                State::Error | State::Done if unseen(b, r) => Some(r),
                _ => None,
            })
            .chain(pending)
            .filter(|r| crate::notify::tab_shows_state(settings, r.state));
        select_tab_status(records, flags)
    }

    pub fn tab_records(
        &self,
        settings: &crate::settings::Settings,
        blocks: &[impl AsRef<str>],
        outcome: Option<&Record>,
    ) -> Vec<Record> {
        if !settings.show_activity_in_tabs {
            return Vec::new();
        }
        let outcome = outcome.filter(|r| crate::notify::tab_shows_state(settings, r.state));
        if !settings.show_each_process_in_tabs {
            let live = self
                .live_records(settings, blocks)
                .max_by(|a, b| a.state.cmp(&b.state).then(std::cmp::Ordering::Greater));
            return live.or(outcome).cloned().into_iter().collect();
        }
        let mut records: Vec<_> = self.live_records(settings, blocks).chain(outcome).cloned().collect();
        records.sort_by(|a, b| b.state.cmp(&a.state).then_with(|| b.since.cmp(&a.since)));
        records.truncate(4);
        records
    }

    pub fn blocks_progress(
        &self,
        settings: &crate::settings::Settings,
        blocks: &[impl AsRef<str>],
        outcome: Option<&Record>,
    ) -> Option<Progress> {
        if !settings.show_activity_in_tabs {
            return None;
        }
        let outcome = outcome.filter(|r| crate::notify::tab_shows_state(settings, r.state));
        progress(self.live_records(settings, blocks).chain(outcome))
    }

    fn live_records<'a>(
        &'a self,
        settings: &'a crate::settings::Settings,
        blocks: &'a [impl AsRef<str> + 'a],
    ) -> impl Iterator<Item = &'a Record> + 'a {
        blocks
            .iter()
            .filter_map(|b| self.terminals.get(b.as_ref()))
            .flat_map(|t| t.records.values())
            .filter(|r| matches!(r.state, State::Working | State::Blocked))
            .filter(|r| crate::notify::tab_shows_state(settings, r.state))
    }

    pub fn state(&self, block: &str) -> Option<State> {
        self.terminals.get(block)?.headline().map(|r| r.state)
    }

    pub fn headline(&self, block: &str) -> Option<&Record> {
        self.terminals.get(block)?.headline()
    }

    /// The headline of each terminal in a session.
    #[cfg(test)]
    pub fn session_headlines<'a>(&'a self, session: &'a str) -> impl Iterator<Item = &'a Record> + 'a {
        self.session_headlines_where(session, |_| true)
    }

    /// The headline of each terminal in a session whose block `keep` takes.
    #[cfg(test)]
    pub fn session_headlines_where<'a>(
        &'a self,
        session: &'a str,
        keep: impl Fn(&str) -> bool + 'a,
    ) -> impl Iterator<Item = &'a Record> + 'a {
        self.terminals.iter().filter(move |(b, t)| t.session == session && keep(b)).filter_map(|(_, t)| t.headline())
    }

    fn is_closed(&self, block: &str) -> bool {
        self.is_closed_at(block, Instant::now())
    }

    fn is_closed_at(&self, block: &str, now: Instant) -> bool {
        self.closed.get(block).is_some_and(|(at, _)| now.saturating_duration_since(*at) < CLOSED_KEPT)
    }

    /// Accepts reads and events for a block again after Undo Close brought it
    /// back. Call it only when the block is live, before reading it.
    pub(crate) fn reopen(&mut self, block: &str) {
        self.closed.remove(block);
    }

    /// [`Activity::reopen`] for every block of a session that Undo Close
    /// brought back. Call it only once the server has said the session exists
    /// again, not on a session list that may predate the close.
    pub(crate) fn reopen_session(&mut self, session: &str) {
        self.closed.retain(|_, (_, closed_in)| closed_in != session);
    }

    pub fn forget(&mut self, session: &str, block: &str) {
        self.forget_at(session, block, Instant::now());
    }

    fn forget_at(&mut self, session: &str, block: &str, now: Instant) {
        self.closed.retain(|_, (at, _)| now.saturating_duration_since(*at) < CLOSED_KEPT);
        self.terminals.remove(block);
        self.closed.insert(block.to_owned(), (now, session.to_owned()));
    }

    /// A status batch can prune only against the session view it sampled, not
    /// against a newer layout whose new terminals may already have metadata.
    pub fn replace_session(
        &mut self,
        session: &str,
        terminals: &[(String, Option<StatusSample>)],
        authoritative: bool,
    ) {
        if authoritative {
            let listed: HashSet<&str> = terminals.iter().map(|(b, _)| b.as_str()).collect();
            self.terminals.retain(|b, t| t.session != session || t.live || listed.contains(b.as_str()));
        }
        for (block, records) in terminals {
            if let Some(sample) = records {
                self.load_sequenced(session, block, sample);
            }
        }
    }

    /// Drops the terminals of sessions that are no longer on the server.
    pub fn retain_sessions(&mut self, keep: impl Fn(&str) -> bool) {
        self.terminals.retain(|_, t| keep(&t.session));
    }

    /// Events were lost, as while the connection was down, so the next list
    /// read for each terminal counts again. A finish made here can't be read
    /// back from the server, so the gap takes it with the rest.
    pub fn stale(&mut self) {
        self.invalidate_badge_status();
        for t in self.terminals.values_mut() {
            t.records.retain(|_, r| !r.inferred);
            t.live = false;
            t.titles.rebase();
            if let Some(process) = &mut t.titles.process {
                process.raw_cwd = None;
            }
        }
    }

    pub(crate) fn invalidate_badge_status(&mut self) {
        for t in self.terminals.values_mut() {
            t.status_at = None;
            t.status_sampled = None;
            t.status_removed.clear();
            t.status_sample_seq = None;
            t.status_events.clear();
            t.root_before_sample = None;
        }
    }

    /// Forgets the terminals of a session that's gone.
    pub fn forget_session(&mut self, session: &str) {
        let gone: Vec<String> =
            self.terminals.iter().filter(|(_, t)| t.session == session).map(|(b, _)| b.clone()).collect();
        for b in gone {
            self.forget(session, &b);
        }
    }
}

/// One program's record, wherever it is, for the Activity list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry<'a> {
    pub session: &'a str,
    pub block: &'a str,
    pub id: &'a str,
    pub record: &'a Record,
}

/// Summarize only the display. Rex can replace or remove any status by ID,
/// including those the list does not show. Entries arrive most urgent first,
/// then newest state first within a priority.
pub(crate) fn summarize_entries(groups: &mut Vec<(State, Vec<Entry<'_>>)>, each_process: bool) {
    let mut shown = HashSet::new();
    for (_, entries) in groups.iter_mut() {
        entries.retain(|e| {
            let Some(app) = e.record.app.as_deref() else { return true };
            // The owner is the foreground process, not necessarily the writer.
            // Even one owner can carry reports from different apps.
            let owner = if each_process {
                let Some(owner) = e.record.owner.as_ref() else { return true };
                Some((owner.pid, owner.name.as_str()))
            } else {
                None
            };
            shown.insert((e.session, e.block, app, owner))
        });
    }
    groups.retain(|(_, entries)| !entries.is_empty());
}

/// How the Activity list groups its rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grouping {
    /// By state, in [`GROUPS`] order.
    #[default]
    Priority,
    /// By session, each in priority order inside.
    Session,
}

/// Where a row sits when the list groups by session: the host its session is
/// on, the session, and the tab in that session. The host, session and tab
/// orders come from the sidebar, which the list stands in for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub host: String,
    /// Hosts come in this order, lowest first.
    pub host_rank: usize,
    pub session: String,
    /// Sessions on a host come in this order, lowest first.
    pub session_rank: usize,
    /// The tab's place in its session; a tab's rows keep the order they came in.
    pub tab: usize,
}

/// One session's rows in the list grouped by session.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRows<'a> {
    pub host: String,
    pub session: String,
    pub entries: Vec<Entry<'a>>,
}

/// Groups rows by session: hosts in `host_rank` order, sessions in theirs,
/// and each session's rows in tab order, as the sidebar lists the tabs. Rows
/// of one tab keep the order they came in, which is newest first.
pub fn by_session<'a>(mut rows: Vec<(Place, Entry<'a>)>) -> Vec<SessionRows<'a>> {
    rows.sort_by(|(a, _), (b, _)| {
        (a.host_rank, &a.host, a.session_rank, &a.session, a.tab).cmp(&(
            b.host_rank,
            &b.host,
            b.session_rank,
            &b.session,
            b.tab,
        ))
    });
    let mut groups: Vec<SessionRows<'a>> = Vec::new();
    for (place, entry) in rows {
        match groups.last_mut() {
            Some(group) if group.host == place.host && group.session == place.session => group.entries.push(entry),
            _ => groups.push(SessionRows { host: place.host, session: place.session, entries: vec![entry] }),
        }
    }
    groups
}

/// The order the Activity list shows its groups in: what wants the user
/// first, a failure next since it also wants attention, then work, then what
/// is over.
pub const GROUPS: [State; 4] = [State::Blocked, State::Error, State::Working, State::Done];
const GROUPS_WITH_IDLE: [State; 5] = [State::Blocked, State::Error, State::Working, State::Done, State::Idle];

impl Activity {
    /// Every program that has said something other than idle (or also idle when
    /// `include_idle` is set), in every session, grouped by state.
    pub fn overview_with_idle<'a>(
        &'a self,
        include_idle: bool,
        keep: impl Fn(&Entry<'a>) -> bool,
    ) -> Vec<(State, Vec<Entry<'a>>)> {
        let mut all: Vec<Entry<'a>> = self
            .terminals
            .iter()
            .flat_map(|(block, t)| {
                t.records.iter().map(move |(id, record)| Entry {
                    session: t.session.as_str(),
                    block: block.as_str(),
                    id: id.as_str(),
                    record,
                })
            })
            .filter(|e| include_idle || e.record.state != State::Idle)
            .filter(|e| keep(e))
            .collect();
        all.sort_by(|a, b| {
            b.record
                .since
                .cmp(&a.record.since)
                .then_with(|| a.session.cmp(b.session))
                .then_with(|| a.block.cmp(b.block))
                .then_with(|| a.id.cmp(b.id))
        });
        let order: &[State] = if include_idle { &GROUPS_WITH_IDLE } else { &GROUPS };
        order
            .iter()
            .map(|&g| (g, all.iter().filter(|e| e.record.state == g).cloned().collect::<Vec<_>>()))
            .filter(|(_, v)| !v.is_empty())
            .collect()
    }

    #[cfg(test)]
    pub fn overview<'a>(&'a self, keep: impl Fn(&Entry<'a>) -> bool) -> Vec<(State, Vec<Entry<'a>>)> {
        self.overview_with_idle(false, keep)
    }
}

/// What a row says under the tab's name: the session when the list groups by
/// priority, or the program's message or state when it groups by session.
/// A finished program reads `Done` whether or not it gave a message.
pub fn detail(r: &Record, session: &str, grouping: Grouping) -> String {
    if grouping == Grouping::Priority {
        return session.to_owned();
    }
    let msg = r.msg.as_deref().map(str::trim).filter(|m| !m.is_empty());
    match r.state {
        State::Done => "Done".to_owned(),
        State::Working => match (msg, r.progress) {
            (Some(m), Some(p)) => format!("{m} · {p}%"),
            (Some(m), None) => m.to_owned(),
            (None, Some(p)) => format!("Working · {p}%"),
            (None, None) => "Working".to_owned(),
        },
        State::Blocked => msg.unwrap_or("Blocked").to_owned(),
        State::Error => msg.unwrap_or("Failed").to_owned(),
        State::Idle => msg.unwrap_or("Idle").to_owned(),
    }
}

/// How long ago, as the list says it: `now`, `4m`, `3h`, `2d`.
pub fn elapsed(since: Option<SystemTime>, now: SystemTime) -> String {
    let Some(since) = since else { return String::new() };
    let s = now.duration_since(since).map_or(0, |d| d.as_secs());
    match s {
        0..60 => "now".to_owned(),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// Reads an RFC 3339 timestamp such as `2026-10-03T12:00:00.25Z` or one
/// with a `+02:00` offset.
pub(crate) fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    // Byte checks keep every slice on a character boundary, so malformed
    // input returns None instead of panicking.
    let num = |r: std::ops::Range<usize>| {
        let field = s.get(r)?;
        if !field.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        field.parse::<i64>().ok()
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = &s[19..];
    let mut nanos = 0u32;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        let mut n: u32 = frac[..digits.min(9)].parse().ok()?;
        for _ in digits.min(9)..9 {
            n *= 10;
        }
        nanos = n;
        rest = &frac[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        o => {
            let &[sign, h1, h2, b':', m1, m2] = o.as_bytes() else {
                return None;
            };
            if ![h1, h2, m1, m2].iter().all(u8::is_ascii_digit) {
                return None;
            }
            let digit = |c: u8| i64::from(c - b'0');
            let sign = match sign {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            sign * ((digit(h1) * 10 + digit(h2)) * 3600 + (digit(m1) * 10 + digit(m2)) * 60)
        }
    };
    // Days from the civil date, after Howard Hinnant's algorithm.
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((mo + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset;
    let secs = u64::try_from(secs).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn changed(id: &str, record: Value) -> Value {
        json!({"id": id, "record": record, "reason": "report"})
    }

    #[test]
    fn blocked_outranks_working_and_done() {
        let mut a = Activity::default();
        a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working", "app": "deploy"})));
        a.apply("s", "b", "program_status_changed", &changed("us", json!({"state": "done"})));
        assert_eq!(a.state("b"), Some(State::Working));
        let arrival = a.apply(
            "s",
            "b",
            "program_status_changed",
            &changed("eu", json!({"state": "blocked", "kind": "permission"})),
        );
        assert_eq!(arrival.map(|x| x.record.state), Some(State::Blocked));
        assert_eq!(a.state("b"), Some(State::Blocked));
        a.apply("s", "b", "program_status_removed", &json!({"ids": ["eu"], "reason": "clear"}));
        assert_eq!(a.state("b"), Some(State::Working));
    }

    #[test]
    fn finishing_arrives_once() {
        let mut a = Activity::default();
        a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working", "progress": 40})));
        assert_eq!(a.headline("b").and_then(|r| r.progress), Some(40));
        let done = changed("", json!({"state": "done", "app": "cargo", "msg": "Built 12 crates"}));
        let arrival = a.apply("s", "b", "program_status_changed", &done).unwrap();
        assert_eq!(arrival.record.summary(), "cargo finished: Built 12 crates");
        assert_eq!(a.apply("s", "b", "program_status_changed", &done), None);
    }

    /// The server drops a working or blocked record when the program leaves,
    /// so the client makes the finish the Mac shows. Only the reasons that
    /// mean the program ended do that.
    #[test]
    fn a_program_leaving_marks_its_tab_done() {
        use TabStatusMark as Mark;
        let settings = Settings::default();
        let mark = |a: &Activity| a.tab_status(&settings, ["b"], TabFlags::default(), None, |_, _| true).mark;
        let removed = |reason: &str| json!({"ids": [""], "reason": reason});
        for state in ["working", "blocked"] {
            for reason in ["foreground", "child_exited"] {
                let mut a = Activity::default();
                a.apply("s", "b", "program_status_changed", &changed("", json!({"state": state, "app": "cargo"})));
                let arrival = a.apply("s", "b", "program_status_removed", &removed(reason));
                assert_eq!(a.state("b"), Some(State::Done), "{state} {reason}");
                assert_eq!(arrival.map(|x| x.record.state), Some(State::Done), "{state} {reason}");
                assert_eq!(mark(&a), Some(Mark::Done), "{state} {reason}");
                // It is a finish nobody has looked at yet, and looking at it
                // covers it as it covers a reported one.
                let t = &a.terminals["b"];
                assert_eq!(t.unseen(None).map(|r| r.state), Some(State::Done), "{state} {reason}");
                let newest = t.newest_outcome().unwrap();
                assert_eq!(t.unseen(Some(newest)), None, "{state} {reason}");
            }
            for reason in ["clear", "reset", "evicted", "prompt"] {
                let mut a = Activity::default();
                a.apply("s", "b", "program_status_changed", &changed("", json!({"state": state})));
                let arrival = a.apply("s", "b", "program_status_removed", &removed(reason));
                assert_eq!(a.state("b"), None, "{state} {reason}");
                assert_eq!(arrival, None, "{state} {reason}");
                assert_eq!(mark(&a), None, "{state} {reason}");
            }
        }
    }

    #[test]
    fn only_the_terminals_own_record_ends_with_the_program() {
        let mut a = Activity::default();
        a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working"})));
        a.apply("s", "b", "program_status_changed", &changed("build", json!({"state": "working"})));
        a.apply("s", "b", "program_status_removed", &json!({"ids": ["build"], "reason": "foreground"}));
        assert_eq!(a.state("b"), Some(State::Working));
        assert!(!a.terminals["b"].records.contains_key("build"));
        a.apply("s", "b", "program_status_removed", &json!({"ids": [""], "reason": "foreground"}));
        assert_eq!(a.state("b"), Some(State::Done));
    }

    #[test]
    fn a_removal_takes_an_outcome_without_making_a_mark() {
        for state in ["done", "error", "idle"] {
            let mut a = Activity::default();
            a.apply("s", "b", "program_status_changed", &changed("", json!({"state": state, "msg": "Done"})));
            let arrival = a.apply("s", "b", "program_status_removed", &json!({"ids": [""], "reason": "foreground"}));
            assert_eq!(a.state("b"), None, "{state}");
            assert_eq!(arrival, None, "{state}");
            assert!(a.terminals["b"].records.is_empty(), "{state}");
        }
    }

    #[test]
    fn a_later_report_replaces_the_mark_and_a_read_keeps_it() {
        let mut a = Activity::default();
        a.apply(
            "s",
            "b",
            "program_status_changed",
            &changed("", json!({"state": "working", "app": "cargo", "msg": "Building"})),
        );
        a.apply("s", "b", "program_status_removed", &json!({"ids": [""], "reason": "foreground"}));
        let done = a.headline("b").cloned().unwrap();
        // The name stays for the row; the message described work that stopped.
        assert_eq!((done.state, done.app.as_deref(), done.msg.as_deref()), (State::Done, Some("cargo"), None));
        // The server never lists the finish, so a repair sample keeps it.
        a.terminals.get_mut("b").unwrap().live = false;
        a.load("s", "b", &json!({"records": []}));
        assert_eq!(a.state("b"), Some(State::Done));
        // A report for the same record replaces it, as any report does.
        a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working", "app": "cargo"})));
        assert_eq!(a.state("b"), Some(State::Working));
        assert!(!a.headline("b").unwrap().inferred);
        // So does a read the server does list, which has a newer word than
        // anything the client made up.
        a.apply("s", "b", "program_status_removed", &json!({"ids": [""], "reason": "child_exited"}));
        a.terminals.get_mut("b").unwrap().live = false;
        a.load("s", "b", &json!({"records": [{"state": "blocked"}]}));
        assert_eq!(a.state("b"), Some(State::Blocked));
        // A gap in the events takes what can't be read back with it.
        a.apply("s", "b", "program_status_removed", &json!({"ids": [""], "reason": "foreground"}));
        assert_eq!(a.state("b"), Some(State::Done));
        a.stale();
        assert_eq!(a.state("b"), None);
    }

    #[test]
    fn unknown_states_are_idle_and_a_late_list_loses_to_events() {
        let mut a = Activity::default();
        a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "pondering"})));
        assert_eq!(a.state("b"), None);
        a.load("s", "c", &json!({"records": [{"state": "error", "app": "make"}]}));
        assert_eq!(a.headline("c").map(|r| r.summary()).as_deref(), Some("make failed"));
        // A list read before events that have since arrived is out of date.
        a.load("s", "b", &json!({"records": [{"state": "working"}]}));
        assert_eq!(a.state("b"), None);
    }

    fn record(state: &str) -> Record {
        Record::parse(&json!({"state": state}))
    }

    #[test]
    fn aggregate_ranks_blocked_error_working_done() {
        let (working, blocked) = (record("working"), record("blocked"));
        let (done, error) = (record("done"), record("error"));
        let state =
            |live: &[&Record], outcome: Option<&Record>| aggregate(live.iter().copied(), outcome).map(|r| r.state);
        assert_eq!(state(&[&working, &blocked], Some(&error)), Some(State::Blocked));
        assert_eq!(state(&[&working], Some(&error)), Some(State::Error));
        assert_eq!(state(&[&working], Some(&done)), Some(State::Working));
        assert_eq!(state(&[], Some(&done)), Some(State::Done));
        // A finish only counts once it has arrived as an outcome, and an
        // outcome is never live work.
        assert_eq!(state(&[&done, &error], None), None);
        assert_eq!(state(&[], Some(&working)), None);
        assert_eq!(state(&[], None), None);
    }

    fn at_percent(state: &str, progress: u8) -> Record {
        Record::parse(&json!({"state": state, "progress": progress}))
    }

    #[test]
    fn a_tab_selects_one_mark_in_priority_order_independent_of_mute() {
        use TabStatusMark as Mark;
        let (idle, done, working, error) = (record("idle"), record("done"), record("working"), record("error"));
        let (p0, p42, p100) = (at_percent("working", 0), at_percent("working", 42), at_percent("working", 100));
        let (blocked, b30, b60) = (record("blocked"), at_percent("blocked", 30), at_percent("blocked", 60));
        let cases: &[(&[&Record], bool, Option<Mark>)] = &[
            (&[&idle], false, None),
            (&[], true, Some(Mark::Done)),
            (&[&done], false, Some(Mark::Done)),
            (&[&done, &working], true, Some(Mark::Working)),
            (&[&working, &p100, &done], true, Some(Mark::Progress(100))),
            (&[&p42, &p0, &working], false, Some(Mark::Progress(0))),
            (&[&p42, &error, &working, &done], true, Some(Mark::Error)),
            (&[&error, &blocked, &p42], true, Some(Mark::Blocked { percent: None })),
            (&[&b60, &p0, &error, &blocked, &b30], false, Some(Mark::Blocked { percent: Some(30) })),
        ];
        for &(records, unread, mark) in cases {
            for muted in [false, true] {
                let flags = TabFlags { unread, muted };
                let expected = TabStatus { mark, muted, message: None };
                assert_eq!(select_tab_status(records.iter().copied(), flags), expected);
                assert_eq!(select_tab_status(records.iter().rev().copied(), flags), expected);
            }
        }
    }

    #[test]
    fn tab_status_ranks_all_eligible_records_before_applying_display_precedence() {
        use TabStatusMark as Mark;
        let mut a = Activity::default();
        a.load(
            "s",
            "b",
            &json!({"records": [
                {"id": "error", "state": "error", "updated_at": at(20)},
                {"id": "done", "state": "done", "updated_at": at(10)},
                {"id": "working", "state": "working", "progress": 22}
            ]}),
        );
        a.load("s", "different-tab", &json!({"records": [{"state": "blocked"}]}));
        let mut settings = Settings::default();
        let flags = TabFlags { muted: true, unread: false };
        let mark = |settings: &Settings, seen, pending| {
            a.tab_status(settings, ["b"], flags, pending, |_, r| r.is_unseen(seen)).mark
        };
        assert_eq!(mark(&settings, None, None), Some(Mark::Error));
        assert_eq!(mark(&settings, parse_rfc3339(&at(20)), None), Some(Mark::Progress(22)));
        settings.error_rule.tabs = false;
        assert_eq!(mark(&settings, None, None), Some(Mark::Progress(22)));
        settings.working_rule.tabs = false;
        assert_eq!(mark(&settings, None, None), Some(Mark::Done));
        assert_eq!(mark(&settings, parse_rfc3339(&at(10)), None), None);
        let error = record("error");
        settings.error_rule.tabs = true;
        assert_eq!(mark(&settings, parse_rfc3339(&at(20)), Some(&error)), Some(Mark::Error));
        settings.show_activity_in_tabs = false;
        assert_eq!(mark(&settings, None, None), None);
        assert_eq!(
            a.tab_status(&settings, ["b"], TabFlags { unread: true, ..flags }, None, |_, _| true),
            TabStatus { mark: Some(Mark::Done), muted: true, message: None }
        );
    }

    #[test]
    fn a_summary_mark_is_only_what_wants_the_user() {
        use SummaryMark as Summary;
        use TabStatusMark as Mark;
        let tab = |mark| TabStatus { mark, muted: false, message: None };
        let flagged = |unread, muted| TabStatus::from(TabFlags { unread, muted });
        let summary = |tabs: &[TabStatus]| summary_mark(tabs.iter().cloned());
        // Work and progress alone leave the chip, the picker row and the eye plain.
        for mark in [None, Some(Mark::Working), Some(Mark::Progress(0)), Some(Mark::Progress(100))] {
            assert_eq!(summary(&[tab(mark)]), None, "{mark:?}");
        }
        let done = tab(Some(Mark::Done));
        assert_eq!(summary(std::slice::from_ref(&done)), Some(Summary::Done));
        for percent in [None, Some(30)] {
            let blocked = tab(Some(Mark::Blocked { percent }));
            assert_eq!(summary(&[done.clone(), blocked.clone()]), Some(Summary::Blocked));
            assert_eq!(summary(&[blocked.clone(), done.clone()]), Some(Summary::Blocked));
            assert_eq!(summary(&[TabStatus { muted: true, ..blocked }, done.clone()]), Some(Summary::Done));
        }
        assert_eq!(summary(&[flagged(true, false)]), Some(Summary::Done), "an unread tab");
        // A failure alone is red; beside what wants the user it shows as that instead.
        assert_eq!(summary(&[tab(Some(Mark::Error))]), Some(Summary::Failed));
        assert_eq!(summary(&[tab(Some(Mark::Error)), tab(Some(Mark::Working))]), Some(Summary::Failed));
        assert_eq!(summary(&[tab(Some(Mark::Error)), tab(Some(Mark::Done))]), Some(Summary::Done));
        assert_eq!(summary(&[tab(Some(Mark::Error)), flagged(true, false)]), Some(Summary::Done));
        // A muted tab raises nothing.
        assert_eq!(summary(&[flagged(true, true)]), None);
        assert_eq!(summary(&[flagged(false, true), tab(Some(Mark::Error))]), Some(Summary::Failed));
        assert_eq!(summary(&[flagged(true, true), tab(Some(Mark::Error))]), Some(Summary::Failed));
        // A finish that has been seen produces no mark, so the summary clears.
        let mut a = Activity::default();
        a.load("s", "b", &json!({"records": [{"state": "done", "updated_at": at(10)}]}));
        let settings = Settings::default();
        let status = |seen| a.tab_status(&settings, ["b"], TabFlags::default(), None, |_, r| r.is_unseen(seen));
        assert_eq!(summary_mark([status(None)]), Some(Summary::Done));
        assert_eq!(summary_mark([status(parse_rfc3339(&at(10)))]), None);
    }

    #[test]
    fn only_a_blocked_program_supplies_the_tab_message() {
        let working = Record::parse(&json!({"state": "working", "msg": "Building"}));
        let blank = Record::parse(&json!({"state": "blocked", "msg": "  "}));
        let blocked = Record::parse(&json!({"state": "blocked", "msg": " Approve deploy? "}));
        let flags = TabFlags { unread: false, muted: true };
        assert_eq!(select_tab_status([&working, &blank], flags).message, None);
        assert_eq!(select_tab_status([&working, &blank, &blocked], flags).message.as_deref(), Some("Approve deploy?"));
    }

    #[test]
    fn a_tab_shows_the_least_far_along_of_its_most_urgent_programs() {
        let shown = |rs: &[&Record]| progress(rs.iter().copied()).map(|p| (p.percent, p.blocked));
        let (w5, w42, w100, w0) =
            (at_percent("working", 5), at_percent("working", 42), at_percent("working", 100), at_percent("working", 0));
        let spinning = record("working");
        assert_eq!(shown(&[]), None);
        assert_eq!(shown(&[&spinning]), None, "no percentage, no figure");
        assert_eq!(shown(&[&w42]), Some((42, false)));
        assert_eq!(shown(&[&w42, &w5]), Some((5, false)));
        assert_eq!(shown(&[&spinning, &w42]), Some((42, false)));
        assert_eq!(shown(&[&w0]), Some((0, false)), "0 is a figure, not a missing one");
        assert_eq!(shown(&[&w100]), Some((100, false)), "still working until it says done");
    }

    #[test]
    fn waiting_and_failing_come_before_progress() {
        let shown = |rs: &[&Record]| progress(rs.iter().copied()).map(|p| (p.percent, p.blocked));
        let w42 = at_percent("working", 42);
        let (blocked, blocked30) = (record("blocked"), at_percent("blocked", 30));
        let (error, done, idle) = (record("error"), record("done"), at_percent("idle", 80));
        assert_eq!(shown(&[&w42, &blocked]), None, "the waiting program's badge, with no figure of its own");
        assert_eq!(shown(&[&blocked, &w42]), None, "lower-priority work cannot supply the figure");
        assert_eq!(shown(&[&w42, &blocked30]), Some((30, true)));
        assert_eq!(shown(&[&w42, &error]), None);
        assert_eq!(shown(&[&w42, &done]), Some((42, false)), "a finish elsewhere in the tab ranks below work");
        assert_eq!(shown(&[&done]), None);
        assert_eq!(shown(&[&idle]), None);
    }

    fn status_sample(value: Value, seq: u64) -> StatusSample {
        StatusSample { value, seq, requested_at: Instant::now() }
    }

    #[test]
    fn sequenced_sampling_fills_in_other_records_without_replaying_old_edits() {
        let mut a = Activity::default();
        let report = changed("", json!({"state": "blocked"}));
        a.apply_sequenced_with_alert_filter("s", "b", "program_status_changed", &report, 12, |_| true);
        let old = json!({"records": [{"state": "working"}, {"id": "build", "state": "error"}]});
        a.load_sequenced("s", "b", &status_sample(old.clone(), 11));
        assert_eq!(a.terminals["b"].records[""].state, State::Blocked);
        assert_eq!(a.terminals["b"].records["build"].state, State::Error);
        let clear = json!({"ids": ["build"], "reason": "clear"});
        a.apply_sequenced_with_alert_filter("s", "b", "program_status_removed", &clear, 13, |_| true);
        a.load_sequenced("s", "b", &status_sample(old, 12));
        assert!(!a.terminals["b"].records.contains_key("build"));
    }

    #[test]
    fn a_sample_that_covers_an_exit_does_not_hide_its_inferred_finish() {
        let mut a = Activity::default();
        let old = json!({"records": [{"state": "working"}]});
        a.load_sequenced("s", "b", &status_sample(old, 11));
        a.load_sequenced("s", "b", &status_sample(json!({"records": []}), 13));
        assert_eq!(a.state("b"), None);
        let done = json!({"ids": [""], "reason": "foreground"});
        let (raw, _) = a.apply_sequenced_with_alert_filter("s", "b", "program_status_removed", &done, 13, |_| true);
        assert!(raw.unwrap().record.inferred);
        assert_eq!(a.state("b"), Some(State::Done));
    }

    #[test]
    fn a_sampled_exit_uses_the_same_report_time_as_a_live_exit() {
        let initial =
            status_sample(json!({"records": [{"state": "working", "updated_at": "2026-10-03T12:00:00Z"}]}), 11);
        let removed = json!({"ids": [""], "reason": "foreground"});
        for updated_at in ["2026-10-03T12:00:01Z", "2026-10-03T11:59:59Z"] {
            let report = changed("", json!({"state": "working", "progress": 80, "updated_at": updated_at}));
            for covered in [false, true] {
                let mut activity = Activity::default();
                activity.load_sequenced("s", "b", &initial);
                if covered {
                    activity.load_sequenced("s", "b", &status_sample(json!({"records": []}), 13));
                }
                activity.apply_sequenced_with_alert_filter("s", "b", "program_status_changed", &report, 12, |_| true);
                let (_, alert) = activity.apply_sequenced_with_alert_filter(
                    "s",
                    "b",
                    "program_status_removed",
                    &removed,
                    13,
                    |_| true,
                );
                assert_eq!(alert.unwrap().record.inferred_from, parse_rfc3339(updated_at));
            }
        }
    }

    #[test]
    fn a_sampled_exit_does_not_infer_a_finish_after_an_explicit_outcome() {
        let mut activity = Activity::default();
        activity.load_sequenced("s", "b", &status_sample(json!({"records": [{"state": "working"}]}), 11));
        activity.load_sequenced("s", "b", &status_sample(json!({"records": []}), 13));
        let report = changed("", json!({"state": "error"}));
        activity.apply_sequenced_with_alert_filter("s", "b", "program_status_changed", &report, 12, |_| true);
        let removed = json!({"ids": [""], "reason": "foreground"});
        let (raw, alert) =
            activity.apply_sequenced_with_alert_filter("s", "b", "program_status_removed", &removed, 13, |_| true);
        assert!(raw.is_none() && alert.is_none());
        assert_eq!(activity.state("b"), None);
    }

    #[test]
    fn a_fresh_read_replaces_what_events_since_dont_cover() {
        let mut a = Activity::default();
        a.apply("s", "gone", "program_status_changed", &changed("", json!({"state": "working"})));
        a.apply("s", "kept", "program_status_changed", &changed("", json!({"state": "working"})));
        a.load("t", "other", &json!({"records": [{"state": "working"}]}));
        a.stale();
        a.apply("s", "fresh", "program_status_changed", &changed("", json!({"state": "blocked"})));
        a.load("s", "slow", &json!({"records": [{"state": "working"}]}));
        a.sample_title("s", "slow", &json!({"title": "vim main.rs"}), 1, false);
        a.replace_session(
            "s",
            &[("kept".into(), Some(status_sample(json!({"records": []}), 0))), ("slow".into(), None)],
            true,
        );
        assert_eq!(a.title("slow"), Some("vim main.rs"));
        assert_eq!(a.state("slow"), Some(State::Working));
        assert_eq!(a.state("gone"), None);
        assert_eq!(a.state("kept"), None);
        assert_eq!(a.state("fresh"), Some(State::Blocked));
        assert_eq!(a.state("other"), Some(State::Working));
        a.retain_sessions(|s| s == "s");
        assert_eq!(a.state("other"), None);
    }

    #[test]
    fn closed_blocks_are_remembered_only_for_a_while() {
        let mut a = Activity::default();
        let then = Instant::now();
        a.forget_at("s", "old", then);
        assert!(a.is_closed_at("old", then + CLOSED_KEPT / 2));
        assert!(!a.is_closed_at("old", then + CLOSED_KEPT), "an expired mark no longer drops anything");
        a.forget_at("s", "new", then + CLOSED_KEPT * 2);
        assert!(!a.closed.contains_key("old"));
        assert!(a.closed.contains_key("new"));
    }

    #[test]
    fn a_reopened_session_takes_reads_for_its_blocks_again() {
        let front = json!({"foreground": {"pid": 7, "name": "sh", "cwd": "/home/test"}, "home": "/home/test"});
        let mut a = Activity::default();
        a.load_front("s", "b", &front, 1);
        a.forget_session("s");
        a.load_front("s", "b", &front, 2);
        a.sample_title("s", "b", &json!({"title": "late"}), 3, false);
        assert!(a.titles("b").is_none(), "a read from before the close stays out");

        a.reopen("b");
        a.load_front("s", "b", &front, 4);
        let name = crate::block_view::terminal_title(true, None, a.titles("b"), || None);
        assert_eq!(name.as_deref(), Some("sh ~"));
    }

    #[test]
    fn reopening_a_session_lifts_only_its_own_close_marks() {
        let front = json!({"foreground": {"pid": 7, "name": "sh", "cwd": "/home/test"}, "home": "/home/test"});
        let mut a = Activity::default();
        for (session, block) in [("s", "b1"), ("s", "b2"), ("other", "c")] {
            a.load_front(session, block, &front, 1);
        }
        a.forget_session("s");
        a.forget("other", "c");
        a.reopen_session("s");
        for block in ["b1", "b2", "c"] {
            a.load_front("s", block, &front, 2);
        }
        assert!(a.titles("b1").is_some() && a.titles("b2").is_some());
        assert!(a.titles("c").is_none(), "another session's closed block stays closed");
    }

    #[test]
    fn timestamps_parse_with_fractions_and_offsets() {
        let at = |s: &str| parse_rfc3339(s).map(|t| t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis());
        assert_eq!(at("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(at("2026-10-03T12:00:00Z"), Some(1_791_028_800_000));
        assert_eq!(at("2026-10-03T12:00:00.25Z"), Some(1_791_028_800_250));
        assert_eq!(at("2026-10-03T14:00:00+02:00"), Some(1_791_028_800_000));
        assert_eq!(at("2026-10-03T06:30:00-05:30"), Some(1_791_028_800_000));
        assert_eq!(at("2026-10-03t12:00:00.1234567891z"), Some(1_791_028_800_123));
        assert!(at("2026-02-28T23:59:59Z").is_some());
        assert_eq!(at("yesterday"), None);
    }

    #[test]
    fn malformed_timestamps_return_none_without_panicking() {
        for s in [
            "2026-12-01T09:30:00+0é00",
            "2026-12-01T09:30:00é0:00",
            "2026-12-01T09:30:00+05:é0",
            "2026-12-01T09:30:00+05:3é",
            "2026-12-01T09:30:00.é5Z",
            "2026-12-01T09:30:00.25éZ",
            "2026-12-01T09:30:00.Z",
            "2026-12-01T09:30:00+05-30",
            "2026-12-01T09:30:00++5:00",
            "2026-12-01T09:30:00+0500",
            "2026-12-01T09:30:00",
            "2026-é1-01T09:30:00Z",
            "2026-+1-01T09:30:00Z",
            "2026-12-01T09:30:0éZ",
            "2026-12-01T09:30:00😀",
        ] {
            assert_eq!(parse_rfc3339(s), None, "{s}");
        }
    }

    #[test]
    fn elapsed_takes_the_largest_unit() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let later = |s: u64| elapsed(Some(t0), t0 + Duration::from_secs(s));
        assert_eq!(later(0), "now");
        assert_eq!(later(59), "now", "under a minute is now");
        assert_eq!(later(60), "1m");
        assert_eq!(later(240), "4m");
        assert_eq!(later(3599), "59m");
        assert_eq!(later(7200), "2h");
        assert_eq!(later(3 * 86_400), "3d");
        // A server clock ahead of this one reads as just now.
        assert_eq!(elapsed(Some(t0 + Duration::from_secs(5)), t0), "now");
        assert_eq!(elapsed(None, t0), "");
    }

    #[test]
    fn a_row_says_the_session_by_priority_and_the_message_or_state_by_session() {
        let record = |state: &str, msg: Option<&str>, progress: Option<u8>| {
            let mut v = json!({"state": state});
            if let Some(m) = msg {
                v["msg"] = json!(m);
            }
            if let Some(p) = progress {
                v["progress"] = json!(p);
            }
            Record::parse(&v)
        };
        let detail = |r: &Record, grouping| detail(r, "status", grouping);
        use Grouping::{Priority, Session};
        // By priority every row names the session its tab is in.
        for r in [
            record("done", Some("Finished"), None),
            record("working", Some("Pushing"), Some(25)),
            record("blocked", Some("Approve deploy?"), None),
        ] {
            assert_eq!(detail(&r, Priority), "status");
        }
        // By session a done row reads Done, whatever the program said.
        assert_eq!(detail(&record("done", Some("Finished"), None), Session), "Done");
        assert_eq!(detail(&record("done", None, None), Session), "Done");
        // A working row shows its message, and its progress after it.
        assert_eq!(detail(&record("working", Some("Pushing"), Some(25)), Session), "Pushing · 25%");
        assert_eq!(detail(&record("working", Some("Building"), None), Session), "Building");
        assert_eq!(detail(&record("working", None, Some(80)), Session), "Working · 80%");
        assert_eq!(detail(&record("working", None, None), Session), "Working");
        // A blocked row is its message, and so is a failure's, when they gave one.
        assert_eq!(detail(&record("blocked", Some(" Approve deploy? "), None), Session), "Approve deploy?");
        assert_eq!(detail(&record("blocked", None, None), Session), "Blocked");
        assert_eq!(detail(&record("error", Some("Build failed"), None), Session), "Build failed");
        assert_eq!(detail(&record("error", None, None), Session), "Failed");
        assert_eq!(detail(&record("idle", None, None), Session), "Idle");
    }

    fn at(secs: u64) -> String {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs);
        let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
        let (days, rem) = (d.div_euclid(86_400), d.rem_euclid(86_400));
        // Back to a civil date, to write the timestamp the server would.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
    }

    #[test]
    fn a_state_keeps_its_start_while_reports_only_move_progress() {
        let mut a = Activity::default();
        let report = |state: &str, secs: u64| changed("", json!({"state": state, "updated_at": at(secs)}));
        a.apply("s", "b", "program_status_changed", &report("working", 10));
        a.apply("s", "b", "program_status_changed", &report("working", 70));
        let since = |a: &Activity| a.headline("b").and_then(|r| r.since);
        assert_eq!(since(&a), parse_rfc3339(&at(10)));
        a.apply("s", "b", "program_status_changed", &report("blocked", 90));
        assert_eq!(since(&a), parse_rfc3339(&at(90)));
        // A later full read of the same state keeps the start too.
        a.stale();
        a.load("s", "b", &json!({"records": [{"state": "blocked", "updated_at": at(200)}]}));
        assert_eq!(since(&a), parse_rfc3339(&at(90)));
    }

    #[test]
    fn overview_groups_by_state_newest_first_across_sessions() {
        let mut a = Activity::default();
        let report = |state: &str, app: &str, secs: u64| {
            changed(app, json!({"state": state, "app": app, "updated_at": at(secs)}))
        };
        a.apply("s1", "b1", "program_status_changed", &report("working", "cargo", 10));
        a.apply("s1", "b1", "program_status_changed", &report("idle", "shell", 10));
        a.apply("s2", "b2", "program_status_changed", &report("working", "make", 50));
        a.apply("s2", "b3", "program_status_changed", &report("blocked", "agent", 20));
        a.apply("s1", "b4", "program_status_changed", &report("error", "deploy", 5));
        a.apply("s2", "b5", "program_status_changed", &report("done", "test", 40));
        let names = |groups: &[(State, Vec<Entry>)]| -> Vec<(State, Vec<String>)> {
            groups.iter().map(|(s, v)| (*s, v.iter().map(|e| e.record.name().to_owned()).collect())).collect()
        };
        assert_eq!(
            names(&a.overview(|_| true)),
            [
                (State::Blocked, vec!["agent".to_owned()]),
                (State::Error, vec!["deploy".to_owned()]),
                (State::Working, vec!["make".to_owned(), "cargo".to_owned()]),
                (State::Done, vec!["test".to_owned()]),
            ]
        );
        let only_s1 = a.overview(|e| e.session == "s1");
        assert_eq!(
            names(&only_s1),
            [(State::Error, vec!["deploy".to_owned()]), (State::Working, vec!["cargo".to_owned()])]
        );
        assert!(a.overview(|_| false).is_empty());
    }

    #[test]
    fn by_session_ranks_hosts_sessions_and_tabs() {
        let mut a = Activity::default();
        let report = |state: &str, app: &str, secs: u64| {
            changed(app, json!({"state": state, "app": app, "updated_at": at(secs)}))
        };
        // Two hosts, each with two sessions, each with tabs out of the order
        // the records arrive in.
        a.apply("s1", "b1", "program_status_changed", &report("working", "cargo", 10));
        a.apply("s2", "b2", "program_status_changed", &report("working", "make", 50));
        a.apply("s2", "b3", "program_status_changed", &report("blocked", "agent", 20));
        a.apply("s1", "b4", "program_status_changed", &report("error", "deploy", 5));
        a.apply("s3", "b5", "program_status_changed", &report("done", "test", 40));
        a.apply("s4", "b6", "program_status_changed", &report("done", "fmt", 30));
        let place = |host: &str, host_rank: usize, session: &str, session_rank: usize, tab: usize| Place {
            host: host.to_owned(),
            host_rank,
            session: session.to_owned(),
            session_rank,
            tab,
        };
        // This Computer's `s1` is its first session, `s2` its second; another
        // host has `s3` and `s4`. `b4` sits in the second tab of `s1`, `b1`
        // in its first.
        let rows = a
            .overview(|_| true)
            .into_iter()
            .flat_map(|(_, entries)| entries)
            .map(|e| {
                let (host, host_rank, session_rank, tab) = match e.session {
                    "s1" => ("This Computer", 0, 0, if e.block == "b1" { 0 } else { 1 }),
                    "s2" => ("This Computer", 0, 1, if e.block == "b2" { 0 } else { 1 }),
                    "s3" => ("Build", 1, 0, 0),
                    _ => ("Build", 1, 1, 0),
                };
                (place(host, host_rank, e.session, session_rank, tab), e)
            })
            .collect();
        let grouped: Vec<(String, String, Vec<String>)> = by_session(rows)
            .into_iter()
            .map(|g| (g.host, g.session, g.entries.iter().map(|e| e.record.name().to_owned()).collect()))
            .collect();
        assert_eq!(
            grouped,
            [
                ("This Computer".to_owned(), "s1".to_owned(), vec!["cargo".to_owned(), "deploy".to_owned()]),
                ("This Computer".to_owned(), "s2".to_owned(), vec!["make".to_owned(), "agent".to_owned()]),
                ("Build".to_owned(), "s3".to_owned(), vec!["test".to_owned()]),
                ("Build".to_owned(), "s4".to_owned(), vec!["fmt".to_owned()]),
            ]
        );
        assert!(by_session(Vec::new()).is_empty());
    }

    #[test]
    fn words_name_what_a_tab_waits_for() {
        let blocked = |kind: &str| Record::parse(&json!({"state": "blocked", "kind": kind})).word();
        assert_eq!(blocked("permission"), Some("Needs approval"));
        assert_eq!(blocked("auth"), Some("Needs sign-in"));
        assert_eq!(blocked("mystery"), Some("Needs input"));
        assert_eq!(record("working").word(), None);
        assert_eq!(record("error").word(), Some("Failed"));
        for (kind, reason) in [
            (Some("permission"), "Waiting for permission"),
            (Some("question"), "Waiting for an answer"),
            (Some("auth"), "Waiting for sign-in"),
            (Some("mystery"), "Waiting for input"),
        ] {
            assert_eq!(Record::parse(&json!({"state": "blocked", "kind": kind})).waiting_reason(), reason);
        }
        assert_eq!(Record::parse(&json!({"state": "blocked"})).waiting_reason(), "Waiting for input");
    }

    #[test]
    fn sessions_keep_their_own_terminals() {
        let mut a = Activity::default();
        a.apply("s1", "b1", "program_status_changed", &changed("", json!({"state": "working"})));
        a.apply("s2", "b2", "program_status_changed", &changed("", json!({"state": "blocked"})));
        a.load("s2", "b3", &json!({"records": [{"state": "working"}]}));
        fn states(a: &Activity, s: &str) -> Vec<State> {
            let mut v: Vec<State> = a.session_headlines(s).map(|r| r.state).collect();
            v.sort();
            v
        }
        assert_eq!(states(&a, "s1"), [State::Working]);
        assert_eq!(states(&a, "s2"), [State::Working, State::Blocked]);
        a.forget_session("s2");
        assert!(states(&a, "s2").is_empty());
        // A list read before the block closed doesn't bring it back.
        a.load("s2", "b3", &json!({"records": [{"state": "working"}]}));
        assert_eq!(a.state("b3"), None);
    }

    #[test]
    fn working_arrival_fires_once_and_not_when_unblocked() {
        let mut a = Activity::default();
        let first =
            a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working", "app": "cargo"})));
        assert_eq!(first.map(|x| x.record.state), Some(State::Working));
        // Progress updates stay Working and do not re-emit Arrival.
        assert_eq!(
            a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working", "progress": 50}))),
            None
        );
        // Escalate to Blocked, then clear Blocked: dropping back to existing Working does not re-notify.
        let blocked = a.apply("s", "b", "program_status_changed", &changed("sub", json!({"state": "blocked"})));
        assert_eq!(blocked.map(|x| x.record.state), Some(State::Blocked));
        assert_eq!(a.apply("s", "b", "program_status_removed", &json!({"ids": ["sub"], "reason": "clear"})), None);
        assert_eq!(a.state("b"), Some(State::Working));
    }

    #[test]
    fn hidden_headlines_leave_eligible_live_progress_and_outcomes() {
        let mut a = Activity::default();
        a.load(
            "s",
            "b",
            &json!({"records": [
                {"id": "wait", "state": "blocked", "msg": "Wait for input"},
                {"id": "work", "state": "working", "progress": 45},
                {"id": "failed", "state": "error"}, {"id": "finish", "state": "done"}
            ]}),
        );
        let mut s = Settings { show_each_process_in_tabs: false, ..Settings::default() };
        s.blocked_rule.enabled = false;
        s.error_rule.enabled = false;
        let eligible = |r: &Record| crate::notify::activity_state_enabled(&s, r.state);
        let terminal = &a.terminals["b"];
        assert_eq!(terminal.headline().unwrap().state, State::Blocked);
        assert_eq!(terminal.headline_where(eligible).unwrap().progress, Some(45));
        assert_eq!(terminal.unseen_where(None, eligible).unwrap().state, State::Done);
        assert_eq!(a.tab_records(&s, &["b"], None)[0].state, State::Working);
        let status = a.tab_status(&s, ["b"], TabFlags::default(), None, |_, _| true);
        assert_eq!(status.mark, Some(TabStatusMark::Progress(45)));
        assert_eq!(status.message, None);
        s.working_rule.enabled = false;
        s.done_rule.enabled = false;
        let manual = TabFlags { unread: true, muted: true };
        assert_eq!(a.tab_status(&s, ["b"], manual, None, |_, _| true), manual.into());
    }

    #[test]
    fn alerts_rank_eligible_records_without_replaying_on_policy_change() {
        let mut a = Activity::default();
        let mut s = Settings::default();
        s.blocked_rule.enabled = false;
        let apply = |a: &mut Activity, s: &Settings, id, state| {
            a.apply_with_alert_filter("s", "b", "program_status_changed", &changed(id, json!({"state": state})), |r| {
                crate::notify::activity_state_enabled(s, r.state)
            })
        };
        let (raw, alert) = apply(&mut a, &s, "wait", "blocked");
        assert_eq!(raw.unwrap().record.state, State::Blocked);
        assert!(alert.is_none());
        let (raw, alert) = apply(&mut a, &s, "work", "working");
        assert!(raw.is_none());
        assert_eq!(alert.unwrap().record.state, State::Working);
        assert!(apply(&mut a, &s, "work", "working").1.is_none());
        s.blocked_rule.enabled = true;
        assert!(apply(&mut a, &s, "wait", "blocked").1.is_none());
        assert_eq!(a.state("b"), Some(State::Blocked));

        s.done_rule.enabled = false;
        let (raw, alert) = apply(&mut a, &s, "result", "done");
        assert_eq!(raw.unwrap().record.state, State::Done, "attention keeps a fresh hidden result");
        assert!(alert.is_none());
        s.done_rule.enabled = true;
        let (raw, alert) = a.apply_with_alert_filter(
            "s",
            "b",
            "program_status_removed",
            &json!({"ids": ["wait", "work"], "reason": "clear"}),
            |_| true,
        );
        assert_eq!(raw.unwrap().record.state, State::Done);
        assert!(alert.is_none(), "exposing an existing result is not a new report");
    }

    #[test]
    fn inferred_finish_uses_the_done_master_not_the_previous_status() {
        for done_enabled in [false, true] {
            let mut a = Activity::default();
            let mut s = Settings::default();
            s.working_rule.enabled = !done_enabled;
            s.done_rule.enabled = done_enabled;
            a.apply("s", "b", "program_status_changed", &changed("", json!({"state": "working"})));
            let (raw, alert) = a.apply_with_alert_filter(
                "s",
                "b",
                "program_status_removed",
                &json!({"ids": [""], "reason": "foreground"}),
                |r| crate::notify::activity_state_enabled(&s, r.state),
            );
            let raw = raw.unwrap().record;
            assert_eq!(raw.state, State::Done);
            assert!(raw.inferred);
            assert_eq!(alert.map(|a| a.record), done_enabled.then_some(raw));
        }
    }

    #[test]
    fn overview_with_idle_includes_idle_records_when_enabled() {
        let mut a = Activity::default();
        a.apply("s", "b1", "program_status_changed", &changed("w", json!({"state": "working", "app": "cargo"})));
        a.apply("s", "b2", "program_status_changed", &changed("i", json!({"state": "idle", "app": "bash"})));

        assert_eq!(a.overview_with_idle(false, |_| true).len(), 1);
        let with_idle = a.overview_with_idle(true, |_| true);
        assert_eq!(with_idle.len(), 2);
        assert_eq!(with_idle[1].0, State::Idle);
        assert_eq!(with_idle[1].1[0].record.name(), "bash");
    }

    /// The order preview.23 sends them in when an agent starts at a shell
    /// prompt and exits: its report can come before the foreground change.
    #[test]
    fn a_program_shows_while_it_is_in_front_and_goes_when_it_exits() {
        let shell = json!({"foreground": {"pid": 10, "name": "zsh", "argv0": "-zsh"}});
        let node = json!({
            "foreground": {"pid": 20, "name": "node", "argv0": "node", "script": "/u/bin/pi"},
            "ancestors": [{"pid": 10, "name": "zsh"}]
        });
        let report = changed("", json!({"state": "idle", "app": "pi", "owner": {"pid": 20, "name": "node"}}));
        let mut a = Activity::default();
        a.load_front("s", "b", &shell, 1);
        assert_eq!(a.program("b"), None);
        a.apply("s", "b", "program_status_changed", &report);
        assert_eq!(a.program("b"), None, "a report from a process not yet in front");
        a.apply_front("s", "b", &node, 2);
        assert_eq!(a.program("b"), Some(Program::Pi));
        // A read made before that event and answered after it is older.
        a.load_front("s", "b", &shell, 1);
        assert_eq!(a.program("b"), Some(Program::Pi));
        // The idle record outlives the program; the mark doesn't.
        a.apply_front("s", "b", &shell, 3);
        assert_eq!(a.program("b"), None);
        assert_eq!(a.terminals["b"].records[""].app.as_deref(), Some("pi"));
        // After a reconnect, a fresh read counts again.
        a.stale();
        a.load_front("s", "b", &node, 2);
        assert_eq!(a.program("b"), Some(Program::Pi));
        a.forget("s", "b");
        a.apply_front("s", "b", &node, 3);
        assert_eq!(a.program("b"), None, "a closed block stays closed");
    }

    #[test]
    fn title_process_uses_only_the_current_sample_and_prefers_foreground_cwd() {
        let mut a = Activity::default();
        let process = |a: &Activity| a.titles("b").unwrap().process.clone().unwrap();
        a.load_front(
            "s",
            "b",
            &json!({
                "home": " /home/test ",
                "foreground": {"pid": 11, "name": "python3", "script": "/bin/ report.py\u{7} ", "cwd": "/opt/job"},
                "child": {"pid": 10, "name": "bash", "cwd": "/home/test"},
            }),
            2,
        );
        assert_eq!(process(&a).name, "report.py");
        assert_eq!(process(&a).cwd.as_deref(), Some("/opt/job"));
        assert_eq!(a.terminals["b"].cwd.as_deref(), Some("/home/test"));

        let shell = |cwd| json!({"foreground": {"pid": 10, "name": "bash", "cwd": cwd}});
        a.apply_front("s", "b", &shell("/home/test/src"), 3);
        a.apply_front("s", "b", &shell("/home/test/src/same-pid"), 4);
        a.load_front("s", "b", &shell("/home/test/src"), 3);
        assert_eq!(process(&a).cwd.as_deref(), Some("/home/test/src/same-pid"));
        assert_eq!(process(&a).raw_cwd.as_deref(), Some("/home/test/src/same-pid"));
        a.stale();
        assert_eq!(process(&a).raw_cwd, None);

        a.apply_front("s", "b", &json!({"foreground": {"pid": 12, "name": "sleep"}}), 5);
        assert_eq!(process(&a).cwd, None);
        assert_eq!(process(&a).raw_cwd, None);
        assert_eq!(a.titles("b").unwrap().home.as_deref(), Some("/home/test"));
        a.apply_front(
            "s",
            "b",
            &json!({
                "foreground": {"pid": 12, "name": "sleep"},
                "child": {"pid": 9, "name": "login", "cwd": "/"},
                "ancestors": [{"pid": 10, "name": "bash", "cwd": "/home/test/src"}],
            }),
            6,
        );
        assert_eq!(process(&a).cwd.as_deref(), Some("/home/test/src"));
        a.apply_front("s", "b", &json!({"last_exit": {"pid": 12, "name": "sleep"}}), 7);
        a.load_front("s", "b", &shell("/home/test/src"), 6);
        assert!(a.titles("b").unwrap().process_sampled);
        assert!(a.titles("b").unwrap().process.is_none());
    }

    #[test]
    fn title_process_does_not_guess_from_child_or_last_exit() {
        for payload in [
            json!({"foreground": null, "child": {"pid": 5, "name": "bash"}}),
            json!({"foreground": null, "last_exit": {"pid": 5, "name": "bash"}}),
            json!({"foreground": {"pid": 5, "name": "/bin/login"}}),
            json!({"foreground": {"pid": 7}, "child": {"pid": 5, "name": "bash"}}),
        ] {
            assert_eq!(TitleProcess::parse(&payload), None);
        }
        let shell = TitleProcess::parse(&json!({
            "foreground": {"pid": 5}, "child": {"pid": 5, "name": "/bin/zsh", "argv0": "-zsh", "cwd": "/work"},
        }))
        .unwrap();
        assert!(shell.shell);
        assert_eq!(shell.name, "zsh");
        assert_eq!(shell.cwd.as_deref(), Some("/work"));
        for process in [
            json!({"pid": 5, "name": "python3", "argv0": "startup-command"}),
            json!({"pid": 5, "name": "Bash"}),
            json!({"pid": 5, "name": "bash", "script": "/work/build.sh"}),
        ] {
            assert!(!TitleProcess::parse(&json!({"foreground": process.clone(), "child": process})).unwrap().shell);
        }
    }

    #[test]
    fn title_control_pair_rebases_on_handoff_and_does_not_outlive_pruning() {
        let mut a = Activity::default();
        let title = json!({"title": "Shell", "owner": {"pid": 7, "name": "bash"}});
        a.sample_title("s", "b", &title, 120, false);
        a.replace_session("s", &[], false);
        a.carry_mirror_title("s", "b", Some("Other".into()));
        a.stale();
        let pair = a.titles("b").unwrap().control.as_ref().unwrap();
        assert_eq!(pair.text, "Shell");
        assert_eq!(pair.owner.as_ref().unwrap().pid, 7);
        a.sample_title("other", "b", &json!({"title": "Not this session"}), 1, false);
        assert_eq!(a.title("b"), Some("Shell"));
        a.sample_title("s", "b", &json!({"title": "Unknown now"}), 1, false);
        let pair = a.titles("b").unwrap().control.as_ref().unwrap();
        assert_eq!(pair.text, "Unknown now");
        assert_eq!(pair.owner, None);
        a.forget("s", "b");
        a.sample_title("s", "b", &title, 121, false);
        assert!(a.titles("b").is_none());
    }

    #[test]
    fn runtime_mark_yields_to_known_program_and_clears() {
        let mut a = Activity::default();
        let check = |a: &Activity, program: Option<Program>| {
            assert_eq!(a.program("b"), program);
            assert_eq!(a.tab_mark("b"), program.map(TabMark::Known));
        };
        let repl = json!({"foreground": {"pid": 11, "name": "deno", "argv0": "deno"}});
        a.apply_front("s", "b", &repl, 1);
        check(&a, Some(Program::Deno));

        let script = json!({"foreground": {"pid": 12, "name": "deno", "argv0": "deno", "script": "/lab/prettier"}});
        a.apply_front("s", "b", &script, 2);
        check(&a, Some(Program::Prettier));

        let report = changed("", json!({"state": "working", "app": "fzf", "owner": {"pid": 12, "name": "deno"}}));
        a.apply("s", "b", "program_status_changed", &report);
        check(&a, Some(Program::Fzf));

        let shell = json!({"foreground": {"pid": 10, "name": "sh", "argv0": "/bin/sh"}});
        a.apply_front("s", "b", &shell, 3);
        check(&a, None);
    }

    #[test]
    fn shell_roles_follow_the_foreground_sample_not_pagers_or_reports() {
        use crate::shell_roles::ShellRole;

        for (name, role) in [("man", ShellRole::Manual), ("journalctl", ShellRole::Log)] {
            let mut a = Activity::default();
            let shell = json!({"pid": 10, "name": "bash"});
            let command = json!({"pid": 20, "name": name});
            let direct = json!({"foreground": command, "ancestors": [shell]});
            a.load_front("s", "b", &direct, 1);
            assert_eq!(a.tab_mark("b"), Some(TabMark::Shell(role)));
            assert_eq!(a.titles("b").unwrap().process.as_ref().unwrap().name, name);

            let pager = json!({"foreground": {"pid": 30, "name": "less"}, "ancestors": [command, shell]});
            a.apply_front("s", "b", &pager, 2);
            assert_eq!(a.tab_mark("b"), None);
            a.apply_front("s", "b", &direct, 3);
            assert_eq!(a.tab_mark("b"), Some(TabMark::Shell(role)));

            a.apply_front("s", "b", &json!({"foreground": shell, "last_exit": command}), 4);
            a.load_front("s", "b", &direct, 3);
            for owner in [command, shell] {
                let report = changed("", json!({"state": "idle", "app": name, "owner": owner}));
                a.apply("s", "b", "program_status_changed", &report);
                assert_eq!(a.tab_mark("b"), None, "neither a stale nor an owned app report establishes a role");
            }
        }
    }

    #[test]
    fn a_newer_process_read_clears_the_icon_before_the_exit_event_arrives() {
        use crate::shell_roles::ShellRole;

        let shell = json!({"foreground": {"pid": 10, "name": "bash"}});
        let command = json!({"foreground": {"pid": 20, "name": "sleep"}});
        let mut a = Activity::default();
        a.load_front("s", "b", &command, 0);
        a.load_front("s", "b", &shell, 0);
        assert_eq!(a.tab_mark("b"), None, "unsequenced reads count before the first event");
        assert!(a.apply_front("s", "b", &command, 0));
        a.load_front("s", "b", &shell, 0);
        assert_eq!(a.tab_mark("b"), Some(TabMark::Shell(ShellRole::Sleep)), "unsequenced events beat reads");
        assert!(a.apply_front("s", "b", &command, 2));
        a.load_front("s", "b", &shell, 4);
        assert!(!a.apply_front("s", "b", &shell, 3));
        assert_eq!(a.tab_mark("b"), None);
        assert_eq!(a.titles("b").unwrap().process.as_ref().unwrap().name, "bash");

        assert!(a.apply_front("s", "b", &command, 10));
        assert!(a.apply_front("s", "b", &shell, 0));
        a.load_front("s", "b", &command, 9);
        a.load_front("s", "b", &command, 10);
        assert_eq!(a.tab_mark("b"), None, "an unsequenced exit preserves the read watermark");
        assert_eq!(a.titles("b").unwrap().process.as_ref().unwrap().name, "bash");
        a.load_front("s", "b", &command, 11);
        assert_eq!(a.tab_mark("b"), Some(TabMark::Shell(ShellRole::Sleep)));
    }

    #[test]
    fn every_kind_of_program_evidence_outweighs_a_shell_role() {
        use crate::shell_roles::ShellRole;

        let mark = |front: Value, ancestor: Value| {
            let mut a = Activity::default();
            a.load_front("s", "b", &json!({"foreground": front, "ancestors": [ancestor]}), 1);
            a.tab_mark("b")
        };
        let sleep = json!({"pid": 11, "name": "sleep"});
        for (name, program) in [
            ("node", Program::Node),
            ("bun", Program::Bun),
            ("swift", Program::Swift),
            ("julia", Program::Julia),
            ("crystal", Program::Crystal),
            ("dart", Program::Dart),
            ("dotnet", Program::Dotnet),
            ("Rscript", Program::R),
            ("lua", Program::Lua),
            ("pi", Program::Pi),
        ] {
            let parent = json!({"pid": 10, "name": name});
            assert_eq!(mark(sleep.clone(), parent), Some(TabMark::Known(program)), "{name}");
        }
        for (name, program) in [("htop", Program::Htop), ("btop", Program::Btop), ("curl", Program::Curl)] {
            assert_eq!(mark(json!({"pid": 12, "name": name}), sleep.clone()), Some(TabMark::Known(program)));
        }
        for (name, script, program) in [
            ("bash", "/lab/git", Program::Git),
            ("node", "/lab/prettier", Program::Prettier),
            ("node", "/lab/node_modules/@openai/codex/bin/run.js", Program::Codex),
            ("python3", "/lab/bin/hermes", Program::Hermes),
        ] {
            let parent = json!({"pid": 10, "name": name, "script": script});
            assert_eq!(mark(sleep.clone(), parent), Some(TabMark::Known(program)), "{script}");
        }
        for (name, program) in [("goose", Program::Goose), ("hermes", Program::Hermes)] {
            let parent = json!({"pid": 10, "name": name});
            assert_eq!(mark(sleep.clone(), parent.clone()), Some(TabMark::Shell(ShellRole::Sleep)));
            let mut a = Activity::default();
            let sample = json!({"foreground": sleep, "ancestors": [parent]});
            a.load_front("s", "b", &sample, 1);
            let report = changed("", json!({"state": "working", "app": name, "owner": parent}));
            a.apply("s", "b", "program_status_changed", &report);
            assert_eq!(a.tab_mark("b"), Some(TabMark::Known(program)));
            a.apply_front("s", "b", &json!({"foreground": sleep}), 2);
            assert_eq!(a.tab_mark("b"), Some(TabMark::Shell(ShellRole::Sleep)));
        }
    }

    #[test]
    fn known_programs_replace_the_terminal_icon() {
        let shell = json!({"foreground": {"pid": 10, "name": "zsh", "argv0": "-zsh"}});
        let pager = json!({"foreground": {"pid": 30, "name": "pager", "argv0": "pager"}});
        let kubectl = json!({"foreground": {"pid": 32, "name": "kubectl", "argv0": "kubectl"}});
        let wrapper = json!({"foreground": {"pid": 33, "name": "bash", "argv0": "sh"}});
        let pi = json!({"foreground": {"pid": 31, "name": "node", "argv0": "node", "script": "/u/bin/pi"}});
        let report = |app: &str, pid: u64, name: &str| {
            changed("", json!({"state": "working", "app": app, "owner": {"pid": pid, "name": name}}))
        };
        let mut a = Activity::default();
        a.apply_front("s", "b", &pager, 1);
        a.apply("s", "b", "program_status_changed", &report("pager", 30, "pager"));
        assert_eq!(a.tab_mark("b"), None, "an unknown app keeps the terminal icon");
        assert_eq!(a.program("b"), None, "the header keeps its terminal glyph");
        a.apply_front("s", "b", &shell, 2);
        assert_eq!(a.tab_mark("b"), None);
        // A program added to the table gets its mark from its process name.
        a.apply_front("s", "b", &kubectl, 3);
        assert_eq!(a.tab_mark("b"), Some(TabMark::Known(Program::Kubectl)));
        // An owned report naming a program the table knows wins for a
        // wrapper whose own name says nothing.
        a.apply_front("s", "b", &wrapper, 4);
        a.apply("s", "b", "program_status_changed", &report("git", 33, "bash"));
        assert_eq!(a.tab_mark("b"), Some(TabMark::Known(Program::Git)));
        // Back at an idle shell the mark goes, whatever the records keep.
        a.apply_front("s", "b", &shell, 5);
        assert_eq!(a.tab_mark("b"), None);
        a.apply_front("s", "b", &pi, 6);
        a.apply("s", "b", "program_status_changed", &report("pi", 31, "node"));
        assert_eq!(a.tab_mark("b"), Some(TabMark::Known(Program::Pi)));
    }
}
