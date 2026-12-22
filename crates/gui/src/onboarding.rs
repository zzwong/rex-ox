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
mod opening;
mod reopen;
mod steps;
mod theme_row;

pub(crate) use appearance::ThemeStrip;
pub(crate) use opening::Opening;
pub(crate) use steps::StepMotion;
use steps::{Part, StepPage, travelers};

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

use crate::icons::{APP_LOGO, IconName, sized};

use crate::{
    a11y::Control,
    integrations::{HarnessStatus, INTEGRATION_AGENTS, MIGRATION_AGENTS, RollupTone, SkillStatus, agent_program},
    scrollbars,
    settings::{ColorScheme, Settings},
    settings_window::{
        drawings,
        integrations_page::{agent_tile, status_pill},
        interface_page::{TOOLBAR_LAYOUT_TILES, appearance_tile},
        kit::{self, ButtonStyle},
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
    rex_core::block_view::Interface::of_row(block).view() == rex_core::block_view::View::Onboarding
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

/// Below this pane height the picture shrinks, so more of the card shows above
/// the Back and Continue row at 900x620.
const SHORT_PANE: f32 = 700.0;

/// The picture's side on a step: large where it is most of the page, small
/// above a tall card.
fn hero_side(step: &str, short: bool) -> f32 {
    match (step, short) {
        ("appearance" | "agents" | "migrate", false) => 64.0,
        ("appearance" | "agents" | "migrate", true) => 48.0,
        ("finish", false) => 96.0,
        ("finish", true) => 64.0,
        (_, false) => 128.0,
        (_, true) => 96.0,
    }
}

/// The widest a step's card gets. The other steps' cards are narrower.
const PAGE_WIDTH: f32 = 640.0;
const APPEARANCE_WIDTH: f32 = 560.0;
const AGENTS_WIDTH: f32 = 400.0;
const FINISH_WIDTH: f32 = 420.0;
/// Between the pictures in a row of choices.
const CHOICE_GAP: f32 = 12.0;

/// What a step draws over the walkthrough's pane under the picture: a title
/// and a line under it, an optional card, and the actions that stay in view
/// below the scrolling part.
struct Page {
    title: &'static str,
    subtitle: &'static str,
    card: Option<AnyElement>,
    footer: AnyElement,
}

#[derive(gpui_kit::IntoElement)]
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
/// `check` is how much of the check shows.
fn app_hero(theme: &Theme, side: f32, check: f32) -> AnyElement {
    let badge = side * 0.3;
    div()
        .relative()
        .size(px(side))
        .flex_none()
        .child(img(APP_LOGO).size(px(side)))
        .when(check > 0.0, |d| {
            d.child(
                div()
                    .opacity(check)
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
        .w_full()
        .text_size(px(23.0))
        .line_height(relative(1.2))
        .font_weight(FontWeight::SEMIBOLD)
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
        .max_w(px(430.0))
        .child(text.to_owned())
        .into_any_element()
}

/// A card no wider than `width`, set off from the page by its ground, with a
/// hairline between sections. High contrast gives it an edge as well.
fn card(theme: &Theme, width: f32, sections: Vec<AnyElement>) -> AnyElement {
    let line = kit::hairline(theme);
    div()
        .w_full()
        .max_w(px(width))
        .rounded(px(14.0))
        .bg(color(mix(theme.bg, theme.raised, 0.55)))
        .when(theme.high_contrast, |d| d.border_1().border_color(line))
        .overflow_hidden()
        .flex()
        .flex_col()
        .children(
            sections
                .into_iter()
                .enumerate()
                .map(|(i, section)| div().when(i > 0, |d| d.border_t_1().border_color(line)).child(section)),
        )
        .into_any_element()
}

const CARD_PADDING: f32 = 18.0;
const SECTION_PADDING: f32 = 12.0;

fn section(children: impl IntoIterator<Item = AnyElement>) -> Div {
    div().px(px(CARD_PADDING)).py(px(SECTION_PADDING)).flex().flex_col().gap(px(8.0)).children(children)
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

/// A text action, which tints under the pointer.
fn link(id: &'static str, label: &'static str, ink: u32, theme: &Theme, on_click: Click) -> AnyElement {
    link_with_focus(id, label, ink, theme, on_click, None)
}

fn link_with_focus(
    id: &'static str,
    label: &'static str,
    ink: u32,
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
        .text_color(color(ink))
        .hover(move |s| s.bg(hover))
        .when_some(focus, |d, focus| onboarding_action_focus(d, focus, color(Theme::ink_on(theme.bg))))
        .on_click(on_click)
        .child(label);
    crate::bounds::watching(link, id).into_any_element()
}

/// The way back, beside the main button. Without a click it's dimmed.
fn back_button(id: &'static str, theme: &Theme, on_click: Option<Click>, focus: Option<&FocusHandle>) -> AnyElement {
    let enabled = on_click.is_some();
    let hover = alpha(theme.accent, 0.24);
    let button = div()
        .id(id)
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
    let button = match on_click {
        Some(on_click) => button
            .when_some(focus, |d, focus| onboarding_action_focus(d, focus, color(Theme::ink_on(theme.bg))))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(on_click),
        None => button.opacity(0.55),
    };
    Control::new(crate::bounds::watching(button, id), enabled).into_any_element()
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
        drawing_stage: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !drawing_stage || !session::blocks(self.snapshot().raw()).any(is_onboarding) {
            self.onboarding_footer_focus = None;
            self.onboarding_motion.cut();
            return None;
        }
        let workspace = cx.entity();
        let theme = theme.clone();
        // Prepaint after the stage has placed its panes, but before the popovers above the page.
        Some(
            canvas(
                move |_, window, cx| {
                    let (rect, mut page) = workspace.update(cx, |ws, cx| ws.onboarding_page_at_pane(&theme, window, cx))?;
                    page.prepaint_as_root(rect.origin, rect.size.map(AvailableSpace::Definite), window, cx);
                    Some(page)
                },
                |_, page, window, cx| {
                    if let Some(mut page) = page {
                        page.paint(window, cx);
                    }
                },
            )
            .absolute()
            .size(px(0.0))
            .into_any_element(),
        )
    }

    fn onboarding_page_at_pane(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Bounds<Pixels>, AnyElement)> {
        let Some((block, pane)) = session::blocks(self.snapshot().raw())
            .filter(|b| is_onboarding(b))
            .filter_map(|b| b["block_id"].as_str())
            .find_map(|b| self.painted_bounds(b).map(|r| (b.to_owned(), r)))
        else {
            self.onboarding_footer_focus = None;
            self.onboarding_motion.cut();
            return None;
        };
        if self.footer_page(&block).is_none() {
            self.onboarding_footer_focus = None;
        }
        let inset = self.pane_inset(&block, pane);
        let rect = Bounds {
            origin: point(pane.origin.x, pane.origin.y + px(inset)),
            size: size(pane.size.width, (pane.size.height - px(inset)).max(px(0.0))),
        };
        let short = rect.size.height < px(SHORT_PANE);
        let step = self.onboarding_steps.get(&block).cloned().unwrap_or_default();
        let mut frame = self.onboarding_motion.frame(&block, &step, self.motion, cx.background_executor().now());
        if frame.moving() {
            self.animate_stage_window(window);
        }
        if frame.entered && step == "appearance" {
            self.onboarding_themes.place_picked();
        }
        if window.is_a11y_active() {
            // Nothing can hide the old page's controls from a screen reader.
            frame.leaving.clear();
        }
        let check = |step: &str, opacity| if step == "finish" { opacity } else { 0.0 };
        let mut checked = check(&step, frame.page.opacity);
        let mut headings = Vec::new();
        let mut pages = Vec::new();
        for at in &frame.leaving {
            checked = f32::max(checked, check(&at.step, at.opacity));
            let (title, page) = self.onboarding_step(&block, at, short, theme, cx);
            headings.push((title, at.opacity));
            pages.push(page.opacity(at.opacity));
        }
        let (title, page) = self.onboarding_step(&block, &frame.page, short, theme, cx);
        headings.push((title, frame.page.opacity));
        // The pages under this one are only pictures of where the user was.
        pages.push(page.occlude());
        Some((
            rect,
            div()
                .w(rect.size.width)
                .h(rect.size.height)
                .debug_selector(|| "onboarding-page".into())
                .occlude()
                .overflow_hidden()
                .bg(color(theme.bg))
                .children(pages)
                .children(travelers(&frame.page, headings, checked, theme))
                .into_any_element(),
        ))
    }

    /// One step's page, with its title.
    fn onboarding_step(
        &mut self,
        block: &str,
        at: &StepPage,
        short: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> (&'static str, Stateful<Div>) {
        let step = at.step.as_str();
        let page = match step {
            "appearance" => self.appearance_page(block, at, theme, cx),
            "agents" => self.agents_page(block, at, theme, cx),
            "migrate" => self.migrate_page(block, at, theme, cx),
            "finish" => self.finish_page(block, at, theme, cx),
            _ => self.welcome_page(block, at, theme, cx),
        };
        let hero = app_hero(theme, hero_side(step, short), if step == "finish" { 1.0 } else { 0.0 });
        // The leaving page fades as a whole, since the parts that travel aren't drawn in it.
        let opacity = if at.live { at.opacity } else { 1.0 };
        let head = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .child(at.part(Part::Hero, hero).mb(px(20.0)))
            .child(at.part(Part::Heading, heading(theme, page.title)).w_full())
            .child(div().opacity(opacity).child(subtitle(theme, page.subtitle)))
            .children(
                page.card.map(|card| div().w_full().mt(px(18.0)).flex().justify_center().opacity(opacity).child(card)),
            );
        // The content scrolls on its own and the actions stay below it, so a
        // short pane never pushes Back and Continue out of view.
        let content = PageContent { head, thumb_colors: scrollbars::ThumbColors::new(theme) };
        let drawn = div()
            .id(SharedString::from(format!("onboarding-page-{step}")))
            .absolute()
            .inset_0()
            .px(px(24.0))
            // Low enough for the appearance step to fit whole in a window 800 px high.
            .py(px(14.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(content)
            .child(div().flex_none().mt(px(18.0)).child(page.footer));
        (page.title, drawn)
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
        at: &StepPage,
        cx: &mut Context<Self>,
    ) -> Option<(FocusHandle, FocusHandle)> {
        if !at.live {
            return None;
        }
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

    fn welcome_page(&mut self, block: &str, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let handles = self.onboarding_footer_handles(block, FooterPage::Welcome, at, cx);
        let block = block.to_owned();
        let footer = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .tab_group()
            .child(at.main_action(primary_with_focus(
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
            )))
            .child(at.aside(link_with_focus(
                "onboarding-welcome-skip",
                "Skip for now",
                theme.muted,
                theme,
                Box::new(cx.listener(|ws, event, window, cx| {
                    if ws.accepts_footer_click(event, FooterPage::Welcome, false, window) {
                        ws.finish_onboarding(window, cx);
                    }
                })),
                handles.as_ref().map(|(_, second)| second),
            )));
        Page {
            title: WALKTHROUGH_TITLE,
            subtitle: "Pick how it looks, set up your coding agents, and bring your terminal config with you.",
            card: None,
            footer: footer.into_any_element(),
        }
    }

    fn appearance_page(&mut self, block: &str, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let mut schemes = div()
            .id("onboarding-schemes")
            .role(Role::RadioGroup)
            .aria_label("Color scheme")
            .flex()
            .flex_wrap()
            .gap(px(CHOICE_GAP));
        for scheme in ColorScheme::ALL.iter().copied() {
            let cmd = Command::Appearance(scheme.as_appearance());
            let id = SharedString::from(format!("onboarding-scheme-{}", scheme.key()));
            let tile = appearance_tile(
                id.clone(),
                scheme.label(),
                scheme == self.settings.color_scheme,
                drawings::scheme(scheme),
                theme,
                cx.listener(move |ws, _, window, cx| ws.command_in(cmd.clone(), window, cx)),
            );
            schemes = schemes.child(crate::bounds::watching(tile.flex_none(), id));
        }
        let mut layouts = div()
            .id("onboarding-layout")
            .role(Role::RadioGroup)
            .aria_label("Toolbar layout")
            .flex()
            .flex_wrap()
            .gap(px(CHOICE_GAP));
        for (label, layout) in TOOLBAR_LAYOUT_TILES {
            let cmd = Command::Setting("client.setting.interface.toolbar.layout", Some(json!(layout.key())));
            let id = SharedString::from(format!("onboarding-layout-{}", layout.key()));
            let tile = appearance_tile(
                id.clone(),
                label,
                layout == self.settings.toolbar_layout,
                drawings::layout(layout, theme),
                theme,
                cx.listener(move |ws, _, window, cx| ws.command_in(cmd.clone(), window, cx)),
            );
            layouts = layouts.child(crate::bounds::watching(tile.flex_none(), id));
        }
        let card = card(
            theme,
            APPEARANCE_WIDTH,
            vec![
                section([section_label(theme, "Color scheme").into_any_element(), schemes.into_any_element()])
                    .into_any_element(),
                section([section_label(theme, "Toolbar layout").into_any_element(), layouts.into_any_element()])
                    .into_any_element(),
                self.appearance_themes(at.live, theme, cx),
            ],
        );
        Page {
            title: "Make it yours",
            subtitle: "Everything here changes as you pick it.",
            card: Some(card),
            footer: self.footer(block, at, theme, cx),
        }
    }

    fn agents_page(&mut self, block: &str, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let loaded = self.onboarding_agents.clone();
        let status = loaded.as_ref();
        let checking = status.is_none();
        if checking && at.live && !self.onboarding_agents_probing {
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
            link("onboarding-agents-install", skill_action.label(), theme.accent, theme, Box::new(cx.listener(install)))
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
            title: "Let your agents drive Rex",
            subtitle: "Install the Rex skill so Claude Code, Codex, OpenCode and Pi know how to use Rex.",
            card: Some(card(theme, AGENTS_WIDTH, rows)),
            footer: self.footer(block, at, theme, cx),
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

    fn migrate_page(&mut self, block: &str, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let local = self.migration_page_state().local;
        if local
            && at.live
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
            title: "Migrate your config to Rex Ox",
            subtitle: "Choose an agent to find your config and migrate it to Rex Ox.",
            card: Some(card(theme, PAGE_WIDTH, vec![body.into_any_element()])),
            footer: self.footer(block, at, theme, cx),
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

    fn finish_page(&mut self, block: &str, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> Page {
        let rows = [
            ("Command palette", Command::OpenPalette),
            ("Switch session", Command::OpenSessions),
            ("Split pane", Command::SplitRight),
        ];
        let mut listed: Vec<AnyElement> = Vec::new();
        for (index, (label, command)) in rows.into_iter().enumerate() {
            let keys = match self.keys.hint(&command) {
                Some(hint) => crate::keycaps::keycaps(&hint, color(theme.muted))
                    .id(("onboarding-shortcut", index))
                    .role(accesskit::Role::Label)
                    .aria_value(hint)
                    .into_any_element(),
                None => div().text_size(px(12.0)).text_color(color(theme.muted)).child("Unassigned").into_any_element(),
            };
            listed.push(kit::row(label, None, keys, theme).min_h(px(44.0)).into_any_element());
        }
        let block = block.to_owned();
        let back: Click = Box::new(cx.listener(move |ws, _, _, cx| ws.set_onboarding_step(&block, "migrate", cx)));
        let footer = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(at.aside(back_button("onboarding-finish-back", theme, Some(back), None)))
            .child(at.main_action(primary(
                "onboarding-finish-start",
                "Start Using Rex Ox",
                false,
                theme,
                Some(Box::new(cx.listener(|ws, _, window, cx| ws.finish_onboarding(window, cx)))),
            )));
        Page {
            title: "You're all set",
            subtitle: "Three keys to start with.",
            card: Some(card(theme, FINISH_WIDTH, listed)),
            footer: footer.into_any_element(),
        }
    }

    /// The Back and Continue row under every step between the first and the last.
    fn footer(&mut self, block: &str, at: &StepPage, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let step = at.step.clone();
        let back_to = prev(&step);
        let next_to = next(&step);
        let back = block.to_owned();
        let ahead = block.to_owned();
        let appearance = step == "appearance";
        let handles =
            if appearance { self.onboarding_footer_handles(block, FooterPage::Appearance, at, cx) } else { None };
        let migration = (step == "migrate").then(|| self.onboarding_migration.get(block)).flatten();
        let launching = migration.is_some_and(|m| m.launching);
        let previous = (!launching).then(|| -> Click {
            Box::new(cx.listener(move |ws, event, window, cx| {
                if !appearance || ws.accepts_footer_click(event, FooterPage::Appearance, true, window) {
                    ws.set_onboarding_step(&back, back_to, cx);
                    if appearance && matches!(event, ClickEvent::Keyboard(_)) {
                        ws.surface.focus.focus(window, cx);
                    }
                }
            }))
        });
        let previous = back_button("onboarding-previous", theme, previous, handles.as_ref().map(|(first, _)| first));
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
            .child(at.aside(previous))
            .child(at.main_action(forward))
            .into_any_element()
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
mod tests;
