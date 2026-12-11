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
mod reopen;

pub(crate) use appearance::ThemeStrip;

use anyhow::Context as _;
use gpui_kit::{prelude::*, *};
use rex_core::{
    control,
    session::{
        self,
        create::{Create, Direction, NewSplit, Side, is_create_unconfirmed},
    },
};
use serde_json::{Value, json};

use crate::icons::{APP_LOGO, IconName, compact, sized};

use crate::{
    a11y::Control,
    integrations::{HarnessStatus, INTEGRATION_AGENTS, MIGRATION_AGENTS, RollupTone, SkillStatus, agent_program},
    scrollbars,
    settings::{ColorScheme, Settings},
    settings_window::{
        kit::{self, ButtonStyle, TileSize},
        model::Section,
        pages_core::{TOOLBAR_LAYOUT_SEGMENTS, appearance_tile, scheme_mini_preview},
        pages_extra::{agent_tile, status_pill},
    },
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::{Command, Msg, Workspace, allows_startup_argv, shell_creation_error, write_explicit_clipboard},
};

/// The flavor of the block the walkthrough's pages are drawn over.
pub const FLAVOR: &str = "com.superlogical.onboarding.onboarding";
/// The session the walkthrough shows in, as the Rex app names it.
pub const SESSION_LABEL: &str = "Onboarding";
const WALKTHROUGH_TITLE: &str = "Get started with Rex Ox";
/// The walkthrough's steps, in the order they go. Empty is the first.
pub const STEPS: [&str; 5] = ["", "appearance", "agents", "migrate", "finish"];
/// What the migration page hands a coding agent.
// The settings file's path is split across two literals because the guard on
// LIVE_SETTINGS_FIELDS reads every "settings." in the app's source as a field
// access, and would take it for one.
pub const MIGRATE_PROMPT: &str = "Help me move my terminal setup to Rex Ox. Look for my existing terminal and \
multiplexer configuration, such as ~/.config/ghostty/config, ~/.config/kitty/kitty.conf, ~/.config/wezterm, \
~/.config/alacritty and ~/.tmux.conf. Summarize the font, theme and key bindings I use, then bring over what Rex Ox \
supports. Rex Ox keeps its font, theme and shortcut settings in ~/.config/rex-gui/settings.json. \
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
                "A migration agent may already have started. Rex Ox won't launch another for this walkthrough."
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
            "The selected agent looks for your terminal and multiplexer configuration and brings over what Rex Ox \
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

/// A handler for a button or link.
type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Below this pane height the step tiles go and the app icon shrinks, so the
/// card and the Back and Continue row fit at 900x620.
const SHORT_PANE: f32 = 700.0;

/// The widest a step's card gets. The other steps' cards are narrower.
const PAGE_WIDTH: f32 = 640.0;
const APPEARANCE_WIDTH: f32 = 560.0;
const AGENTS_WIDTH: f32 = 400.0;
const FINISH_WIDTH: f32 = 420.0;

/// What a step draws over the walkthrough's pane: a picture, a title and a
/// line under it, an optional card, and the actions that stay in view
/// below the scrolling part.
struct Page {
    hero: Option<AnyElement>,
    title: &'static str,
    subtitle: &'static str,
    card: Option<AnyElement>,
    footer: AnyElement,
}

#[derive(IntoElement)]
struct PageContent {
    head: Div,
    thumb_colors: scrollbars::ThumbColors,
}

impl RenderOnce for PageContent {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scroll = window.use_keyed_state("onboarding-scroll-handle", cx, |_, _| ScrollHandle::new()).read(cx);
        // Keep the overlay outside the viewport's measured children. Both stay
        // inside the padded pane, away from its resize boundaries and footer.
        div()
            .relative()
            .w_full()
            .flex_shrink(1.0)
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("onboarding-scroll")
                    .w_full()
                    .flex_shrink(1.0)
                    .min_h_0()
                    // The track must stay outside the theme tiles' clickable area.
                    .pr(scrollbars::TRACK_WIDTH)
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .child(div().w_full().max_w(px(PAGE_WIDTH)).mx_auto().child(self.head)),
            )
            .child(scrollbars::vertical_with_colors(scroll, self.thumb_colors).id("onboarding-scroll-thumb"))
    }
}

/// The app icon, with a check on the finish page, as the Mac app ends.
fn app_hero(theme: &Theme, side: f32, done: bool) -> AnyElement {
    let badge = side * 0.3;
    div()
        .relative()
        .size(px(side))
        .flex_none()
        .child(img(APP_LOGO).size(px(side)))
        .when(done, |d| {
            d.child(
                div()
                    .absolute()
                    .right(px(-badge * 0.1))
                    .bottom(px(-badge * 0.1))
                    .size(px(badge))
                    .rounded_full()
                    .border_2()
                    .border_color(color(theme.bg))
                    .bg(color(theme.ok))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(color(0xffffff))
                    .child(sized(IconName::Check, badge * 0.6)),
            )
        })
        .into_any_element()
}

fn heading(theme: &Theme, text: &str) -> AnyElement {
    div()
        .text_size(px(30.0))
        .line_height(relative(1.15))
        .font_weight(FontWeight::BOLD)
        .text_color(color(theme.text))
        .text_center()
        .child(text.to_owned())
        .into_any_element()
}

fn subtitle(theme: &Theme, text: &str) -> AnyElement {
    div()
        .mt(px(8.0))
        .text_size(px(14.0))
        .text_color(color(theme.muted))
        .text_center()
        .max_w(px(420.0))
        .child(text.to_owned())
        .into_any_element()
}

/// A card as Settings draws one: hairline edge, inset hairlines between
/// sections, and no wider than `width`.
fn card(theme: &Theme, width: f32, sections: Vec<AnyElement>) -> AnyElement {
    kit::card(theme, sections).w_full().max_w(px(width)).into_any_element()
}

const CARD_PADDING: f32 = 16.0;

fn section(children: impl IntoIterator<Item = AnyElement>) -> Div {
    div().p(px(CARD_PADDING)).flex().flex_col().gap(px(8.0)).children(children)
}

fn section_label(theme: &Theme, label: &str) -> Div {
    div().text_size(px(12.0)).text_color(color(theme.muted)).child(label.to_owned())
}

/// The page's main action: a solid accent pill, with an arrow when it moves
/// to the next step. Without a click it's the disabled form, tinted as the
/// Mac app tints it.
fn primary(id: &'static str, label: &str, arrow: bool, theme: &Theme, on_click: Option<Click>) -> AnyElement {
    primary_with_focus(id, label, arrow, theme, on_click, None)
}

fn primary_with_focus(
    id: &'static str,
    label: &str,
    arrow: bool,
    theme: &Theme,
    on_click: Option<Click>,
    focus: Option<&FocusHandle>,
) -> AnyElement {
    let enabled = on_click.is_some();
    let (bg, ink) = if enabled {
        (color(theme.accent), theme.on_accent())
    } else {
        (alpha(theme.accent, 0.16), alpha(theme.accent, 0.7))
    };
    let hover = alpha(theme.accent, 0.88);
    let button = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .h(px(34.0))
        .px(px(18.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .rounded(px(17.0))
        .bg(bg)
        .text_color(ink)
        .text_size(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.to_owned())
        .when(arrow, |d| d.child(sized(IconName::ArrowRight, 16.0)));
    let button = match on_click {
        Some(on_click) => button
            .when_some(focus, |d, focus| onboarding_action_focus(d, focus, ink))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(on_click),
        None => button,
    };
    Control::new(crate::bounds::watching(button, id), enabled).into_any_element()
}

/// A text action in the accent colour, which tints under the pointer.
fn link(id: &'static str, back: bool, label: &'static str, theme: &Theme, on_click: Click) -> AnyElement {
    link_with_focus(id, back, label, theme, on_click, None)
}

fn link_with_focus(
    id: &'static str,
    back: bool,
    label: &'static str,
    theme: &Theme,
    on_click: Click,
    focus: Option<&FocusHandle>,
) -> AnyElement {
    let hover = alpha(theme.accent, 0.12);
    let link = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .h(px(26.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(color(theme.accent))
        .hover(move |s| s.bg(hover))
        .when_some(focus, |d, focus| onboarding_action_focus(d, focus, color(Theme::ink_on(theme.bg))))
        .on_click(on_click)
        .when(back, |d| d.child(sized(IconName::ArrowLeft, 14.0)))
        .child(label);
    crate::bounds::watching(link, id).into_any_element()
}

fn onboarding_action_focus(control: Stateful<Div>, focus: &FocusHandle, ink: Hsla) -> Stateful<Div> {
    control
        .track_focus(focus)
        .border_2()
        .border_color(transparent_black())
        .focus_visible(move |style| style.border_color(ink))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FooterPage {
    Welcome,
    Appearance,
}

pub(crate) struct OnboardingFooterFocus {
    session: String,
    block: String,
    page: FooterPage,
    first: FocusHandle,
    second: FocusHandle,
}

/// A Settings button inside a card, reported under `id` for the lab.
fn card_button(button: Control, id: &'static str) -> AnyElement {
    button.map_element(|d| crate::bounds::watching(d, id)).into_any_element()
}

/// The migrate step's tile: an arrow on the Mac tile's warm pink.
const MIGRATE_TILE: u32 = 0xf2545b;

/// Five agents, a divider and Skip fit on one row of the migration card at
/// these sizes, with the card at `PAGE_WIDTH`.
const MIGRATION_TILE: f32 = 88.0;
const MIGRATION_GAP: f32 = 10.0;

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
    let hover_ring = kit::control_hover(theme);
    let ring = div()
        .w_full()
        .rounded(px(17.0))
        .border_2()
        .border_color(if selected { color(theme.accent) } else { alpha(theme.accent, 0.0) })
        .when(on_click.is_some(), |d| {
            d.group_hover(
                kit::TILE_GROUP,
                move |s| if selected { s.bg(hover_ring) } else { s.border_color(hover_ring) },
            )
        })
        .p(px(3.0))
        .child(face);
    let id = id.into();
    let tile = div()
        .id(id.clone())
        .group(kit::TILE_GROUP)
        .role(Role::RadioButton)
        .aria_label(label)
        .aria_toggled(if selected { Toggled::True } else { Toggled::False })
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
        Some(on_click) => tile.cursor_pointer().on_click(on_click),
        None => tile,
    };
    crate::bounds::watching(tile, id).into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SkillAction {
    Install,
    InstallRemaining,
    Update,
    Reinstall,
}

impl SkillAction {
    fn label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::InstallRemaining => "Install remaining",
            Self::Update => "Update",
            Self::Reinstall => "Reinstall",
        }
    }
}

fn skill_badge(status: Option<&Result<SkillStatus, String>>) -> (RollupTone, &'static str, SkillAction) {
    let status = match status {
        None => return (RollupTone::Muted, "Checking…", SkillAction::Install),
        Some(Err(_)) => return (RollupTone::Error, "Could not check", SkillAction::Install),
        Some(Ok(status)) => status,
    };
    let installed = status.has_installed();
    let mut supported = status.harnesses.iter().filter(|h| h.supported_items().next().is_some());
    if status.harnesses.iter().any(HarnessStatus::has_conflict) {
        let action = if installed { SkillAction::Update } else { SkillAction::Install };
        (RollupTone::Error, "Needs attention", action)
    } else if status.harnesses.iter().any(HarnessStatus::needs_update) {
        (RollupTone::Warn, "Update available", SkillAction::Update)
    } else if !installed {
        (RollupTone::Muted, "Recommended", SkillAction::Install)
    } else if supported.all(HarnessStatus::all_current) {
        (RollupTone::Ok, "Installed", SkillAction::Reinstall)
    } else {
        (RollupTone::Warn, "Partially installed", SkillAction::InstallRemaining)
    }
}

/// One agent's state in the agents card, from the status report, or
/// none for an agent the report leaves out.
fn agent_state(id: &str, status: Option<&Result<SkillStatus, String>>) -> Option<(RollupTone, &'static str)> {
    match status {
        None => Some((RollupTone::Muted, "Checking…")),
        Some(Err(_)) => None,
        Some(Ok(status)) => status.harnesses.iter().find(|h| h.id == id).map(HarnessStatus::rollup),
    }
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
                .h(px(22.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .bg(kit::control_bg(theme))
                .border_1()
                .border_color(kit::hairline(theme))
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child(part.to_owned()),
        );
    }
    row.into_any_element()
}

impl Workspace {
    /// Leaves the walkthrough for good: the session it came from, else any
    /// other one, else a new one.
    pub fn finish_onboarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.onboarding_themes.reset();
        self.settings.onboarded = true;
        self.save_settings(window, cx);
        // A terminal opened beside the walkthrough may be running the agent
        // doing the migration, so only the walkthrough's own pane goes.
        let walkthrough: Vec<String> = session::blocks(self.snapshot().raw())
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str().map(str::to_owned))
            .collect();
        let others = session::blocks(self.snapshot().raw()).any(|b| !is_onboarding(b));
        // A confirmed split can outlive a failed view refresh. Do not destroy its session from a stale view.
        let split_without_view =
            walkthrough.iter().any(|id| self.onboarding_migration.get(id).is_some_and(|m| m.split_without_view));
        if (others || split_without_view) && !walkthrough.is_empty() {
            let s = self.shown_id().to_owned();
            for block in walkthrough {
                self.call("block.close", json!({"session_id": s, "block_id": block}));
            }
            self.onboarding_return = None;
            cx.notify();
            return;
        }
        // The walkthrough is the only pane here, so this session goes, whatever it is called.
        let onboarding = (!walkthrough.is_empty()).then(|| self.shown_id().to_owned());
        let target = self
            .onboarding_return
            .take()
            .filter(|id| self.sessions.position(id).is_some() && Some(id) != onboarding.as_ref())
            .or_else(|| self.sessions.entries.iter().map(|s| s.id.clone()).find(|id| Some(id) != onboarding.as_ref()));
        // The session goes once the switch away has landed, so it's never
        // the shown session when it closes.
        self.onboarding_done = onboarding;
        match target {
            Some(id) => self.switch_to(id),
            None => self.new_session_after_onboarding(),
        }
        cx.notify();
    }

    /// Moves the walkthrough and remembers the step without waiting for the
    /// server to say it changed.
    fn set_onboarding_step(&mut self, block: &str, step: &str, cx: &mut Context<Self>) {
        self.onboarding_steps.insert(block.to_owned(), step.to_owned());
        let session = self.shown_id().to_owned();
        self.call(
            "com.superlogical.onboarding.set_step",
            json!({"session_id": session, "block_id": block, "args": {"step": step}}),
        );
        cx.notify();
    }

    /// Asks the walkthrough for the step of any of its blocks seen for the
    /// first time, which is where a reopened window picks it up.
    pub fn read_onboarding_steps(&mut self) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let blocks: Vec<String> = session::blocks(self.snapshot().raw())
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str())
            .filter(|b| !self.onboarding_steps.contains_key(*b))
            .map(str::to_owned)
            .collect();
        for block in blocks {
            let (ctl, tx, session) = (ctl.clone(), self.msg_tx.clone(), self.shown_id().to_owned());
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
        let Some((block, pane)) = session::blocks(self.snapshot().raw())
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str())
            .find_map(|b| self.painted_bounds(b).map(|r| (b.to_owned(), r)))
        else {
            self.onboarding_footer_focus = None;
            return None;
        };
        if self.footer_page(&block).is_none() {
            self.onboarding_footer_focus = None;
        }
        let inset = self.pane_inset(&block, pane);
        let rect = Bounds {
            origin: point(pane.origin.x - frame_origin.x, pane.origin.y - frame_origin.y + px(inset)),
            size: size(pane.size.width, (pane.size.height - px(inset)).max(px(0.0))),
        };
        let short = rect.size.height < px(SHORT_PANE);
        let page = self.onboarding_page(&block, short, theme, cx);
        let head = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .children(page.hero.map(|hero| div().mb(px(20.0)).child(hero)))
            .child(heading(theme, page.title))
            .child(subtitle(theme, page.subtitle))
            .children(page.card.map(|card| div().w_full().mt(px(20.0)).flex().justify_center().child(card)));
        // The content scrolls on its own and the actions stay below it, so a
        // short pane never pushes Back and Continue out of view.
        let content = PageContent { head, thumb_colors: scrollbars::ThumbColors::new(theme) };
        Some(
            div()
                .absolute()
                .left(rect.origin.x)
                .top(rect.origin.y)
                .w(rect.size.width)
                .h(rect.size.height)
                .occlude()
                .bg(color(theme.bg))
                .p(px(24.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(content)
                .child(div().flex_none().mt(px(20.0)).child(page.footer))
                .into_any_element(),
        )
    }

    fn onboarding_page(&mut self, block: &str, short: bool, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let step = self.onboarding_steps.get(block).cloned().unwrap_or_default();
        let icons = kit::IconFinish::new(self.settings.icon_style, theme);
        let tile = |tile: Div| (!short).then(|| tile.into_any_element());
        match step.as_str() {
            "appearance" => Page {
                hero: tile(kit::section_tile_sized(Section::Themes, TileSize::Hero, &icons)),
                ..self.appearance_page(block, theme, cx)
            },
            "agents" => Page {
                hero: tile(kit::section_tile_sized(Section::Integrations, TileSize::Hero, &icons)),
                ..self.agents_page(block, theme, cx)
            },
            "migrate" => Page {
                hero: tile(kit::icon_tile(MIGRATE_TILE, IconName::ArrowRight, TileSize::Hero, &icons)),
                ..self.migrate_page(block, theme, cx)
            },
            "finish" => Page {
                hero: Some(app_hero(theme, if short { 64.0 } else { 96.0 }, true)),
                ..self.finish_page(theme, cx)
            },
            _ => Page {
                hero: Some(app_hero(theme, if short { 80.0 } else { 128.0 }, false)),
                ..self.welcome_page(block, theme, cx)
            },
        }
    }

    fn footer_page(&self, block: &str) -> Option<FooterPage> {
        match self.onboarding_steps.get(block).map(String::as_str).unwrap_or_default() {
            "" => Some(FooterPage::Welcome),
            "appearance" => Some(FooterPage::Appearance),
            _ => None,
        }
    }

    fn current_footer_focus(&self) -> Option<&OnboardingFooterFocus> {
        let focus = self.onboarding_footer_focus.as_ref()?;
        (focus.session == self.shown_id()
            && self.chosen_pane() == Some(focus.block.as_str())
            && self.footer_page(&focus.block) == Some(focus.page)
            && self.painted_bounds(&focus.block).is_some()
            && session::blocks(self.snapshot().raw())
                .any(|block| block["block_id"] == focus.block && is_onboarding(block)))
        .then_some(focus)
    }

    pub(crate) fn onboarding_footer_has_focus(&self, window: &Window) -> bool {
        self.current_footer_focus()
            .is_some_and(|focus| focus.first.is_focused(window) || focus.second.is_focused(window))
    }

    pub(crate) fn onboarding_footer_tab_target(&self, window: &Window, cx: &App) -> bool {
        !self.overlay_has_keys(window, cx)
            && self.current_footer_focus().is_some_and(|focus| {
                self.surface.focus.is_focused(window)
                    || focus.first.is_focused(window)
                    || focus.second.is_focused(window)
            })
    }

    pub(crate) fn onboarding_footer_tab(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(focus) = self.current_footer_focus() else { return false };
        let next = if focus.first.is_focused(window) {
            &focus.second
        } else if focus.second.is_focused(window) {
            &focus.first
        } else if self.surface.focus.is_focused(window) {
            if back { &focus.second } else { &focus.first }
        } else {
            return false;
        };
        next.focus(window, cx);
        true
    }

    fn onboarding_footer_handles(
        &mut self,
        block: &str,
        page: FooterPage,
        cx: &mut Context<Self>,
    ) -> Option<(FocusHandle, FocusHandle)> {
        if self.footer_page(block) != Some(page) || self.chosen_pane() != Some(block) {
            self.onboarding_footer_focus = None;
            return None;
        }
        if self
            .onboarding_footer_focus
            .as_ref()
            .is_none_or(|focus| focus.session != self.shown_id() || focus.block != block || focus.page != page)
        {
            self.onboarding_footer_focus = Some(OnboardingFooterFocus {
                session: self.shown_id().to_owned(),
                block: block.into(),
                page,
                first: cx.focus_handle().tab_stop(true),
                second: cx.focus_handle().tab_stop(true),
            });
        }
        let focus = self.onboarding_footer_focus.as_ref()?;
        Some((focus.first.clone(), focus.second.clone()))
    }

    fn accepts_footer_click(&self, event: &ClickEvent, page: FooterPage, first: bool, window: &Window) -> bool {
        !matches!(event, ClickEvent::Keyboard(_))
            || self
                .current_footer_focus()
                .filter(|focus| focus.page == page)
                .is_some_and(|focus| (if first { &focus.first } else { &focus.second }).is_focused(window))
    }

    fn welcome_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let handles = self.onboarding_footer_handles(block, FooterPage::Welcome, cx);
        let block = block.to_owned();
        let footer = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .tab_group()
            .child(primary_with_focus(
                "onboarding-welcome-continue",
                "Continue",
                true,
                theme,
                Some(Box::new(cx.listener(move |ws, event, window, cx| {
                    if ws.accepts_footer_click(event, FooterPage::Welcome, true, window) {
                        ws.set_onboarding_step(&block, "appearance", cx);
                        if matches!(event, ClickEvent::Keyboard(_)) {
                            ws.surface.focus.focus(window, cx);
                        }
                    }
                }))),
                handles.as_ref().map(|(first, _)| first),
            ))
            .child(link_with_focus(
                "onboarding-welcome-skip",
                false,
                "Skip for now",
                theme,
                Box::new(cx.listener(|ws, event, window, cx| {
                    if ws.accepts_footer_click(event, FooterPage::Welcome, false, window) {
                        ws.finish_onboarding(window, cx);
                    }
                })),
                handles.as_ref().map(|(_, second)| second),
            ));
        Page {
            hero: None,
            title: WALKTHROUGH_TITLE,
            subtitle: "Pick how Rex Ox looks, set up your coding agents, and bring over your existing terminal config if \
                       you want to.",
            card: None,
            footer: footer.into_any_element(),
        }
    }

    fn appearance_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let mut schemes = div()
            .id("onboarding-schemes")
            .role(Role::RadioGroup)
            .aria_label("Color scheme")
            .flex()
            .flex_wrap()
            .gap(px(10.0));
        for scheme in ColorScheme::ALL.iter().copied() {
            let cmd = Command::Appearance(scheme.as_appearance());
            let id = SharedString::from(format!("onboarding-scheme-{}", scheme.key()));
            let tile = appearance_tile(
                id.clone(),
                scheme.label(),
                scheme == self.settings.color_scheme,
                scheme_mini_preview(scheme, theme),
                theme,
                cx.listener(move |ws, _, window, cx| ws.command_in(cmd.clone(), window, cx)),
            );
            schemes = schemes.child(crate::bounds::watching(tile.flex_none(), id));
        }
        let current = self.settings.toolbar_layout;
        let layouts = TOOLBAR_LAYOUT_SEGMENTS.iter().map(|&(label, icon, layout)| {
            let item = div().flex().items_center().gap(px(5.0)).child(compact(icon)).child(label);
            (label, item, layout == current, Some(layout.key()))
        });
        let layouts = kit::segments(
            "onboarding-layout",
            "Toolbar layout",
            layouts,
            theme,
            None,
            cx.listener(|ws, &idx: &usize, window, cx| {
                let layout = TOOLBAR_LAYOUT_SEGMENTS[idx].2;
                let cmd = Command::Setting("client.setting.interface.toolbar.layout", Some(json!(layout.key())));
                ws.command_in(cmd, window, cx);
            }),
        )
        .max_w_full()
        .flex_wrap();
        let card = card(
            theme,
            APPEARANCE_WIDTH,
            vec![
                section([section_label(theme, "Color scheme").into_any_element(), schemes.into_any_element()])
                    .into_any_element(),
                section([])
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .child(section_label(theme, "Toolbar layout"))
                    .child(crate::bounds::watching(layouts, "onboarding-layout"))
                    .into_any_element(),
                self.appearance_themes(theme, cx),
            ],
        );
        Page {
            hero: None,
            title: "Customize the look and feel of Rex Ox",
            subtitle: "Choose a color scheme, toolbar layout and theme.",
            card: Some(card),
            footer: self.footer(block, theme, cx),
        }
    }

    fn agents_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let loaded = self.onboarding_agents.clone();
        let status = loaded.as_ref();
        let checking = status.is_none();
        if checking && !self.onboarding_agents_probing {
            self.start_agents_probe(cx);
        }
        let (tone, badge, skill_action) = skill_badge(status);
        let install = |ws: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| ws.start_agents_setup(cx);
        let action = if self.onboarding_agents_installing || checking {
            let label = if checking { "Install" } else { "Installing…" };
            card_button(
                kit::button("onboarding-agents-install", label, ButtonStyle::Accent, false, theme, |_, _, _| {}),
                "onboarding-agents-install",
            )
        } else if skill_action == SkillAction::Reinstall {
            link("onboarding-agents-install", false, skill_action.label(), theme, Box::new(cx.listener(install)))
        } else {
            let label = skill_action.label();
            card_button(
                kit::button("onboarding-agents-install", label, ButtonStyle::Accent, true, theme, cx.listener(install)),
                "onboarding-agents-install",
            )
        };
        let (detail, detail_ink) = match status {
            Some(Err(e)) => (e.clone(), theme.danger),
            _ => ("Lets agents open panes, run commands and read output.".to_owned(), theme.muted),
        };
        let header = section([
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(theme.text))
                        .child("Rex Agent Skill"),
                )
                .child(status_pill(badge, tone, theme))
                .into_any_element(),
            div().text_size(px(12.0)).text_center().text_color(color(detail_ink)).child(detail).into_any_element(),
            div().mt(px(4.0)).child(action).into_any_element(),
        ])
        .items_center();
        let mut rows = vec![header.into_any_element()];
        for id in INTEGRATION_AGENTS {
            let Some((tone, label)) = agent_state(id, status) else { continue };
            let leading = div().when(label == "Not detected", |d| d.opacity(0.5)).child(agent_tile(
                id,
                theme,
                &kit::IconFinish::new(self.settings.icon_style, theme),
            ));
            rows.push(
                kit::row_with_leading(leading, agent_name(id), None, status_pill(label, tone, theme), theme)
                    .into_any_element(),
            );
        }
        Page {
            hero: None,
            title: "Let your agents drive Rex",
            subtitle: "Install the Rex skill so Claude Code, Codex, OpenCode and Pi know how to use Rex.",
            card: Some(card(theme, AGENTS_WIDTH, rows)),
            footer: self.footer(block, theme, cx),
        }
    }

    fn migration_page_state(&self) -> MigrationPage<'_> {
        MigrationPage::new(self.endpoint(), &self.local_server, self.onboarding_agents.as_ref(), self.onboarding_agy)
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

    fn migrate_page(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> Page {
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
        let copy = kit::icon_button(
            "onboarding-migrate-copy",
            IconName::Copy,
            "Copy Prompt",
            ButtonStyle::Neutral,
            true,
            theme,
            cx.listener(|ws, _, _, cx| {
                write_explicit_clipboard(MIGRATE_PROMPT.to_owned(), cx);
                ws.toast("Prompt copied", false);
                cx.notify();
            }),
        );
        let beside = kit::icon_button(
            "onboarding-migrate-terminal",
            IconName::Columns2,
            "Open a Terminal to the Right",
            ButtonStyle::Neutral,
            true,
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
                    .child(div().mt(px(15.0)).w(px(1.0)).h(px(44.0)).bg(kit::hairline(theme)))
                    .child(skip),
            );
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(px(8.0))
            .child(card_button(copy, "onboarding-migrate-copy"))
            .children(
                (choice == Some(MigrationChoice::Skip)).then(|| card_button(beside, "onboarding-migrate-terminal")),
            );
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
        let body = section([choices.into_any_element(), captions.into_any_element(), buttons.into_any_element()])
            .items_center()
            .gap(px(14.0));
        Page {
            hero: None,
            title: "Migrate your config to Rex Ox",
            subtitle: "Choose an agent to find your config and migrate it to Rex Ox.",
            card: Some(card(theme, PAGE_WIDTH, vec![body.into_any_element()])),
            footer: self.footer(block, theme, cx),
        }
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
        let Some(split) = self.migration_page_state().split(self.shown_id(), block, agent) else { return };
        let (Some(ctl), Some(connection)) = (self.installed_control().cloned(), self.close_connection()) else {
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
        let (block, server, session) = (block.to_owned(), self.endpoint().to_owned(), self.shown_id().to_owned());
        let control_id = self.incarnation();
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
                let active = ws.endpoint() == server
                    && ws.shown_id() == session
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

    fn finish_page(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let rows = [
            ("Command palette", Command::OpenPalette),
            ("Switch session", Command::OpenSessions),
            ("Split pane", Command::SplitRight),
        ];
        let mut listed: Vec<AnyElement> = Vec::new();
        for (label, command) in rows {
            let keys = match self.keys.hint(&command) {
                Some(hint) => keycaps(theme, &hint),
                None => div().text_size(px(12.0)).text_color(color(theme.muted)).child("Unassigned").into_any_element(),
            };
            listed.push(kit::row(label, None, keys, theme).min_h(px(44.0)).into_any_element());
        }
        let block = self.here_onboarding_block();
        let footer = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(primary(
                "onboarding-finish-start",
                "Start Using Rex Ox",
                false,
                theme,
                Some(Box::new(cx.listener(|ws, _, window, cx| ws.finish_onboarding(window, cx)))),
            ))
            .child(link(
                "onboarding-finish-back",
                true,
                "Return to Migration",
                theme,
                Box::new(cx.listener(move |ws, _, _, cx| ws.set_onboarding_step(&block, "migrate", cx))),
            ));
        Page {
            hero: None,
            title: "You're all set",
            subtitle: "A few keys worth knowing, from your keymap.",
            card: Some(card(theme, FINISH_WIDTH, listed)),
            footer: footer.into_any_element(),
        }
    }

    /// The Back and Continue row under every step between the first and the last.
    fn footer(&mut self, block: &str, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let step = self.onboarding_steps.get(block).cloned().unwrap_or_default();
        let back_to = prev(&step);
        let next_to = next(&step);
        let back = block.to_owned();
        let ahead = block.to_owned();
        let appearance = step == "appearance";
        let handles = if appearance { self.onboarding_footer_handles(block, FooterPage::Appearance, cx) } else { None };
        let migration = (step == "migrate").then(|| self.onboarding_migration.get(block)).flatten();
        let launching = migration.is_some_and(|m| m.launching);
        let hover = alpha(theme.accent, 0.24);
        let previous = div()
            .id("onboarding-previous")
            .role(Role::Button)
            .aria_label("Back")
            .size(px(34.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(alpha(theme.accent, 0.16))
            .text_color(color(theme.accent))
            .child(sized(IconName::ArrowLeft, 16.0));
        let previous = if launching {
            previous.opacity(0.55)
        } else {
            previous
                .when_some(handles.as_ref().map(|(first, _)| first), |d, focus| {
                    onboarding_action_focus(d, focus, color(Theme::ink_on(theme.bg)))
                })
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |ws, event, window, cx| {
                    if !appearance || ws.accepts_footer_click(event, FooterPage::Appearance, true, window) {
                        ws.set_onboarding_step(&back, back_to, cx);
                        if appearance && matches!(event, ClickEvent::Keyboard(_)) {
                            ws.surface.focus.focus(window, cx);
                        }
                    }
                }))
        };
        let forward = if step == "migrate" {
            let enabled = !launching && self.migration_page_state().can_continue(migration.and_then(|m| m.choice));
            let click = enabled
                .then(|| -> Click { Box::new(cx.listener(move |ws, _, _, cx| ws.continue_migration(&ahead, cx))) });
            primary("onboarding-continue", if launching { "Starting…" } else { "Continue" }, !launching, theme, click)
        } else {
            let click: Click = Box::new(cx.listener(move |ws, event, window, cx| {
                if !appearance || ws.accepts_footer_click(event, FooterPage::Appearance, false, window) {
                    ws.set_onboarding_step(&ahead, next_to, cx);
                    if appearance && matches!(event, ClickEvent::Keyboard(_)) {
                        ws.surface.focus.focus(window, cx);
                    }
                }
            }));
            primary_with_focus(
                "onboarding-continue",
                "Continue",
                true,
                theme,
                Some(click),
                handles.as_ref().map(|(_, second)| second),
            )
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .when(handles.is_some(), |d| d.tab_group())
            .child(Control::new(crate::bounds::watching(previous, "onboarding-previous"), !launching))
            .child(forward)
            .into_any_element()
    }

    /// The walkthrough's block, for pages that move the step themselves.
    fn here_onboarding_block(&self) -> String {
        session::blocks(self.snapshot().raw())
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
                    (
                        crate::integrations::probe_status(),
                        crate::diagnostics_window::binary::find_on_path("agy").is_some(),
                    )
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
            let (_, status) =
                cx.background_executor().spawn(async move { crate::integrations::run_setup(naming) }).await;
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
    fn page_scrollbar_keeps_the_padded_viewport_and_fixed_footer() {
        struct Fixture {
            height: Pixels,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(320.0))
                    .h(px(240.0))
                    .p(px(24.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(PageContent {
                        head: div().h(self.height),
                        thumb_colors: scrollbars::ThumbColors::new(&Theme::for_appearance(true)),
                    })
                    .child(div().flex_none().mt(px(20.0)).w(px(80.0)).h(px(32.0)).bg(color(0x123456)))
            }
        }
        let mut cx = ::gpui::TestAppContext::single();
        cx.update(|cx| {
            gpui_kit::init(cx);
            scrollbars::install(cx);
        });
        let window = cx.add_window(|_, _| Fixture { height: px(400.0) });
        let sample = |cx: &mut ::gpui::TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let scale = window.scale_factor();
                let ink = crate::scrollbar_style::thumb_color(&Theme::for_appearance(true));
                let quads = window.painted_quads();
                let thumb = quads.iter().find(|quad| {
                    quad.bounds.size.width == crate::scrollbar_style::WIDTH.scale(scale)
                        && quad.background.as_solid() == Some(ink)
                });
                let footer = quads.iter().find(|quad| quad.background.as_solid() == Some(color(0x123456))).unwrap();
                (thumb.map(|quad| quad.bounds), footer.bounds, scale)
            })
            .unwrap()
        };
        assert!(sample(&mut cx).0.is_none(), "the bar hides at rest");
        ::gpui::VisualTestContext::from_window(window.into(), &cx).simulate_mouse_move(
            point(px(294.0), px(100.0)),
            None,
            Default::default(),
        );
        let (thumb, footer, scale) = sample(&mut cx);
        let thumb = thumb.expect("the pointer at the edge reveals the bar");
        assert_eq!(thumb.top(), px(25.0).scale(scale));
        assert_eq!(thumb.right(), px(295.0).scale(scale));
        assert!(thumb.bottom() <= px(164.0).scale(scale));
        assert_eq!(footer, Bounds::new(point(px(120.0), px(184.0)), size(px(80.0), px(32.0))).scale(scale));

        window
            .update(&mut cx, |fixture, _, cx| {
                fixture.height = px(40.0);
                cx.notify();
            })
            .unwrap();
        let (thumb, footer, scale) = sample(&mut cx);
        assert!(thumb.is_none());
        assert_eq!(footer, Bounds::new(point(px(120.0), px(134.0)), size(px(80.0), px(32.0))).scale(scale));
    }

    #[::core::prelude::v1::test]
    fn welcome_tab_routes_to_the_footer_and_enter_advances() {
        use crate::workspace::{
            bind_keys,
            tests::{focused_pane_view, with_test_workspace},
        };

        let name = "welcome_tab_routes_to_the_footer_and_enter_advances";
        with_test_workspace(module_path!(), name, |workspace, app| {
            bind_keys(app);
            workspace
                .update(app, |ws, window, cx| {
                    crate::workspace::tests::show_test_session(ws, "welcome-fixture");
                    let mut snapshot = focused_pane_view(FLAVOR);
                    let layer = &mut snapshot["windows"][0]["layers"][0];
                    layer["kind"] = json!("tiled");
                    layer["layout"] = json!({"block_id": "b1"});
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    crate::workspace::tests::mark_test_attached(ws);
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
            // The stage prepaints the pane before the next frame can mount the overlay.
            for _ in 0..2 {
                app.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            }
            let (advance, skip, pane) = workspace
                .update(app, |ws, _, _| {
                    let focus = ws.current_footer_focus().expect("the tiled Welcome pane and its footer rendered");
                    (focus.first.clone(), focus.second.clone(), ws.surface.focus.clone())
                })
                .unwrap();
            let send = |app: &mut App, key: &'static str, down: bool, up: bool| {
                app.update_window(workspace.into(), |_, window, cx| {
                    let keystroke = Keystroke::parse(key).unwrap();
                    if down {
                        window.dispatch_event(
                            PlatformInput::KeyDown(KeyDownEvent {
                                keystroke: keystroke.clone(),
                                is_held: false,
                                prefer_character_input: false,
                            }),
                            cx,
                        );
                    }
                    if up {
                        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                    }
                })
                .unwrap();
            };
            let stroke = |app: &mut App, key: &'static str, expected: &FocusHandle| {
                app.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                send(app, key, true, true);
                app.update_window(workspace.into(), |_, window, _| {
                    assert!(expected.is_focused(window), "wrong focus after {key}");
                })
                .unwrap();
            };
            workspace
                .update(app, |ws, window, cx| {
                    gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "", None, window, cx);
                })
                .unwrap();
            send(app, "multi_key", true, true);
            stroke(app, "tab", &pane);
            workspace
                .update(app, |ws, window, cx| {
                    gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "´", None, window, cx);
                })
                .unwrap();
            stroke(app, "shift-tab", &pane);
            workspace.update(app, gpui_kit::EntityInputHandler::unmark_text).unwrap();
            stroke(app, "tab", &advance);
            stroke(app, "tab", &skip);
            stroke(app, "shift-tab", &advance);
            stroke(app, "escape", &advance);
            assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Welcome));
            stroke(app, "enter", &pane);
            assert_eq!(workspace.read(app).unwrap().onboarding_steps.get("b1").map(String::as_str), Some("appearance"));
        });
    }

    #[::core::prelude::v1::test]
    fn appearance_footer_routes_keyboard_and_rejects_a_stale_release() {
        use crate::workspace::{
            bind_keys,
            tests::{focused_pane_view, with_test_workspace},
        };

        let name = "appearance_footer_routes_keyboard_and_rejects_a_stale_release";
        with_test_workspace(module_path!(), name, |workspace, app| {
            bind_keys(app);
            workspace
                .update(app, |ws, window, cx| {
                    crate::workspace::tests::show_test_session(ws, "appearance-fixture");
                    let mut snapshot = focused_pane_view(FLAVOR);
                    let layer = &mut snapshot["windows"][0]["layers"][0];
                    layer["kind"] = json!("tiled");
                    layer["layout"] = json!({"block_id": "b1"});
                    crate::workspace::tests::show_test_snapshot(ws, snapshot);
                    crate::workspace::tests::mark_test_attached(ws);
                    ws.onboarding_steps.insert("b1".into(), "appearance".into());
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();

            let draw = |app: &mut App| {
                app.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            let handles = |app: &App| {
                let focus = workspace.read(app).unwrap().current_footer_focus().expect("a placed footer");
                assert!(focus.page == FooterPage::Appearance);
                (focus.first.clone(), focus.second.clone())
            };
            let send = |app: &mut App, key: &'static str, down: bool, up: bool| {
                app.update_window(workspace.into(), |_, window, cx| {
                    let keystroke = Keystroke::parse(key).unwrap();
                    if down {
                        window.dispatch_event(
                            PlatformInput::KeyDown(KeyDownEvent {
                                keystroke: keystroke.clone(),
                                is_held: false,
                                prefer_character_input: false,
                            }),
                            cx,
                        );
                    }
                    if up {
                        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                    }
                })
                .unwrap();
            };
            let stroke = |app: &mut App, key, expected: &FocusHandle| {
                draw(app);
                send(app, key, true, true);
                app.update_window(workspace.into(), |_, window, _| {
                    assert!(expected.is_focused(window), "wrong focus after {key}");
                })
                .unwrap();
            };
            draw(app);
            draw(app);
            let (back, advance) = handles(app);
            let pane = workspace.read(app).unwrap().surface.focus.clone();
            workspace
                .update(app, |ws, window, cx| {
                    gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "", None, window, cx);
                })
                .unwrap();
            send(app, "multi_key", true, true);
            stroke(app, "tab", &pane);
            workspace
                .update(app, |ws, window, cx| {
                    gpui_kit::EntityInputHandler::replace_and_mark_text_in_range(ws, None, "´", None, window, cx);
                })
                .unwrap();
            stroke(app, "shift-tab", &pane);
            workspace.update(app, gpui_kit::EntityInputHandler::unmark_text).unwrap();
            stroke(app, "tab", &back);
            stroke(app, "tab", &advance);
            stroke(app, "shift-tab", &back);
            draw(app);
            send(app, "space", true, true);
            assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Welcome));
            draw(app);

            workspace
                .update(app, |ws, _, _| {
                    ws.onboarding_steps.insert("b1".into(), "appearance".into());
                })
                .unwrap();
            draw(app);
            let (back, advance) = handles(app);
            stroke(app, "tab", &back);
            stroke(app, "tab", &advance);
            draw(app);
            send(app, "enter", true, false);
            workspace
                .update(app, |ws, _, _| {
                    // The old frame may still dispatch key-up while another session has taken over.
                    crate::workspace::tests::show_test_session(ws, "other-fixture");
                })
                .unwrap();
            assert!(workspace.read(app).unwrap().current_footer_focus().is_none());
            send(app, "enter", false, true);
            assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Appearance));

            workspace
                .update(app, |ws, window, cx| {
                    crate::workspace::tests::show_test_session(ws, "appearance-fixture");
                    ws.surface.focus.focus(window, cx);
                })
                .unwrap();
            draw(app);
            let (back, advance) = handles(app);
            stroke(app, "tab", &back);
            stroke(app, "tab", &advance);
            draw(app);
            send(app, "enter", true, false);
            workspace
                .update(app, |ws, window, _| {
                    // Change only the accepted step while the old frame still owns focus.
                    ws.onboarding_steps.insert("b1".into(), String::new());
                    assert!(advance.is_focused(window));
                    assert!(ws.current_footer_focus().is_none());
                })
                .unwrap();
            send(app, "enter", false, true);
            assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Welcome));

            draw(app);
            let welcome = workspace
                .update(app, |ws, window, cx| {
                    let focus = ws.current_footer_focus().expect("the new Welcome footer rendered");
                    assert!(focus.page == FooterPage::Welcome);
                    assert!(focus.first != advance);
                    let first = focus.first.clone();
                    ws.surface.focus.focus(window, cx);
                    first
                })
                .unwrap();
            stroke(app, "tab", &welcome);
            draw(app);
            send(app, "space", true, true);
            assert!(workspace.read(app).unwrap().footer_page("b1") == Some(FooterPage::Appearance));

            draw(app);
            let (back, advance) = handles(app);
            stroke(app, "tab", &back);
            stroke(app, "tab", &advance);
            draw(app);
            send(app, "enter", true, true);
            // Check the result, then restore Appearance before teardown can render Agents and start its probe.
            assert_eq!(workspace.read(app).unwrap().onboarding_steps.get("b1").map(String::as_str), Some("agents"));
            workspace
                .update(app, |ws, _, _| {
                    ws.onboarding_steps.insert("b1".into(), "appearance".into());
                })
                .unwrap();
        });
    }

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
        let mut offered: Vec<_> = TOOLBAR_LAYOUT_SEGMENTS.iter().map(|c| c.2.key()).collect();
        let mut all: Vec<_> = crate::settings::ToolbarLayout::ALL.iter().map(|l| l.key()).collect();
        offered.sort_unstable();
        all.sort_unstable();
        assert_eq!(offered, all);
    }

    #[::core::prelude::v1::test]
    fn agents_card_badges_the_skill_and_each_agent() {
        assert_eq!(skill_badge(None), (RollupTone::Muted, "Checking…", SkillAction::Install));
        assert_eq!(agent_state("pi", None), Some((RollupTone::Muted, "Checking…")));
        let failed: Result<SkillStatus, String> = Err("rex skill status failed".into());
        assert_eq!(skill_badge(Some(&failed)), (RollupTone::Error, "Could not check", SkillAction::Install));
        assert_eq!(agent_state("pi", Some(&failed)), None);
        let fresh = crate::integrations::parse_status_json(
            r#"{"harnesses":[
                {"id":"claude","detected":true,"items":[{"kind":"skill","state":"missing"}]},
                {"id":"codex","detected":false,"items":[{"kind":"skill","state":"missing"}]}
            ]}"#,
        );
        assert_eq!(skill_badge(Some(&fresh)), (RollupTone::Muted, "Recommended", SkillAction::Install));
        assert_eq!(agent_state("claude", Some(&fresh)), Some((RollupTone::Muted, "Not installed")));
        assert_eq!(agent_state("codex", Some(&fresh)), Some((RollupTone::Muted, "Not detected")));
        assert_eq!(agent_state("pi", Some(&fresh)), None);
        let installed = crate::integrations::parse_status_json(
            r#"{"harnesses":[{"id":"claude","detected":true,"items":[{"kind":"skill","state":"current"}]}]}"#,
        );
        assert_eq!(skill_badge(Some(&installed)), (RollupTone::Ok, "Installed", SkillAction::Reinstall));
        let partial = crate::integrations::parse_status_json(
            r#"{"harnesses":[
                {"id":"claude","detected":true,"items":[{"kind":"skill","state":"current"}]},
                {"id":"codex","detected":true,"items":[{"kind":"skill","state":"missing"}]},
                {"id":"opencode","detected":true,"items":[{"kind":"skill","state":"missing"}]},
                {"id":"pi","detected":true,"items":[{"kind":"skill","state":"missing"}]}
            ]}"#,
        );
        assert_eq!(
            skill_badge(Some(&partial)),
            (RollupTone::Warn, "Partially installed", SkillAction::InstallRemaining)
        );
        let outdated = crate::integrations::parse_status_json(
            r#"{"harnesses":[{"id":"claude","detected":true,"items":[{"kind":"skill","state":"outdated"}]}]}"#,
        );
        assert_eq!(skill_badge(Some(&outdated)), (RollupTone::Warn, "Update available", SkillAction::Update));
        let foreign = crate::integrations::parse_status_json(
            r#"{"harnesses":[{"id":"claude","detected":true,"items":[{"kind":"skill","state":"foreign"}]}]}"#,
        );
        assert_eq!(skill_badge(Some(&foreign)), (RollupTone::Error, "Needs attention", SkillAction::Install));
    }

    #[::core::prelude::v1::test]
    fn agents_setup_uses_the_default_when_only_hooks_are_installed() {
        let settings = Settings { agents_name_sessions: true, ..Default::default() };
        let status = crate::integrations::parse_status_json(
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
            let status = crate::integrations::parse_status_json(raw);
            assert!(status.is_ok(), "{raw}");
            assert_eq!(agents_setup_naming(&status, &settings), None, "{raw}");
        }
    }

    #[::core::prelude::v1::test]
    fn agents_setup_omits_the_flag_when_status_is_unusable() {
        let settings = Settings { agents_name_sessions: true, ..Default::default() };
        for raw in ["{}", r#"{"harnesses":[]}"#] {
            let status = crate::integrations::parse_status_json(raw);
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

        let status = crate::integrations::parse_status_json(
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
        assert!(!crate::integrations::INTEGRATION_AGENTS.contains(&"agy"));
    }

    #[::core::prelude::v1::test]
    fn migration_finds_antigravity_on_path_not_in_skill_status() {
        let local = "/lab/server.sock";
        let status =
            crate::integrations::parse_status_json(r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#);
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
        use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace_at};
        use futures::StreamExt;
        let endpoint = std::env::temp_dir().join("onboarding-fixture.sock");
        with_test_workspace_at(
            module_path!(),
            "migration_split_supersedes_navigation_before_the_peer_answers",
            endpoint.to_str().unwrap(),
            |handle, app| {
                handle
                    .update(app, |ws, _, cx| {
                        let (rt, mut peer) = install_test_terminal_peer(ws);
                        ws.onboarding_agents = Some(crate::integrations::parse_status_json(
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
            harnesses: crate::integrations::INTEGRATION_AGENTS
                .iter()
                .map(|id| crate::integrations::HarnessStatus {
                    id: (*id).to_owned(),
                    detected: true,
                    session_naming: crate::integrations::SessionNaming::Unreported,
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
