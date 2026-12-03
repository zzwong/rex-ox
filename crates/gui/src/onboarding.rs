//! The first-run walkthrough. It is an ordinary Rex session, labeled as the
//! Rex app labels it, whose only pane is an onboarding block; the pages below
//! are drawn over that pane, and the block keeps the step so it survives a
//! window closing and opening again.

use std::{
    fs,
    future::Future,
    io,
    path::{Path, PathBuf},
};

mod appearance;

pub(crate) use appearance::ThemeStrip;

use anyhow::Context as _;
use gpui_kit::{prelude::*, *};
use rex_core::{
    control,
    session::{
        self,
        create::{Create, CreateSession, Direction, InitialWindow, NewSplit, Side, is_create_unconfirmed},
    },
};
use serde_json::{Value, json};

use crate::icons::{IconName, icon, sized};

use crate::{
    agents::{MIGRATION_AGENTS, SkillStatus, agent_program},
    settings::{ColorScheme, Settings, ToolbarLayout},
    settings_window::kit,
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{Command, Msg, Workspace, allows_startup_argv, shell_creation_error, write_explicit_clipboard},
};

/// The flavor of the block the walkthrough's pages are drawn over.
pub const FLAVOR: &str = "com.superlogical.onboarding.onboarding";
/// The session the walkthrough shows in, as the Rex app names it.
pub const SESSION_LABEL: &str = "Onboarding";
/// The walkthrough's steps, in the order they go. Empty is the first.
pub const STEPS: [&str; 5] = ["", "appearance", "agents", "migrate", "finish"];
/// What the migration page hands a coding agent.
// The settings file's path is split across two literals because the guard on
// LIVE_SETTINGS_FIELDS reads every "settings." in the app's source as a field
// access, and would take it for one.
pub const MIGRATE_PROMPT: &str = "Help me move my terminal setup to Rex. Look for my existing terminal and \
multiplexer configuration, such as ~/.config/ghostty/config, ~/.config/kitty/kitty.conf, ~/.config/wezterm, \
~/.config/alacritty and ~/.tmux.conf. Summarize the font, theme and key bindings I use, then bring over whatever Rex \
supports. rex-gui keeps its font, theme and shortcut settings in ~/.config/rex-gui/settings.json, and \
`rex --help` lists what the Rex CLI can do. Show me each change and ask me before you write any file.";

/// Whether a block is the walkthrough's.
pub fn is_onboarding(block: &Value) -> bool {
    rex_core::block_view::View::for_kind(block["flavor"].as_str()) == rex_core::block_view::View::Onboarding
}

/// The user's first name, from their GECOS field in /etc/passwd.
pub fn first_name(passwd: &str, user: &str) -> Option<String> {
    let line = passwd.lines().find(|l| l.split(':').next() == Some(user))?;
    let gecos = line.split(':').nth(4)?;
    gecos.split(',').next().unwrap_or_default().split_whitespace().next().map(str::to_owned)
}

/// What the walkthrough's tab is called.
pub fn tab_title(first: Option<&str>) -> String {
    match first {
        Some(first) => format!("Welcome, {first}"),
        None => "Welcome".to_owned(),
    }
}

/// The step after `step`. The last step stays, and a step this client doesn't
/// know is the first one.
pub fn next(step: &str) -> &'static str {
    match STEPS.iter().position(|s| *s == step) {
        Some(at) => STEPS[(at + 1).min(STEPS.len() - 1)],
        None => "",
    }
}

/// The step before `step`. The first stays, and a step this client doesn't
/// know is the first one.
pub fn prev(step: &str) -> &'static str {
    match STEPS.iter().position(|s| *s == step) {
        Some(at) => STEPS[at.saturating_sub(1)],
        None => "",
    }
}

fn agents_setup_naming(status: &Result<SkillStatus, String>, settings: &Settings) -> Option<bool> {
    // Onboarding can still attempt setup when it can't confirm a first install.
    status.as_ref().ok()?.default_setup_naming(settings).ok().flatten()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MigrationChoice {
    Agent(&'static str),
    Skip,
}

#[derive(Default)]
pub(crate) struct Migration {
    choice: Option<MigrationChoice>,
    launching: bool,
    notice: Option<MigrationNotice>,
    split_without_view: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MigrationNotice {
    Started(&'static str),
    Unconfirmed,
}

impl MigrationNotice {
    fn read(path: &Path) -> io::Result<Self> {
        let saved = fs::read_to_string(path)?;
        Ok(MIGRATION_AGENTS.into_iter().find(|id| *id == saved).map_or(Self::Unconfirmed, Self::Started))
    }

    fn text(self) -> String {
        match self {
            Self::Started(agent) => format!("{} was already started for this walkthrough.", agent_name(agent)),
            Self::Unconfirmed => {
                "A migration agent may already have started. Rex will not launch another for this walkthrough."
                    .to_owned()
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MigrationPage<'a> {
    local: bool,
    status: Option<&'a Result<SkillStatus, String>>,
    agy: Option<bool>,
}

fn agent_name(id: &str) -> &'static str {
    agent_program(id).map_or("Agent", |p| p.name())
}

pub(crate) const REMOTE_MIGRATION_CAPTION: &str =
    "Agents start from here only on this computer's server. Copy the prompt to use one anywhere.";
const SKIP_MIGRATION_LEAD: &str = "Using another agent?";

impl<'a> MigrationPage<'a> {
    pub(crate) fn new(
        destination: &str,
        local_server: &str,
        status: Option<&'a Result<SkillStatus, String>>,
        agy: Option<bool>,
    ) -> Self {
        Self { local: allows_startup_argv(destination, local_server), status, agy }
    }

    pub(crate) fn agent_note(self, id: &str) -> Option<&'static str> {
        if !self.local {
            return None;
        }
        let found = if id == "agy" {
            self.agy
        } else {
            match self.status {
                None => None,
                Some(Err(_)) => return Some("Could not check"),
                Some(Ok(status)) => Some(status.harnesses.iter().any(|h| h.id == id && h.detected)),
            }
        };
        match found {
            None => Some("Checking…"),
            Some(true) => None,
            Some(false) => Some("Not found"),
        }
    }

    pub(crate) fn agent_enabled(self, id: &str) -> bool {
        self.local && self.agent_note(id).is_none()
    }

    pub(crate) fn caption(self, choice: Option<MigrationChoice>) -> &'static str {
        if !self.local {
            REMOTE_MIGRATION_CAPTION
        } else if choice == Some(MigrationChoice::Skip) {
            "Using another agent? Copy the prompt and run it any time, in a Rex terminal or any other."
        } else {
            "The selected agent looks for your terminal and multiplexer configuration and brings over what Rex \
             supports. It shows each change and asks before writing a file."
        }
    }

    pub(crate) fn can_continue(self, choice: Option<MigrationChoice>) -> bool {
        match choice {
            Some(MigrationChoice::Skip) => true,
            Some(MigrationChoice::Agent(id)) => self.agent_enabled(id),
            None => false,
        }
    }

    pub(crate) fn split(self, session: &str, block: &str, agent: &str) -> Option<NewSplit> {
        if !self.agent_enabled(agent) {
            return None;
        }
        let argv = match agent {
            "claude" | "codex" | "pi" => vec![agent.to_owned(), MIGRATE_PROMPT.to_owned()],
            "opencode" => vec![agent.to_owned(), "--prompt".to_owned(), MIGRATE_PROMPT.to_owned()],
            "agy" => vec![agent.to_owned(), "-i".to_owned(), MIGRATE_PROMPT.to_owned()],
            _ => return None,
        };
        let mut layout = session::shell_layout_with_command(None, Some(&argv));
        // The agent can be on PATH only after the login shell reads its interactive startup files.
        layout["block"]["options"]["interactive"] = json!(true);
        let mut split = NewSplit::new(session, layout, Direction::Horizontal, Side::After);
        split.anchor_id = Some(block.to_owned());
        split.focus = Some(true);
        Some(split)
    }
}

fn migration_path(state_dir: &Path, block: &str) -> io::Result<PathBuf> {
    if block.is_empty() || !block.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_')) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid onboarding block ID"));
    }
    Ok(state_dir.join("onboarding-migrations").join(block))
}

#[derive(Debug)]
enum MigrationLaunch {
    AlreadyReserved(MigrationNotice),
    Started(Option<Value>),
    Failed { error: anyhow::Error, notice: Option<MigrationNotice> },
}

async fn launch_migration(
    path: &Path,
    agent: &'static str,
    create: impl Future<Output = anyhow::Result<()>>,
    read_view: impl Future<Output = anyhow::Result<Value>>,
) -> anyhow::Result<MigrationLaunch> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).context("Could not prepare migration launch")?;
    }
    // Claim before sending so concurrent windows, reopen, and unknown outcomes cannot launch again.
    match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Ok(MigrationLaunch::AlreadyReserved(
                MigrationNotice::read(path).unwrap_or(MigrationNotice::Unconfirmed),
            ));
        }
        Err(e) => return Err(e).context("Could not record migration launch"),
    }

    if let Err(error) = create.await {
        let unknown = is_create_unconfirmed(&error);
        let code = control::rpc_error_code(&error).map(str::to_owned);
        let mut error = if unknown {
            error.context("Migration pane creation outcome unknown")
        } else {
            shell_creation_error(NewSplit::METHOD, true, error)
        };
        if let Some(code) = code.filter(|_| control::creation_refusal_message(&error).is_none()) {
            error = anyhow::anyhow!("{error} ({code})");
        }
        let notice = if unknown {
            Some(MigrationNotice::Unconfirmed)
        } else if let Err(e) = fs::remove_file(path)
            && e.kind() != io::ErrorKind::NotFound
        {
            error = anyhow::anyhow!("{error}. Could not clear the launch reservation: {e}");
            Some(MigrationNotice::Unconfirmed)
        } else {
            None
        };
        return Ok(MigrationLaunch::Failed { error, notice });
    }

    // A failed write leaves the original claim in place; only the name is unavailable on reopen.
    let _ = fs::write(path, agent);
    let view = read_view.await.ok().map(session::unwrap_view);
    Ok(MigrationLaunch::Started(view))
}

const LAYOUT_CHOICES: &[(&str, &str, ToolbarLayout)] = &[
    ("onboarding-layout-above", "Above", ToolbarLayout::Above),
    ("onboarding-layout-below", "Below", ToolbarLayout::Below),
    ("onboarding-layout-left", "Left Side", ToolbarLayout::Left),
    ("onboarding-layout-right", "Right Side", ToolbarLayout::Right),
];

/// A handler for a button or link.
type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A 64px tile with the step's mark in it.
fn hero(theme: &Theme, glyph: IconName) -> AnyElement {
    div()
        .w(px(64.0))
        .h(px(64.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(16.0))
        .bg(color(theme.accent))
        .text_color(theme.on_accent())
        .child(sized(glyph, 32.0))
        .into_any_element()
}

fn heading(theme: &Theme, text: &str) -> AnyElement {
    div()
        .text_size(px(26.0))
        // The UI font has no bold face here; semibold is the heaviest it draws.
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme.text))
        .text_center()
        .child(text.to_owned())
        .into_any_element()
}

fn subtitle(theme: &Theme, text: &str) -> AnyElement {
    div()
        .text_size(px(15.0))
        .text_color(color(theme.muted))
        .text_center()
        .max_w(px(460.0))
        .child(text.to_owned())
        .into_any_element()
}

const CARD_PADDING: f32 = 18.0;

fn card(theme: &Theme, children: Vec<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .p(px(CARD_PADDING))
        .rounded(px(12.0))
        .bg(color(theme.raised))
        .children(children)
        .into_any_element()
}

/// A pill button. Without a click it's the disabled form: dimmed and inert.
fn pill(id: &'static str, label: String, theme: &Theme, accent: bool, on_click: Option<Click>) -> AnyElement {
    let (bg, ink) = if accent { (theme.accent, theme.on_accent()) } else { (theme.chrome, color(theme.text)) };
    let button = div()
        .id(id)
        .h(px(34.0))
        .px(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(17.0))
        .bg(color(bg))
        .text_color(ink)
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label);
    let button = match on_click {
        Some(on_click) => button.cursor_pointer().hover(|s| s.opacity(0.9)).on_click(on_click),
        None => button.opacity(0.55),
    };
    crate::bounds::watching(button, id).into_any_element()
}

/// Five agents, a divider and Skip fit on one row of the migration card at
/// these sizes, with the card at `MIGRATE_WIDTH`.
const MIGRATION_TILE: f32 = 88.0;
const MIGRATION_GAP: f32 = 10.0;
const MIGRATE_WIDTH: f32 = 640.0;

/// A migration choice's face inside a hairline: `ground` lit from the top,
/// or no ground at all.
fn migration_face(ground: Option<u32>, theme: &Theme) -> Div {
    let face = div()
        .w_full()
        .h(px(64.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(12.0))
        .border_1()
        .border_color(kit::hairline(theme));
    match ground {
        Some(ground) => face.bg(linear_gradient(
            180.0,
            linear_color_stop(color(mix(ground, 0xffffff, 0.12)), 0.0),
            linear_color_stop(color(ground), 1.0),
        )),
        None => face,
    }
}

/// An agent's mark on its brand's ground, or on the off tile's grey when it
/// can't be started from here.
fn agent_face(id: &str, enabled: bool, theme: &Theme) -> Div {
    let program = agent_program(id);
    let (ground, ink) = match program.and_then(crate::marks::badge) {
        Some((ground, ink)) if enabled => (ground, color(ink)),
        _ => (kit::OFF_TILE, alpha(0xffffff, 0.7)),
    };
    migration_face(Some(ground), theme).children(program.map(|p| crate::marks::icon(p, 32.0).text_color(ink)))
}

fn migration_tile(
    id: impl Into<SharedString>,
    label: &'static str,
    face: Div,
    note: Option<&'static str>,
    selected: bool,
    theme: &Theme,
    on_click: Option<Click>,
) -> AnyElement {
    let ring = div()
        .w_full()
        .rounded(px(17.0))
        .border_2()
        .border_color(color(if selected { theme.accent } else { theme.raised }))
        .p(px(3.0))
        .child(face);
    let id = id.into();
    let tile = div()
        .id(id.clone())
        .w(px(MIGRATION_TILE))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.0))
        .text_size(px(12.0))
        .text_center()
        .text_color(color(if selected { theme.text } else { theme.muted }))
        .child(ring)
        .child(div().font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(label))
        .children(note.map(|note| div().text_size(px(11.0)).child(note)));
    let tile = match on_click {
        Some(on_click) => tile.cursor_pointer().hover(|s| s.opacity(0.9)).on_click(on_click),
        None => tile,
    };
    crate::bounds::watching(tile, id).into_any_element()
}

fn primary(
    id: &'static str,
    label: impl Into<String>,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    pill(id, label.into(), theme, true, Some(Box::new(on_click)))
}

fn secondary(
    id: &'static str,
    label: impl Into<String>,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    pill(id, label.into(), theme, false, Some(Box::new(on_click)))
}

fn link(
    id: &'static str,
    label: &'static str,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let link = div()
        .id(id)
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(color(theme.accent))
        .hover(|s| s.opacity(0.9))
        .on_click(on_click)
        .child(label);
    crate::bounds::watching(link, id).into_any_element()
}

fn control_label(theme: &Theme, label: &str) -> Div {
    div().text_size(px(12.0)).text_color(color(theme.muted)).child(label.to_owned())
}

/// A labelled row of controls in a card.
fn control_row(theme: &Theme, label: &str, controls: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(control_label(theme, label))
        .child(div().flex().flex_row().flex_wrap().items_center().gap(px(8.0)).children(controls))
        .into_any_element()
}

/// The keycaps a hint splits into, read the way `Chord::parse` reads a
/// chord: a trailing `+` is the key itself, as in `Ctrl++`.
fn keycap_parts(hint: &str) -> impl Iterator<Item = &str> {
    let (mods, key) = match hint.strip_suffix("++") {
        Some(rest) => (rest, "+"),
        None => hint.rsplit_once('+').unwrap_or(("", hint)),
    };
    mods.split('+').filter(|part| !part.is_empty()).chain(std::iter::once(key)).filter(|part| !part.is_empty())
}

fn keycaps(theme: &Theme, hint: &str) -> AnyElement {
    let mut row = div().flex().flex_row().items_center().gap(px(4.0));
    for part in keycap_parts(hint) {
        row = row.child(
            div()
                .min_w(px(24.0))
                .h(px(23.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .bg(color(theme.chrome))
                .text_size(px(12.0))
                .child(part.to_owned()),
        );
    }
    row.into_any_element()
}

impl Workspace {
    /// The session the walkthrough shows in, if the server has one.
    pub fn onboarding_session(&self) -> Option<String> {
        self.sessions.entries.iter().find(|s| s.label == SESSION_LABEL).map(|s| s.id.clone())
    }

    /// Shows the walkthrough, creating its session on the first run. The
    /// session it was opened from is where finishing returns to.
    pub fn start_onboarding(&mut self) {
        self.onboarding_themes.reset();
        if let Some(id) = self.onboarding_session() {
            if id != self.session_id {
                self.onboarding_return = Some(self.session_id.clone());
            }
            self.switch_to(id);
            return;
        }
        if self.ctl.is_none() || self.is_switching() {
            return;
        }
        self.choose_switch_target();
        if !self.sessions.entries.iter().any(|s| s.id == self.session_id && s.label == SESSION_LABEL) {
            self.onboarding_return = Some(self.session_id.clone());
        }
        let user = std::env::var("USER").unwrap_or_default();
        let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
        let label = tab_title(first_name(&passwd, &user).as_deref());
        let input = CreateSession {
            label: Some(SESSION_LABEL.into()),
            initial_windows: Some(vec![InitialWindow {
                window_label: Some(label),
                layout: json!({"block": {"flavor": FLAVOR, "label": "Get Started with Rex"}}),
            }]),
        };
        self.spawn_session_creation(input, false);
    }

    /// Leaves the walkthrough for good: the session it came from, else any
    /// other one, else a new one.
    pub fn finish_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.onboarding_themes.reset();
        self.settings.onboarded = true;
        self.save_settings(window, cx);
        // A terminal opened beside the walkthrough may be running the agent
        // doing the migration, so only the walkthrough's own pane goes.
        let walkthrough: Vec<String> = session::blocks(&self.view)
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str().map(str::to_owned))
            .collect();
        let others = session::blocks(&self.view).any(|b| !is_onboarding(b));
        // A confirmed split can outlive a failed view refresh. Do not destroy its session from a stale view.
        let split_without_view =
            walkthrough.iter().any(|id| self.onboarding_migration.get(id).is_some_and(|m| m.split_without_view));
        if (others || split_without_view) && !walkthrough.is_empty() {
            let s = self.session_id.clone();
            for block in walkthrough {
                self.call("block.close", json!({"session_id": s, "block_id": block}));
            }
            self.onboarding_return = None;
            cx.notify();
            return;
        }
        let onboarding = if self.sessions.entries.iter().any(|s| s.id == self.session_id && s.label == SESSION_LABEL) {
            Some(self.session_id.clone())
        } else {
            self.onboarding_session()
        };
        let target =
            self.onboarding_return.take().filter(|id| self.sessions.position(id).is_some()).or_else(|| {
                self.sessions.entries.iter().map(|s| s.id.clone()).find(|id| Some(id) != onboarding.as_ref())
            });
        // The session goes once the switch away has landed, so it's never
        // the shown session when it closes.
        self.onboarding_done = onboarding;
        match target {
            Some(id) => self.switch_to(id),
            None => self.new_session(),
        }
        cx.notify();
    }

    /// Moves the walkthrough and remembers the step without waiting for the
    /// server to say it changed.
    fn set_onboarding_step(&mut self, block: &str, step: &str, cx: &mut Context<Self>) {
        self.onboarding_steps.insert(block.to_owned(), step.to_owned());
        let session = self.session_id.clone();
        self.call(
            "com.superlogical.onboarding.set_step",
            json!({"session_id": session, "block_id": block, "args": {"step": step}}),
        );
        cx.notify();
    }

    /// Asks the walkthrough for the step of any of its blocks seen for the
    /// first time, which is where a reopened window picks it up.
    pub fn read_onboarding_steps(&mut self) {
        let Some(ctl) = self.ctl.clone() else { return };
        let blocks: Vec<String> = session::blocks(&self.view)
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str())
            .filter(|b| !self.onboarding_steps.contains_key(*b))
            .map(str::to_owned)
            .collect();
        for block in blocks {
            let (ctl, tx, session) = (ctl.clone(), self.msg_tx.clone(), self.session_id.clone());
            self.rt.spawn(async move {
                let payload = json!({"session_id": session, "block_id": block, "args": {}});
                let Ok(step) = ctl.call("com.superlogical.onboarding.state", payload).await else { return };
                let step = step["step"].as_str().unwrap_or_default().to_owned();
                let _ = tx.send(Msg::OnboardingStep { block, step });
            });
        }
    }

    /// The walkthrough's own report that it moved.
    pub fn onboarding_step_changed(&mut self, ev: &Value, cx: &mut Context<Self>) {
        let Some(block) = ev["block_id"].as_str() else { return };
        let step = ev["payload"]["step"].as_str().unwrap_or_default().to_owned();
        self.onboarding_steps.insert(block.to_owned(), step);
        cx.notify();
    }

    /// The walkthrough's pages, over the pane its block is drawn in.
    pub fn onboarding_overlay(
        &mut self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (block, pane) = session::blocks(&self.view)
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str())
            .find_map(|b| self.painted_bounds(b).map(|r| (b.to_owned(), r)))?;
        let inset = self.pane_inset(&block, pane);
        let rect = Bounds {
            origin: point(pane.origin.x - frame_origin.x, pane.origin.y - frame_origin.y + px(inset)),
            size: size(pane.size.width, (pane.size.height - px(inset)).max(px(0.0))),
        };
        let page = self.onboarding_page(&block, theme, cx);
        Some(
            div()
                .absolute()
                .left(rect.origin.x)
                .top(rect.origin.y)
                .w(rect.size.width)
                .h(rect.size.height)
                .occlude()
                .id("onboarding-scroll")
                .overflow_y_scroll()
                .bg(color(theme.bg))
                .child(div().w_full().min_h_full().p(px(12.0)).flex().items_center().justify_center().child(page))
                .into_any_element(),
        )
    }

    fn onboarding_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let step = self.onboarding_steps.get(block).cloned().unwrap_or_default();
        let width = if step == "migrate" { MIGRATE_WIDTH } else { 560.0 };
        let mut column = div().flex().flex_col().flex_shrink_0().w_full().max_w(px(width)).gap(px(14.0)).items_center();
        match step.as_str() {
            "appearance" => {
                column = column.children(self.appearance_page(block, theme, cx));
            }
            "agents" => {
                column = column.children(self.agents_page(block, theme, cx));
            }
            "migrate" => {
                column = column.children(self.migrate_page(block, theme, cx));
            }
            "finish" => {
                column = column.children(self.finish_page(theme, cx));
            }
            _ => {
                column = column.children(self.welcome_page(theme, cx));
            }
        }
        column.into_any_element()
    }

    fn welcome_page(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let block = self.here_onboarding_block();
        vec![
            hero(theme, IconName::Play),
            heading(theme, "Get Started with Rex"),
            subtitle(
                theme,
                "Pick how Rex looks, set up your coding agents, and bring over your existing terminal \
                 config if you want to.",
            ),
            primary(
                "onboarding-welcome-continue",
                "Continue →",
                theme,
                cx.listener(move |ws, _, _, cx| ws.set_onboarding_step(&block, "appearance", cx)),
            ),
            link(
                "onboarding-welcome-skip",
                "Skip for now",
                theme,
                cx.listener(|ws, _, window, cx| ws.finish_onboarding(window, cx)),
            ),
        ]
    }

    fn appearance_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut schemes: Vec<AnyElement> = Vec::new();
        let mut layouts: Vec<AnyElement> = Vec::new();
        let current_scheme = self.settings.color_scheme;
        let current_layout = self.settings.toolbar_layout;
        for (id, label, scheme) in [
            ("onboarding-scheme-auto", "Auto", ColorScheme::Auto),
            ("onboarding-scheme-light", "Light", ColorScheme::Light),
            ("onboarding-scheme-dark", "Dark", ColorScheme::Dark),
        ] {
            let cmd = Command::Appearance(scheme.as_appearance());
            let on_click = cx.listener(move |ws, _, window, cx| ws.command_in(cmd.clone(), window, cx));
            schemes.push(if scheme == current_scheme {
                primary(id, label, theme, on_click)
            } else {
                secondary(id, label, theme, on_click)
            });
        }
        for &(id, label, layout) in LAYOUT_CHOICES {
            let cmd = Command::Setting("client.setting.interface.toolbar.layout", Some(json!(layout.key())));
            let on_click = cx.listener(move |ws, _, window, cx| ws.command_in(cmd.clone(), window, cx));
            layouts.push(if layout == current_layout {
                primary(id, label, theme, on_click)
            } else {
                secondary(id, label, theme, on_click)
            });
        }
        let themes = self.appearance_themes(theme, cx);
        vec![
            hero(theme, IconName::Type),
            heading(theme, "Customize the look and feel of Rex"),
            subtitle(theme, "Choose a color scheme, toolbar layout and theme."),
            card(
                theme,
                vec![
                    control_row(theme, "Color scheme", schemes),
                    control_row(theme, "Toolbar layout", layouts),
                    themes,
                ],
            ),
            self.footer(block, theme, cx),
        ]
    }

    fn agents_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (status, ink) = match &self.onboarding_agents {
            None => ("Checking…".to_owned(), color(theme.muted)),
            Some(Ok(status)) => (status.summary_lines().0, color(theme.text)),
            Some(Err(e)) => (e.clone(), color(theme.danger)),
        };
        let checking = self.onboarding_agents.is_none();
        let installed = matches!(&self.onboarding_agents, Some(Ok(status)) if status.has_installed());
        let installing = self.onboarding_agents_installing;
        let label = if installing {
            "Installing…".to_owned()
        } else if installed {
            "Reinstall".to_owned()
        } else {
            "Install".to_owned()
        };
        let button = if checking || installing {
            pill("onboarding-agents-install", label, theme, !installed, None)
        } else if installed {
            secondary("onboarding-agents-install", label, theme, cx.listener(|ws, _, _, cx| ws.start_agents_setup(cx)))
        } else {
            primary("onboarding-agents-install", label, theme, cx.listener(|ws, _, _, cx| ws.start_agents_setup(cx)))
        };
        if checking && !self.onboarding_agents_probing {
            self.start_agents_probe(cx);
        }
        vec![
            hero(theme, IconName::Sparkles),
            heading(theme, "Let your agents drive Rex"),
            subtitle(theme, "Install the Rex skill so Claude Code, Codex, OpenCode and Pi know how to use Rex."),
            card(
                theme,
                vec![
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(div().flex_1().text_size(px(13.0)).text_color(ink).child(status))
                        .into_any_element(),
                    div().flex().flex_row().items_center().child(button).into_any_element(),
                ],
            ),
            self.footer(block, theme, cx),
        ]
    }

    fn migration_page_state(&self) -> MigrationPage<'_> {
        MigrationPage::new(&self.server, &self.local_server, self.onboarding_agents.as_ref(), self.onboarding_agy)
    }

    fn migration_choice_click(&self, block: &str, choice: MigrationChoice, cx: &Context<Self>) -> Click {
        let block = block.to_owned();
        Box::new(cx.listener(move |ws, _, _, cx| {
            if ws.onboarding_steps.get(&block).is_none_or(|step| step != "migrate")
                || !ws.migration_page_state().can_continue(Some(choice))
            {
                return;
            }
            let migration = ws.onboarding_migration.entry(block.clone()).or_default();
            if !migration.launching {
                migration.choice = Some(choice);
                cx.notify();
            }
        }))
    }

    fn migrate_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let local = self.migration_page_state().local;
        if local
            && (self.onboarding_agents.is_none() || self.onboarding_agy.is_none())
            && !self.onboarding_agents_probing
        {
            self.start_agents_probe(cx);
        }
        let migration = self.onboarding_migration.entry(block.to_owned()).or_insert_with(|| Migration {
            notice: local
                .then(|| {
                    let path = migration_path(&crate::last_session::state_dir()?, block).ok()?;
                    MigrationNotice::read(&path).ok()
                })
                .flatten(),
            ..Migration::default()
        });
        let (choice, launching, notice) = (migration.choice, migration.launching, migration.notice);
        let page = self.migration_page_state();
        let tiles = MIGRATION_AGENTS.map(|id| {
            let agent = MigrationChoice::Agent(id);
            let enabled = page.agent_enabled(id);
            migration_tile(
                format!("onboarding-migrate-{id}"),
                agent_name(id),
                agent_face(id, enabled, theme),
                page.agent_note(id),
                choice == Some(agent) && enabled,
                theme,
                (enabled && !launching).then(|| self.migration_choice_click(block, agent, cx)),
            )
        });
        let skip = migration_tile(
            "onboarding-migrate-skip",
            "Skip migration",
            migration_face(None, theme).text_color(color(theme.muted)).child(sized(IconName::Ban, 28.0)),
            None,
            choice == Some(MigrationChoice::Skip),
            theme,
            (!launching).then(|| self.migration_choice_click(block, MigrationChoice::Skip, cx)),
        );
        let beside_block = block.to_owned();
        let copy = secondary(
            "onboarding-migrate-copy",
            "Copy Prompt",
            theme,
            cx.listener(|ws, _, _, cx| {
                write_explicit_clipboard(MIGRATE_PROMPT.to_owned(), cx);
                ws.toast("Prompt copied", false);
                cx.notify();
            }),
        );
        let beside = secondary(
            "onboarding-migrate-terminal",
            "Open a Terminal to the Right",
            theme,
            cx.listener(move |ws, _, window, cx| ws.command_on(&beside_block, Command::SplitRight, window, cx)),
        );
        let choices = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_start()
            .gap(px(MIGRATION_GAP))
            // Every tile is inert while an agent starts.
            .when(launching, |row| row.opacity(0.55))
            .children(tiles)
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(div().mt(px(15.0)).w(px(1.0)).h(px(44.0)).bg(color(theme.muted)).opacity(0.45))
                    .child(skip),
            );
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(px(8.0))
            .child(copy)
            .children((choice == Some(MigrationChoice::Skip)).then_some(beside));
        let caption = page.caption(choice);
        let caption_text =
            StyledText::new(caption).with_highlights(caption.starts_with(SKIP_MIGRATION_LEAD).then(|| {
                (
                    0..SKIP_MIGRATION_LEAD.len(),
                    HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        color: Some(color(theme.text)),
                        ..Default::default()
                    },
                )
            }));
        let captions = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .text_center()
            .text_size(px(13.0))
            .child(div().max_w(px(390.0)).text_color(color(theme.muted)).child(caption_text))
            .children(notice.filter(|_| page.local).map(|notice| {
                div()
                    .max_w(px(390.0))
                    .text_color(color(theme.text))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(notice.text())
            }));
        vec![
            hero(theme, IconName::ArrowRight),
            heading(theme, "Migrate your config to Rex"),
            subtitle(theme, "Choose your agent to find and migrate your config to Rex."),
            card(theme, vec![choices.into_any_element(), captions.into_any_element(), buttons.into_any_element()]),
            self.footer(block, theme, cx),
        ]
    }

    fn continue_migration(&mut self, block: &str, cx: &mut Context<Self>) {
        if self.onboarding_steps.get(block).is_none_or(|step| step != "migrate") {
            return;
        }
        let Some(migration) = self.onboarding_migration.get(block).filter(|m| !m.launching) else { return };
        let agent = match migration.choice {
            Some(MigrationChoice::Skip) => return self.set_onboarding_step(block, "finish", cx),
            Some(MigrationChoice::Agent(agent)) => agent,
            None => return,
        };
        let Some(split) = self.migration_page_state().split(&self.session_id, block, agent) else { return };
        let (Some(ctl), Some(connection)) = (self.ctl.clone(), self.close_connection()) else {
            self.toast("Not connected to this computer's server", true);
            cx.notify();
            return;
        };
        let path = match crate::last_session::state_dir()
            .context("No client state directory")
            .and_then(|dir| migration_path(&dir, block).context("Could not prepare migration launch"))
        {
            Ok(path) => path,
            Err(error) => {
                self.toast(error.to_string(), true);
                cx.notify();
                return;
            }
        };
        let navigation = self.selecting_focus();
        let settled = self.navigation_after_focus();
        self.onboarding_migration.entry(block.to_owned()).or_default().launching = true;
        cx.notify();
        let (block, server, session) = (block.to_owned(), self.server.clone(), self.session_id.clone());
        let control_id = self.control_incarnation;
        let create = ctl.prepare_creation(connection).map(|action| action.with(split));
        let view_request = json!({"session_id": session});
        let launch = self.rt.spawn(async move {
            let result = launch_migration(
                &path,
                agent,
                async move { create?.acknowledge().await },
                ctl.call_on_connection(connection, "session.view", view_request),
            )
            .await;
            let _ = settled.send(!matches!(
                result,
                Ok(MigrationLaunch::Failed { notice: Some(MigrationNotice::Unconfirmed), .. })
            ));
            result
        });
        cx.spawn(async move |this, cx| {
            let result = launch.await.context("Launching migration terminal").and_then(|result| result);
            let _ = this.update(cx, |ws, cx| {
                let active = ws.server == server
                    && ws.session_id == session
                    && ws.onboarding_steps.get(&block).is_some_and(|step| step == "migrate");
                let current = active && ws.current_navigation(navigation, connection);
                let migration = ws.onboarding_migration.entry(block.clone()).or_default();
                migration.launching = false;
                match result {
                    Ok(MigrationLaunch::Started(view)) => {
                        migration.notice = Some(MigrationNotice::Started(agent));
                        migration.split_without_view = view.is_none() || !current;
                        if active {
                            if current && let Some(view) = view {
                                ws.on_view(view);
                            }
                            ws.set_onboarding_step(&block, "finish", cx);
                        }
                    }
                    Ok(MigrationLaunch::AlreadyReserved(notice)) => {
                        // If another window just made the reservation, let the user read the notice first.
                        let known = migration.notice == Some(notice);
                        migration.notice = Some(notice);
                        if active && known {
                            ws.set_onboarding_step(&block, "finish", cx);
                        }
                    }
                    Ok(MigrationLaunch::Failed { error, notice }) => {
                        migration.notice = notice;
                        if is_create_unconfirmed(&error) {
                            if current {
                                ws.refresh_view();
                            }
                            let text = crate::workspace::create_notice::CreatedThing::Pane.unconfirmed(&error);
                            ws.notice_unconfirmed_create(control_id, text);
                        } else if active {
                            ws.toast(crate::workspace::creation_error_toast(&error), true);
                        }
                    }
                    Err(error) if active => ws.toast(error.to_string(), true),
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_page(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = [
            ("Command palette", Command::OpenPalette),
            ("Switch session", Command::OpenSessions),
            ("Split pane", Command::SplitRight),
        ];
        let mut listed: Vec<AnyElement> = Vec::new();
        for (label, command) in rows {
            let hint = self.keys.hint(&command);
            let keys = match &hint {
                Some(hint) => keycaps(theme, hint),
                None => div().text_size(px(12.0)).text_color(color(theme.muted)).child("Unassigned").into_any_element(),
            };
            listed.push(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color(theme.text))
                            .child(label),
                    )
                    .child(keys)
                    .into_any_element(),
            );
        }
        let block = self.here_onboarding_block();
        vec![
            hero(theme, IconName::Check),
            heading(theme, "You're all set"),
            subtitle(theme, "A few keys worth knowing, from your keymap."),
            card(theme, listed),
            primary(
                "onboarding-finish-start",
                "Start Using Rex",
                theme,
                cx.listener(|ws, _, window, cx| ws.finish_onboarding(window, cx)),
            ),
            link(
                "onboarding-finish-back",
                "← Return to Migration",
                theme,
                cx.listener(move |ws, _, _, cx| ws.set_onboarding_step(&block, "migrate", cx)),
            ),
        ]
    }

    /// The Previous and Continue row under every step but the first.
    fn footer(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let step = self.onboarding_steps.get(block).cloned().unwrap_or_default();
        let back_to = prev(&step);
        let next_to = next(&step);
        let back = block.to_owned();
        let ahead = block.to_owned();
        let migration = (step == "migrate").then(|| self.onboarding_migration.get(block)).flatten();
        let launching = migration.is_some_and(|m| m.launching);
        let previous = div()
            .id("onboarding-previous")
            .w(px(34.0))
            .h(px(34.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(17.0))
            .bg(color(theme.chrome))
            .text_color(color(theme.text))
            .text_size(px(14.0))
            .child(icon(IconName::ArrowLeft));
        let previous = if launching {
            previous.opacity(0.55)
        } else {
            previous
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(cx.listener(move |ws, _, _, cx| ws.set_onboarding_step(&back, back_to, cx)))
        };
        let forward = if step == "migrate" {
            let enabled = !launching && self.migration_page_state().can_continue(migration.and_then(|m| m.choice));
            let label = if launching { "Starting…" } else { "Continue →" };
            let click = enabled
                .then(|| -> Click { Box::new(cx.listener(move |ws, _, _, cx| ws.continue_migration(&ahead, cx))) });
            pill("onboarding-continue", label.to_owned(), theme, true, click)
        } else {
            primary(
                "onboarding-continue",
                "Continue →",
                theme,
                cx.listener(move |ws, _, _, cx| ws.set_onboarding_step(&ahead, next_to, cx)),
            )
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .child(crate::bounds::watching(previous, "onboarding-previous"))
            .child(forward)
            .into_any_element()
    }

    /// The walkthrough's block, for pages that move the step themselves.
    fn here_onboarding_block(&self) -> String {
        session::blocks(&self.view)
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str())
            .map(str::to_owned)
            .next()
            .unwrap_or_default()
    }

    fn start_agents_probe(&mut self, cx: &mut Context<Self>) {
        self.onboarding_agents_probing = true;
        cx.spawn(async move |this, cx| {
            // `agy` is looked up on the app's own PATH, the environment
            // `rex skill status` runs in for the other agents.
            let (result, agy) = cx
                .background_executor()
                .spawn(async move {
                    (crate::agents::probe_status(), crate::diagnostics_window::binary::find_on_path("agy").is_some())
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.onboarding_agents_probing = false;
                ws.onboarding_agents = Some(result);
                ws.onboarding_agy = Some(agy);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_agents_setup(&mut self, cx: &mut Context<Self>) {
        if self.onboarding_agents_installing {
            return;
        }
        let Some(status) = &self.onboarding_agents else { return };
        let naming = agents_setup_naming(status, &self.settings);
        self.onboarding_agents_installing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (_, status) = cx.background_executor().spawn(async move { crate::agents::run_setup(naming) }).await;
            let _ = this.update(cx, |ws, cx| {
                ws.onboarding_agents_installing = false;
                ws.onboarding_agents = Some(status);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn first_name_reads_the_gecos_field() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\n\
                      fixture-pilot:x:1000:1000:Captain Moonwhistle,,,:/home/fixture-pilot:/bin/zsh\n\
                      fixture-quiet:x:1001:1001::/home/fixture-quiet:/bin/sh\n";
        assert_eq!(first_name(passwd, "fixture-pilot"), Some("Captain".to_owned()));
        assert_eq!(first_name(passwd, "fixture-quiet"), None);
        assert_eq!(first_name(passwd, "fixture-absent"), None);
        assert_eq!(
            first_name("fixture-guide:x:1:1:Guide of Starfall:/home/fixture-guide:/bin/sh", "fixture-guide"),
            Some("Guide".to_owned())
        );
    }

    #[::core::prelude::v1::test]
    fn walkthrough_offers_every_toolbar_layout() {
        assert_eq!(LAYOUT_CHOICES.iter().map(|c| c.2).collect::<Vec<_>>(), ToolbarLayout::ALL);
    }

    #[::core::prelude::v1::test]
    fn agents_setup_uses_the_default_when_only_hooks_are_installed() {
        let settings = Settings { agents_name_sessions: true, ..Default::default() };
        let status = crate::agents::parse_status_json(
            r#"{"harnesses":[
                {"id":"claude","session_naming":null,"items":[
                    {"kind":"skill","state":"missing"},{"kind":"hook","state":"current"}
                ]},
                {"id":"pi","items":[{"kind":"skill","state":"missing"}]}
            ]}"#,
        );
        assert_eq!(agents_setup_naming(&status, &settings), Some(true));
        let status = status.unwrap();
        assert!(status.has_installed());
        assert_eq!(status.summary_lines().0, "Installed for 1 of 2 agents");
        assert!(status.harnesses[0].is_installed());
        assert!(!status.harnesses[1].is_installed());
    }

    #[::core::prelude::v1::test]
    fn agents_setup_preserves_unknown_or_existing_naming() {
        let settings = Settings { agents_name_sessions: true, ..Default::default() };
        for raw in [
            r#"{"harnesses":[{"id":"claude","session_naming":"unknown","items":[{"kind":"skill","state":"missing"}]}]}"#,
            r#"{"harnesses":[{"id":"claude","session_naming":false,"items":[{"kind":"skill","state":"missing"}]}]}"#,
            r#"{"harnesses":[{"id":"claude","items":[{"kind":"skill","state":"outdated"}]}]}"#,
        ] {
            let status = crate::agents::parse_status_json(raw);
            assert!(status.is_ok(), "{raw}");
            assert_eq!(agents_setup_naming(&status, &settings), None, "{raw}");
        }
    }

    #[::core::prelude::v1::test]
    fn agents_setup_omits_the_flag_when_status_is_unusable() {
        let settings = Settings { agents_name_sessions: true, ..Default::default() };
        for raw in ["{}", r#"{"harnesses":[]}"#] {
            let status = crate::agents::parse_status_json(raw);
            assert_eq!(agents_setup_naming(&status, &settings), None, "{raw}");
        }
    }

    #[::core::prelude::v1::test]
    fn migration_waits_for_an_explicit_available_choice() {
        let local = "/lab/server.sock";
        let checking = MigrationPage::new(local, local, None, None);
        assert_eq!(checking.agent_note("pi"), Some("Checking…"));
        assert!(!checking.can_continue(Some(MigrationChoice::Agent("pi"))));
        assert!(checking.can_continue(Some(MigrationChoice::Skip)));

        let status = crate::agents::parse_status_json(
            r#"{"harnesses":[{"id":"pi","detected":true,"items":[]},{"id":"codex","detected":false,"items":[]}]}"#,
        );
        let ready = MigrationPage::new(local, local, Some(&status), Some(false));
        assert_eq!(ready.agent_note("codex"), Some("Not found"));
        assert!(!ready.can_continue(None));
        assert!(!ready.can_continue(Some(MigrationChoice::Agent("codex"))));
        assert!(ready.can_continue(Some(MigrationChoice::Agent("pi"))));
        assert!(ready.split("session", "walkthrough", "codex").is_none());
        assert!(ready.caption(Some(MigrationChoice::Skip)).starts_with("Using another agent?"));
    }

    #[::core::prelude::v1::test]
    fn migration_offers_the_skill_agents_and_antigravity() {
        assert_eq!(MIGRATION_AGENTS, ["claude", "codex", "opencode", "pi", "agy"]);
        assert_eq!(MIGRATION_AGENTS.map(agent_name), ["Claude Code", "Codex", "OpenCode", "Pi", "Antigravity"]);
        // The skill step keeps the four `rex skill setup` installs for.
        assert!(!crate::agents::INTEGRATION_AGENTS.contains(&"agy"));
    }

    #[::core::prelude::v1::test]
    fn migration_finds_antigravity_on_path_not_in_skill_status() {
        let local = "/lab/server.sock";
        let status = crate::agents::parse_status_json(r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#);
        let failed: Result<SkillStatus, String> = Err("rex skill status failed".into());
        for (status, agy, note) in [
            (None, None, Some("Checking…")),
            (Some(&status), None, Some("Checking…")),
            (None, Some(false), Some("Not found")),
            (Some(&status), Some(false), Some("Not found")),
            (None, Some(true), None),
            (Some(&failed), Some(true), None),
        ] {
            let page = MigrationPage::new(local, local, status, agy);
            assert_eq!(page.agent_note("agy"), note, "{status:?} {agy:?}");
            assert_eq!(page.can_continue(Some(MigrationChoice::Agent("agy"))), note.is_none());
            assert_eq!(page.split("session", "walkthrough", "agy").is_some(), note.is_none());
        }
        // The lookup speaks only for Antigravity.
        let page = MigrationPage::new(local, local, Some(&failed), Some(true));
        assert_eq!(page.agent_note("pi"), Some("Could not check"));
        let remote = MigrationPage::new("ssh://terminal.example", local, None, Some(true));
        assert_eq!(remote.agent_note("agy"), None);
        assert!(!remote.agent_enabled("agy"));
    }

    #[::core::prelude::v1::test]
    fn migration_split_supersedes_navigation_before_the_peer_answers() {
        use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
        use futures::StreamExt;
        with_test_workspace(
            module_path!(),
            "migration_split_supersedes_navigation_before_the_peer_answers",
            |handle, app| {
                handle
                    .update(app, |ws, _, cx| {
                        let (rt, mut peer) = install_test_terminal_peer(ws);
                        ws.local_server = std::env::temp_dir().join("onboarding-fixture.sock").display().to_string();
                        ws.server = ws.local_server.clone();
                        ws.onboarding_agents = Some(crate::agents::parse_status_json(
                            r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#,
                        ));
                        ws.onboarding_steps.insert("walkthrough".into(), "migrate".into());
                        ws.onboarding_migration.insert(
                            "walkthrough".into(),
                            Migration { choice: Some(MigrationChoice::Agent("pi")), ..Migration::default() },
                        );
                        assert!(ws.migration_page_state().agent_enabled("pi"));
                        let ticket = ws.choose_switch_target();
                        let connection = ws.close_connection().unwrap();
                        ws.continue_migration("walkthrough", cx);
                        let message = rt.block_on(async {
                            tokio::time::timeout(std::time::Duration::from_secs(2), peer.next())
                                .await
                                .unwrap()
                                .unwrap()
                                .unwrap()
                        });
                        let request: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
                        assert_eq!(request["method"], "session.new_split");
                        assert_eq!(request["payload"]["focus"], true);
                        assert!(
                            !ws.current_navigation(ticket, connection),
                            "the split must supersede the pending step at the gesture"
                        );
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn migration_uses_interactive_argv_with_the_prompt_as_one_argument() {
        let status = Ok(SkillStatus {
            scope: String::new(),
            harnesses: crate::agents::INTEGRATION_AGENTS
                .iter()
                .map(|id| crate::agents::HarnessStatus {
                    id: (*id).to_owned(),
                    detected: true,
                    session_naming: crate::agents::SessionNaming::Unreported,
                    items: vec![],
                })
                .collect(),
        });
        let page = MigrationPage::new("/lab/server.sock", "/lab/server.sock", Some(&status), Some(true));
        for (id, argv) in [
            ("claude", vec!["claude", MIGRATE_PROMPT]),
            ("codex", vec!["codex", MIGRATE_PROMPT]),
            ("opencode", vec!["opencode", "--prompt", MIGRATE_PROMPT]),
            ("pi", vec!["pi", MIGRATE_PROMPT]),
            ("agy", vec!["agy", "-i", MIGRATE_PROMPT]),
        ] {
            let request = page.split("session", "walkthrough", id).unwrap().body();
            assert_eq!(
                request,
                json!({
                    "session_id": "session", "anchor_id": "walkthrough", "direction": "horizontal", "side": "after",
                    "focus": true, "layout": {"block": {"flavor": session::SHELL_FLAVOR,
                        "options": {"command": argv, "interactive": true}}},
                })
            );
        }
    }

    #[tokio::test]
    async fn migration_continue_reserves_before_send_and_releases_an_answered_failure() {
        let state_dir = tempfile::tempdir().unwrap();
        let path = migration_path(state_dir.path(), "block:walkthrough").unwrap();
        assert!(migration_path(state_dir.path(), "../other-file").is_err());
        let failed = launch_migration(
            &path,
            "pi",
            async {
                assert_eq!(MigrationNotice::read(&path).unwrap(), MigrationNotice::Unconfirmed);
                Err(anyhow::anyhow!("server refused the split"))
            },
            async { panic!("refused launch should not open the agent view") },
        )
        .await
        .unwrap();
        assert!(
            matches!(failed, MigrationLaunch::Failed { error, notice: None } if error.to_string().contains("Could not create"))
        );
        assert!(!path.exists());
        let created = std::cell::Cell::new(false);
        let retried = launch_migration(
            &path,
            "pi",
            async {
                created.set(true);
                Ok(())
            },
            async {
                assert!(created.get());
                Ok(json!({"session_id": "s"}))
            },
        )
        .await
        .unwrap();
        assert!(matches!(retried, MigrationLaunch::Started(Some(view)) if view["session_id"] == "s"));
    }

    #[tokio::test]
    async fn migration_continue_never_retries_an_unanswered_split() {
        let state_dir = tempfile::tempdir().unwrap();
        let path = migration_path(state_dir.path(), "block:walkthrough").unwrap();
        let failed = launch_migration(
            &path,
            "pi",
            async { Err(control::Unanswered { waited: std::time::Duration::from_secs(1) }.into()) },
            async { panic!("unknown launch should not open the agent view") },
        )
        .await
        .unwrap();
        assert!(matches!(failed, MigrationLaunch::Failed { error, notice: Some(MigrationNotice::Unconfirmed) }
            if error.to_string().contains("outcome unknown")));
        let retried =
            launch_migration(&path, "claude", async { panic!("repeat request") }, async { panic!("unexpected view") })
                .await
                .unwrap();
        assert!(matches!(retried, MigrationLaunch::AlreadyReserved(MigrationNotice::Unconfirmed)));
    }

    #[tokio::test]
    async fn migration_back_and_continue_do_not_relaunch_even_if_view_refresh_failed() {
        let state_dir = tempfile::tempdir().unwrap();
        let path = migration_path(state_dir.path(), "block:walkthrough").unwrap();
        let started =
            launch_migration(&path, "claude", async { Ok(()) }, async { Err(anyhow::anyhow!("view unavailable")) })
                .await
                .unwrap();
        assert!(matches!(started, MigrationLaunch::Started(None)));
        assert_eq!(MigrationNotice::read(&path).unwrap(), MigrationNotice::Started("claude"));
        let retried =
            launch_migration(&path, "pi", async { panic!("repeat request") }, async { panic!("unexpected view") })
                .await
                .unwrap();
        assert!(matches!(retried, MigrationLaunch::AlreadyReserved(MigrationNotice::Started("claude"))));
        let other = migration_path(state_dir.path(), "block:another-walkthrough").unwrap();
        assert!(!other.exists());
    }

    #[::core::prelude::v1::test]
    fn keycaps_keep_a_trailing_plus_as_the_key() {
        assert_eq!(keycap_parts("Ctrl++").collect::<Vec<_>>(), ["Ctrl", "+"]);
        assert_eq!(keycap_parts("Ctrl+Shift+P").collect::<Vec<_>>(), ["Ctrl", "Shift", "P"]);
    }

    #[::core::prelude::v1::test]
    fn steps_move_forward_and_back() {
        assert_eq!(next(""), "appearance");
        assert_eq!(next("appearance"), "agents");
        assert_eq!(next("agents"), "migrate");
        assert_eq!(next("migrate"), "finish");
        assert_eq!(next("finish"), "finish");
        assert_eq!(prev(""), "");
        assert_eq!(prev("appearance"), "");
        assert_eq!(prev("migrate"), "agents");
        assert_eq!(prev("finish"), "migrate");
        assert_eq!(next("elsewhere"), "");
        assert_eq!(prev("elsewhere"), "");
        assert_eq!(tab_title(Some("Sam")), "Welcome, Sam");
        assert_eq!(tab_title(None), "Welcome");
    }
}
