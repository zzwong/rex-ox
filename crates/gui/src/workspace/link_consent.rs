//! Clicks on links in terminal output, and the prompt that asks before one
//! opens another app.
//!
//! A web, mail or file link opens on the click. A link to an app opens as
//! Settings > Terminal > Links that open apps says. Under Ask First the click
//! asks, in the window, showing the whole URI; Always Open on the prompt
//! trusts that one URI from then on. The prompt is tied to the link it was
//! opened for: if the pane, tab, session, connection, gesture or policy
//! changes, or the clicked cell stops showing that URI, it closes and
//! nothing opens.

use std::{
    future::Future,
    io,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use rex_core::pane::PanePoint;

use super::{Command, SurfaceKey, Workspace};
use crate::{
    links::{self, CustomUri, Decision, Location, Projection, Rows, TerminalTarget},
    setting_actions::CUSTOM_SCHEMES_ACTION,
    settings::{CustomSchemes, LinkHandling, Settings},
    term::LinkViewRevision,
    theme::{Theme, alpha, color},
    trusted_links::TrustedLinks,
};

const LINK_OPEN_FAILED: &str = "Couldn't open the link. Check your default app.";

pub(super) struct DirectLink {
    pub(super) surface: SurfaceKey,
    pub(super) block: String,
    pub(super) url: String,
    rows: Rows,
    pointer: Point<Pixels>,
}

impl DirectLink {
    pub(super) fn handoff(self, ws: &mut Workspace, forwarded: Option<&str>, cx: &mut Context<Workspace>) {
        ws.with_surface(self.surface, |ws| {
            ws.report_link_failure(links::open_with_result(forwarded.unwrap_or(&self.url), cx), LINK_OPEN_FAILED, cx);
            ws.finish_terminal_link(&self.block, self.rows, self.url, self.pointer);
            ws.redraw_entered_stage(cx);
        });
    }
}

/// Where a prompted link came from: what the window showed, and the cell
/// and gesture of the click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    epoch: u64,
    incarnation: u64,
    cwd: Option<String>,
    server: String,
    session: String,
    tab: Option<String>,
    block: String,
    cell: (u16, u16),
    projection: Option<Projection>,
    handling: LinkHandling,
}

/// What the window holds when the prompt is answered, or on any frame
/// while it is up.
pub(super) struct Now {
    /// `None` once the click's pane is no longer shown on that connection.
    source: Option<Source>,
    target: Option<PromptTarget>,
    handling: LinkHandling,
    policy: CustomSchemes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    Cancel,
    OpenOnce,
    AlwaysOpen,
    CopyLocation,
    Reveal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PromptTarget {
    App(CustomUri),
    Source(Location),
}

impl PromptTarget {
    fn parse(text: &str) -> Option<Self> {
        if let Some(location) = Location::parse(text) {
            return Some(Self::Source(location));
        }
        CustomUri::parse(text).map(Self::App)
    }

    fn relative(&self) -> bool {
        matches!(self, Self::Source(location) if !location.path.starts_with('/'))
    }

    fn answers(&self) -> [Answer; 3] {
        match self {
            Self::App(_) => [Answer::Cancel, Answer::OpenOnce, Answer::AlwaysOpen],
            Self::Source(_) => [Answer::Cancel, Answer::CopyLocation, Answer::Reveal],
        }
    }
}

/// How long the buttons ignore the pointer once the prompt appears. The card
/// opens centred, so without this the second click of a double-click on the
/// link, or a click repeated because nothing seemed to happen, would land on
/// whichever button sits there.
const ARMING: Duration = Duration::from_millis(500);

/// Whether a click on `button` answers the prompt: only one whose press
/// began on that same button once the prompt had armed. A press from
/// before the prompt appeared was never recorded, so it never counts.
fn click_counts(shown: Instant, press: Option<(usize, Instant)>, button: usize) -> bool {
    press.is_some_and(|(pressed, at)| pressed == button && at >= shown + ARMING)
}

#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    /// Close the prompt; nothing opens and nothing is saved.
    Close,
    Open(CustomUri),
    CopyLocation(String),
    Reveal(Location),
    /// Keep the prompt up with an explanation and the other choices available.
    Retry(String),
}

/// The question itself, apart from how it is drawn.
#[derive(Clone, Debug)]
pub(super) struct Request {
    id: u64,
    source: Source,
    target: PromptTarget,
}

impl Request {
    /// Whether the click that asked still stands, in this window's state.
    fn stands(&self, now: &Now) -> bool {
        now.source.as_ref() == Some(&self.source)
            && now.target.as_ref() == Some(&self.target)
            && now.handling == self.source.handling
            && (matches!(self.target, PromptTarget::Source(_)) || now.policy == CustomSchemes::AskFirst)
    }

    /// Settles an answer. `committed` reads the gesture and policy the
    /// settings file holds now, which another process may have changed;
    /// `remember` saves the URI as trusted. Neither runs unless needed.
    fn decide(
        &self,
        answer: Answer,
        now: &Now,
        committed: impl FnOnce() -> io::Result<(LinkHandling, CustomSchemes)>,
        remember: impl FnOnce(&CustomUri) -> io::Result<()>,
    ) -> Outcome {
        if answer == Answer::Cancel || !self.stands(now) {
            return Outcome::Close;
        }
        let Ok((handling, policy)) = committed() else { return Outcome::Close };
        if handling != self.source.handling || handling == LinkHandling::Off {
            return Outcome::Close;
        }
        match (&self.target, answer) {
            (PromptTarget::Source(location), Answer::CopyLocation) => Outcome::CopyLocation(location.text()),
            (PromptTarget::Source(location), Answer::Reveal) => {
                let Some(path) = location.resolve(self.source.cwd.as_deref()) else {
                    return Outcome::Retry(
                        "The pane’s working directory is unknown. You can still copy the location.".into(),
                    );
                };
                Outcome::Reveal(Location { path, coordinates: location.coordinates.clone() })
            }
            (PromptTarget::App(uri), Answer::OpenOnce | Answer::AlwaysOpen) if policy == CustomSchemes::AskFirst => {
                if answer == Answer::AlwaysOpen
                    && let Err(err) = remember(uri)
                {
                    return Outcome::Retry(format!("Couldn't save the trusted link: {err}"));
                }
                Outcome::Open(uri.clone())
            }
            _ => Outcome::Close,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProjectionRevision {
    view: LinkViewRevision,
    fraction: u32,
}

pub(crate) struct PendingTerminalLink {
    request: Request,
    checked_projection: Option<ProjectionRevision>,
    rows: Rows,
    pointer: Point<Pixels>,
    /// Which button the keys act on.
    selected: usize,
    navigated: bool,
    shown: Instant,
    /// The button the current press began on, and when.
    press: Option<(usize, Instant)>,
    error: Option<String>,
    focus: FocusHandle,
    prior_focus: Option<FocusHandle>,
    _keys: Subscription,
}

/// Whether a server script's returned action may run. A script never sets
/// which links may launch apps, whatever it asks for.
pub(super) fn script_may_run(action: &str) -> bool {
    action != CUSTOM_SCHEMES_ACTION
}

/// The gesture and policy the settings file holds now. A file that can't be
/// read allows no link to an app.
fn committed_policy() -> io::Result<(LinkHandling, CustomSchemes)> {
    Settings::read_committed().map(|s| (s.link_handling, s.custom_schemes))
}

/// The same actionable target lookup serves the click and prompt revalidation.
fn terminal_link(
    t: &ghostty_vt::Terminal,
    (x, y): (u16, u16),
    projection: Option<Projection>,
) -> Option<(Rows, String)> {
    match projection {
        Some(view) => view.under(t, x, y, CustomSchemes::AskFirst),
        None => links::under(t, x, y, CustomSchemes::AskFirst),
    }
}

// The display directory survives gaps in terminal activity. A relative
// file must use a process sample from the current connection instead.
fn source_directory(activity: &crate::activity::Activity, session: &str, block: &str) -> Option<String> {
    let terminal = activity.terminals.get(block).filter(|t| t.session == session)?;
    terminal.titles.process.as_ref()?.raw_cwd.clone()
}

impl Workspace {
    fn projection_revision(&self, source: &Source) -> Option<ProjectionRevision> {
        source.projection?;
        let term = self.terminals.get(&source.block)?;
        Some(ProjectionRevision { view: term.link_view_revision(), fraction: term.fraction_bits() })
    }

    fn projection_current(&self, source: &Source) -> bool {
        source
            .projection
            .is_none_or(|view| self.terminals.get(&source.block).and_then(|t| t.view_stamp()) == Some(view.stamp))
    }

    fn link_source(
        &self,
        block: &str,
        cell: (u16, u16),
        projection: Option<Projection>,
        relative: bool,
    ) -> Option<Source> {
        let shown = self.surface.painted.iter().any(|(b, _)| b == block) && self.terminals.contains(block);
        (shown && self.current_control(self.accepted_epoch()) && !self.is_switching() && self.switches.host.is_none())
            .then(|| Source {
                epoch: self.accepted_epoch(),
                incarnation: self.incarnation(),
                cwd: relative.then(|| source_directory(&self.activity, self.shown_id(), block)).flatten(),
                server: self.endpoint().to_owned(),
                session: self.shown_id().to_owned(),
                tab: self.stage_tab().and_then(|tab| tab.id()).map(str::to_owned),
                block: block.to_owned(),
                cell,
                projection,
                handling: self.settings.link_handling,
            })
    }

    fn prompt_target_at(&self, source: &Source) -> Option<PromptTarget> {
        let t = self.terminals.get(&source.block)?.pane.terminal()?;
        let (x, y) = source.cell;
        let (_, url) = terminal_link(t, (x, y), source.projection)?;
        PromptTarget::parse(&url)
    }

    fn consent_now(&self, request: &Request, projection_current: bool) -> Now {
        let source = &request.source;
        Now {
            source: projection_current
                .then(|| self.link_source(&source.block, source.cell, source.projection, request.target.relative()))
                .flatten(),
            target: projection_current.then(|| self.prompt_target_at(source)).flatten(),
            handling: self.settings.link_handling,
            policy: self.settings.custom_schemes,
        }
    }

    /// Acts on a link gesture at cell `at` of `block`. False when there is
    /// no link there that may open, so the click goes on as usual.
    pub(crate) fn activate_terminal_link(
        &mut self,
        block: &str,
        at: PanePoint,
        projection: Option<Projection>,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.stage_pointer_in(window) || !self.pointer_pane_current(block) {
            return false;
        }
        let main = self.surface.key.allows_stage_input();
        if main && self.pending_terminal_link.is_some() {
            return true;
        }
        let (Ok(x), Ok(y)) = (u16::try_from(at.x), u16::try_from(at.y)) else { return false };
        let Some((rows, url)) = self
            .terminals
            .get(block)
            .and_then(|t| t.pane.terminal())
            .and_then(|t| terminal_link(t, (x, y), projection))
        else {
            return false;
        };
        if let Some(location) = Location::parse(&url) {
            if !main || self.settings.link_handling == LinkHandling::Off {
                return false;
            }
            self.ask_terminal_link(
                block,
                (x, y),
                projection,
                PromptTarget::Source(location),
                rows,
                pointer,
                window,
                cx,
            );
            return true;
        }
        let Some(target) = links::classify_terminal(&url) else { return false };
        let policy = match &target {
            TerminalTarget::Direct(_) => self.settings.custom_schemes,
            // This window's copy may be stale; another process may have
            // turned links to apps off.
            TerminalTarget::Custom(_) => match committed_policy() {
                Ok((_, policy)) => policy,
                Err(_) => return false,
            },
        };
        let decision = links::terminal_decision(&target, self.settings.link_handling, policy, |uri| {
            TrustedLinks::load().is_ok_and(|trusted| trusted.contains(uri))
        });
        match (decision, &target) {
            (Decision::Direct, TerminalTarget::Direct(_)) => {
                let link = DirectLink { surface: self.surface.key, block: block.to_owned(), rows, url, pointer };
                if let Some(link) = self.try_open_terminal_forward(link, cx) {
                    link.handoff(self, None, cx);
                }
                return true;
            }
            (Decision::AllowedCustom, TerminalTarget::Custom(uri)) => {
                self.report_link_failure(links::open_terminal_custom(uri, cx), LINK_OPEN_FAILED, cx);
            }
            (Decision::Ask, TerminalTarget::Custom(uri)) => {
                // The approval dialog is owned by Main; don't open a link without it.
                if main {
                    self.ask_terminal_link(
                        block,
                        (x, y),
                        projection,
                        PromptTarget::App(uri.clone()),
                        rows,
                        pointer,
                        window,
                        cx,
                    );
                }
                return true;
            }
            _ => return false,
        }
        self.finish_terminal_link(block, rows, url, pointer);
        true
    }

    pub(super) fn report_link_failure(
        &self,
        handled: impl Future<Output = bool> + 'static,
        message: impl Into<SharedString>,
        cx: &Context<Self>,
    ) {
        let Some(window) = self.surface.window_handle.downcast::<Self>() else { return };
        let message = message.into();
        cx.spawn(async move |_, cx| {
            if !handled.await {
                let _ = window.update(cx, |ws, _, cx| {
                    ws.toast = Some(super::Toast { wrap: true, ..super::Toast::message(message, true) });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The flash over the link's text and the chip at the pointer that say a
    /// link was handed to the desktop. They don't say an app took it.
    fn finish_terminal_link(&mut self, block: &str, rows: Rows, url: String, at: Point<Pixels>) {
        let now = std::time::Instant::now();
        if self.surface.key.allows_stage_input() {
            self.chip = Some(super::Chip {
                at,
                start: now,
                icon: crate::icons::IconName::ArrowUpRight,
                text: format!("Opening {}", links::label(&url)).into(),
            });
        }
        self.surface.opened_link = Some(links::Hover { block: block.to_owned(), rows, url, since: now, site: None });
    }

    #[allow(clippy::too_many_arguments)]
    fn ask_terminal_link(
        &mut self,
        block: &str,
        cell: (u16, u16),
        projection: Option<Projection>,
        target: PromptTarget,
        rows: Rows,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One question at a time: the click is spent, and nothing queues.
        if window.has_active_prompt() || self.ssh_ask.is_some() || self.has_script_question_card() {
            return;
        }
        let Some(source) = self.link_source(block, cell, projection, target.relative()) else { return };
        if !self.projection_current(&source) {
            return;
        }
        let checked_projection = self.projection_revision(&source);
        self.consent_seq += 1;
        let focus = cx.focus_handle();
        let prior_focus = window.focused(cx);
        focus.focus(window, cx);
        // The workspace's default mouse-down focus runs after the terminal's
        // handler and would otherwise take focus straight back from the card.
        window.prevent_default();
        let key = self.surface.key;
        let owner = window.window_handle();
        let this = cx.entity().downgrade();
        // Interceptors run before key bindings, so Tab and the app's own
        // chords never reach the pane under the prompt either.
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle() != owner {
                return;
            }
            key.update(&this, cx, |ws, cx| {
                if ws.stage_input_in(window) {
                    ws.consent_key(&ev.keystroke, window, cx);
                }
            });
        });
        self.surface.hovered_link = None;
        self.surface.link_hover_key = None;
        self.pending_terminal_link = Some(PendingTerminalLink {
            request: Request { id: self.consent_seq, source, target },
            checked_projection,
            rows,
            pointer,
            selected: 0,
            navigated: false,
            shown: Instant::now(),
            press: None,
            error: None,
            focus,
            prior_focus,
            _keys: keys,
        });
        cx.notify();
    }

    fn consent_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_terminal_link.as_mut() else { return };
        cx.stop_propagation();
        window.prevent_default();
        let id = pending.request.id;
        match key.key.as_str() {
            "escape" => self.answer_terminal_link(id, Answer::Cancel, window, cx),
            "enter" | "space" => {
                let answer = pending.request.target.answers()[pending.selected];
                self.answer_terminal_link(id, answer, window, cx);
            }
            "tab" | "right" | "left" => {
                let back = key.key == "left" || (key.key == "tab" && key.modifiers.shift);
                let count = pending.request.target.answers().len();
                pending.selected = (pending.selected + if back { count - 1 } else { 1 }) % count;
                pending.navigated = true;
                cx.notify();
            }
            _ => {}
        }
    }

    /// Answers prompt `id`; an answer to a prompt that has since closed does
    /// nothing.
    fn answer_terminal_link(&mut self, id: u64, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.pending_terminal_link.as_ref().map(|p| p.request.clone()).filter(|r| r.id == id)
        else {
            return;
        };
        let now = self.consent_now(&request, self.projection_current(&request.source));
        let outcome = request.decide(answer, &now, committed_policy, |uri| TrustedLinks::remember(uri).map(|_| ()));
        match outcome {
            Outcome::Retry(error) => {
                if let Some(p) = self.pending_terminal_link.as_mut() {
                    p.error = Some(error);
                }
                cx.notify();
            }
            Outcome::Close => {
                self.close_terminal_link(window, cx);
            }
            Outcome::CopyLocation(text) => {
                self.close_terminal_link(window, cx);
                super::write_explicit_clipboard(text, cx);
                self.toast("Copied location", false);
            }
            Outcome::Reveal(location) => {
                self.close_terminal_link(window, cx);
                self.reveal_source(request.source.block, location, window, cx);
            }
            Outcome::Open(uri) => {
                let Some((rows, pointer)) = self.close_terminal_link(window, cx) else { return };
                self.report_link_failure(links::open_terminal_custom(&uri, cx), LINK_OPEN_FAILED, cx);
                self.finish_terminal_link(&request.source.block, rows, uri.as_str().to_owned(), pointer);
            }
        }
    }

    /// Closes the prompt and gives the keys back. Returns the link's rows and
    /// the pointer of the click, for the flash and chip of an approval.
    fn close_terminal_link(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(Rows, Point<Pixels>)> {
        let mut pending = self.pending_terminal_link.take()?;
        match pending.prior_focus.take() {
            Some(prior) => prior.focus(window, cx),
            None => self.surface.focus.focus(window, cx),
        }
        let kept = (std::mem::take(&mut pending.rows), pending.pointer);
        // A key answer runs inside the key interceptor this holds; drop it
        // once that has returned.
        cx.defer(move |_| drop(pending));
        cx.notify();
        Some(kept)
    }

    /// Closes the prompt once the click it answers no longer stands. Called
    /// from a frame, so output that moves the link closes it too.
    pub(crate) fn settle_terminal_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_terminal_link.as_ref() else { return };
        let request = &pending.request;
        let revision = self.projection_revision(&request.source);
        // Reuse the geometry check during idle paints. Approval still takes
        // a fresh stamp and resolves the target again.
        let cached = revision.is_some() && revision == pending.checked_projection;
        let now = self.consent_now(request, cached || self.projection_current(&request.source));
        if !request.stands(&now) {
            // Busy output can redraw the cell within a frame; say why the
            // prompt went rather than leave it to look like a glitch.
            let moved = now.source.as_ref() == Some(&request.source) && now.target.as_ref() != Some(&request.target);
            self.close_terminal_link(window, cx);
            if moved {
                self.toast("The link changed before you answered", false);
            }
        } else if let Some(pending) = self.pending_terminal_link.as_mut() {
            pending.checked_projection = revision;
        }
    }

    /// A value for Links That Open Apps from a key binding or a palette
    /// script, which may come from the server: Always Open opens the
    /// setting's own step for the user to choose instead. True when the
    /// caller must not run the command.
    pub(super) fn confirm_link_policy(
        &mut self,
        command: &Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Command::Setting(CUSTOM_SCHEMES_ACTION, Some(value)) = command else { return false };
        let Some(decl) = crate::setting_actions::find(CUSTOM_SCHEMES_ACTION) else { return false };
        let mut proposed = self.settings.clone();
        if decl.apply(&mut proposed, Some(value)).is_err() || proposed.custom_schemes != CustomSchemes::AlwaysOpen {
            return false;
        }
        self.open_setting_step(CUSTOM_SCHEMES_ACTION, window, cx);
        true
    }

    pub(crate) fn link_consent_overlay(
        &self,
        theme: &Theme,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pending = self.pending_terminal_link.as_ref()?;
        let id = pending.request.id;
        let shown = pending.shown;
        // No button is filled as the default: Enter acts on the ringed one,
        // which starts at Cancel.
        let button = |index: usize, element: &'static str, label: &'static str| {
            let answer = pending.request.target.answers()[index];
            let workspace = cx.weak_entity();
            div()
                .id(element)
                .role(Role::Button)
                .aria_label(label)
                .when(pending.navigated && pending.selected == index, |d| d.aria_active_descendant())
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                    if shown.elapsed() >= ARMING {
                        let _ = workspace.update(cx, |ws, cx| ws.answer_terminal_link(id, answer, window, cx));
                    }
                })
                .h(px(28.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .border_2()
                .border_color(if pending.selected == index { alpha(theme.accent, 0.9) } else { alpha(0x000000, 0.0) })
                .text_size(px(12.5))
                .cursor_pointer()
                .bg(alpha(theme.faint, 0.2))
                .text_color(color(theme.text))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, _, _, _| {
                        if let Some(p) = ws.pending_terminal_link.as_mut().filter(|p| p.request.id == id) {
                            p.press = Some((index, Instant::now()));
                        }
                    }),
                )
                .on_click(cx.listener(move |ws, _, window, cx| {
                    let press =
                        ws.pending_terminal_link.as_mut().filter(|p| p.request.id == id).and_then(|p| p.press.take());
                    if click_counts(shown, press, index) {
                        ws.answer_terminal_link(id, answer, window, cx);
                    }
                }))
        };
        let (title, detail, text, first, second) = match &pending.request.target {
            PromptTarget::App(uri) => (
                "Open link in another app?",
                "A program in this terminal printed this link. Opening it launches the app registered for it, which receives the whole link.".to_owned(),
                uri.as_str().to_owned(),
                ("link-consent-once", "Open Once"),
                ("link-consent-always", "Always Open"),
            ),
            PromptTarget::Source(location) => (
                "Source location",
                format!("Reveal the file in the browser on {}. You can review any download before it starts.", self.numbered_host_name()),
                location.text(),
                ("link-copy-location", "Copy Location"),
                ("link-reveal-file", "Reveal File"),
            ),
        };
        let card_w = px(520.0).min(viewport.width - px(48.0)).max(px(240.0));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(alpha(0x000000, 0.35))
                .occlude()
                .on_any_mouse_down(|_, window, _| window.prevent_default())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    crate::popover::card(theme, 1.0)
                        .id("link-consent")
                        .role(Role::Dialog)
                        .aria_label(title)
                        .aria_description(format!("{text} {detail}"))
                        .track_focus(&pending.focus)
                        .w(card_w)
                        .max_h(viewport.height - px(48.0))
                        .p(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(theme.text))
                                .child(title),
                        )
                        .child(div().text_size(px(12.5)).text_color(color(theme.muted)).child(detail))
                        .child(
                            div()
                                .id("link-consent-uri")
                                .flex_shrink_1()
                                .min_h(px(28.0))
                                .max_h(px(180.0))
                                .overflow_scroll()
                                .rounded(px(6.0))
                                .bg(alpha(theme.faint, 0.12))
                                .p(px(8.0))
                                .font_family(crate::stage::FONT_FAMILY)
                                .text_size(px(12.0))
                                .text_color(color(theme.text))
                                .child(text)
                                .map(crate::kinetic::untracked_both),
                        )
                        .children(pending.error.clone().map(|error| {
                            let ink = theme.legible(theme.danger, [theme.raised]);
                            div().text_size(px(12.0)).text_color(color(ink)).child(error)
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .justify_end()
                                .flex_wrap()
                                .gap(px(8.0))
                                .child(button(0, "link-consent-cancel", "Cancel"))
                                .child(button(1, first.0, first.1))
                                .child(button(2, second.0, second.1)),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::workspace::tests::{open_test_workspace, with_test_clipboard_workspace};

    #[::core::prelude::v1::test]
    fn a_late_link_failure_only_reaches_its_live_origin() {
        with_test_clipboard_workspace(
            module_path!(),
            "a_late_link_failure_only_reaches_its_live_origin",
            |origin, app| {
                let survivor = app.update(|cx| open_test_workspace(&origin.read(cx).unwrap().rt.clone(), cx));
                app.update(|cx| survivor.update(cx, |_, window, _| window.activate_window()).unwrap());
                for closed in [false, true] {
                    let (result, handled) = futures::channel::oneshot::channel();
                    app.update(|cx| {
                        origin
                            .update(cx, |ws, _, cx| {
                                ws.report_link_failure(
                                    async { handled.await.expect("fixture result") },
                                    LINK_OPEN_FAILED,
                                    cx,
                                );
                            })
                            .unwrap();
                    });
                    app.run_until_parked();
                    app.update(|cx| {
                        origin
                            .update(cx, |ws, window, _| {
                                assert!(ws.toast.is_none(), "no notice before the answer");
                                if closed {
                                    window.remove_window();
                                }
                            })
                            .unwrap();
                    });
                    result.send(false).unwrap();
                    app.run_until_parked();
                    app.update(|cx| {
                        if closed {
                            assert!(origin.read(cx).is_err());
                        } else {
                            origin
                                .update(cx, |ws, _, _| {
                                    let toast = ws.toast.take().expect("the origin should report the failure");
                                    assert!(toast.danger);
                                    assert_eq!(toast.text.as_ref(), LINK_OPEN_FAILED);
                                })
                                .unwrap();
                        }
                        assert!(survivor.read(cx).unwrap().toast.is_none());
                    });
                }
            },
        );
    }

    fn source() -> Source {
        Source {
            epoch: 3,
            incarnation: 1,
            cwd: Some("/work".into()),
            server: "unix:///lab/server.sock".into(),
            session: "s1".into(),
            tab: Some("w1".into()),
            block: "b1".into(),
            cell: (4, 2),
            projection: None,
            handling: LinkHandling::CtrlClick,
        }
    }

    fn request() -> Request {
        Request { id: 1, source: source(), target: PromptTarget::parse("rex-fixture://example.invalid/a").unwrap() }
    }

    fn now() -> Now {
        Now {
            source: Some(source()),
            target: PromptTarget::parse("rex-fixture://example.invalid/a"),
            handling: LinkHandling::CtrlClick,
            policy: CustomSchemes::AskFirst,
        }
    }

    fn ask_first() -> io::Result<(LinkHandling, CustomSchemes)> {
        Ok((LinkHandling::CtrlClick, CustomSchemes::AskFirst))
    }

    #[::core::prelude::v1::test]
    fn the_consent_lookup_never_returns_a_fragment() {
        let url = "x-app://example.test/a/long/path/for/a/fixture";
        let mut tty =
            ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 20, rows: 3, max_scrollback: 128 << 10 })
                .unwrap();
        tty.resize(20, 3, 8, 20).unwrap();
        tty.vt_write(format!("first\r\nsecond\r\n{url}").as_bytes());
        let mut term = crate::term::Term::new(rex_core::pane::Pane::for_terminal(tty).unwrap());
        assert_eq!(terminal_link(term.pane.terminal().unwrap(), (2, 0), None).unwrap().1, url);
        term.pane.scroll(-2);
        assert_eq!(terminal_link(term.pane.terminal().unwrap(), (2, 2), None), None);
        term.smooth_scroll(-0.5);
        let stamp = term.view_stamp().unwrap();
        assert!(stamp.fractional());
        let projection = Projection { stamp, advanced: false };
        assert_eq!(terminal_link(term.pane.terminal().unwrap(), (2, 2), Some(projection)), None);
    }

    #[::core::prelude::v1::test]
    fn open_once_opens_and_trusts_nothing_always_open_trusts_first() {
        let r = request();
        let PromptTarget::App(uri) = &r.target else { unreachable!() };
        let saved = Cell::new(0);
        let remember = |_: &CustomUri| {
            saved.set(saved.get() + 1);
            Ok(())
        };
        assert_eq!(r.decide(Answer::OpenOnce, &now(), ask_first, remember), Outcome::Open(uri.clone()));
        assert_eq!(saved.get(), 0);
        let remember = |uri: &CustomUri| {
            assert_eq!(uri.as_str(), "rex-fixture://example.invalid/a");
            saved.set(saved.get() + 1);
            Ok(())
        };
        assert_eq!(r.decide(Answer::AlwaysOpen, &now(), ask_first, remember), Outcome::Open(uri.clone()));
        assert_eq!(saved.get(), 1);
    }

    #[::core::prelude::v1::test]
    fn relative_sources_require_a_fresh_process_directory() {
        let mut activity = crate::activity::Activity::default();
        let sample = |cwd| serde_json::json!({"foreground":{"pid": 8, "name": "sh", "cwd":cwd}});
        let directory = |activity: &crate::activity::Activity| source_directory(activity, "s1", "b1");
        activity.apply_front("s1", "b1", &sample("/first"), 1);
        assert_eq!(directory(&activity).as_deref(), Some("/first"));
        assert_eq!(source_directory(&activity, "other", "b1"), None);
        activity.stale();
        assert_eq!(directory(&activity), None);
        activity.apply_front("s1", "b1", &sample("/second"), 2);
        assert_eq!(directory(&activity).as_deref(), Some("/second"));
        activity.rebase_titles();
        assert_eq!(directory(&activity), None);
        activity.apply_front("s1", "b1", &sample("/third"), 3);
        activity.apply_front("s1", "b1", &serde_json::json!({"foreground":{"pid":9,"name":"build"}}), 4);
        assert_eq!(directory(&activity), None);
        let target = PromptTarget::parse("src/main.rs:5").unwrap();
        let source = Source { cwd: directory(&activity), ..source() };
        let request = Request { id: 1, source: source.clone(), target: target.clone() };
        let current = Now { source: Some(source), target: Some(target), ..now() };
        let decide = |answer| request.decide(answer, &current, ask_first, |_| unreachable!());
        assert!(matches!(decide(Answer::Reveal), Outcome::Retry(_)));
        assert_eq!(decide(Answer::CopyLocation), Outcome::CopyLocation("src/main.rs:5".into()));
    }

    #[::core::prelude::v1::test]
    fn a_source_location_is_bound_to_its_pane_and_never_launches_an_app() {
        let target = PromptTarget::parse("src/worker.rs:42:7").unwrap();
        let request = Request { id: 2, source: source(), target: target.clone() };
        let mut current = Now { target: Some(target), policy: CustomSchemes::NeverOpen, ..now() };
        let decide = |answer, now: &Now| {
            request.decide(
                answer,
                now,
                || Ok((LinkHandling::CtrlClick, CustomSchemes::NeverOpen)),
                |_| panic!("never trust a file"),
            )
        };
        assert_eq!(decide(Answer::CopyLocation, &current), Outcome::CopyLocation("src/worker.rs:42:7".into()));
        assert!(
            matches!(decide(Answer::Reveal, &current), Outcome::Reveal(location) if location.path == "/work/src/worker.rs")
        );
        for choice in [Answer::Cancel, Answer::AlwaysOpen, Answer::OpenOnce] {
            assert_eq!(decide(choice, &current), Outcome::Close);
        }
        for changed in [
            Source { server: "unix:///other".into(), ..source() },
            Source { block: "b2".into(), ..source() },
            Source { epoch: 7, ..source() },
            Source { incarnation: 2, ..source() },
            Source { cwd: Some("/other".into()), ..source() },
        ] {
            current.source = Some(changed);
            assert_eq!(decide(Answer::Reveal, &current), Outcome::Close);
        }
        current.source = Some(source());
        current.target = PromptTarget::parse("src/worker.rs:42:8");
        assert_eq!(decide(Answer::CopyLocation, &current), Outcome::Close);
    }

    #[::core::prelude::v1::test]
    fn a_click_counts_only_once_armed_and_pressed_on_the_same_button() {
        let shown = Instant::now();
        let at = |ms: u64| shown + Duration::from_millis(ms);
        // The second click of a double-click on the link lands inside the window.
        for early in [0, 120, 499] {
            assert!(!click_counts(shown, Some((2, at(early))), 2), "{early} ms");
        }
        assert!(click_counts(shown, Some((2, at(500))), 2));
        assert!(click_counts(shown, Some((1, at(900))), 1));
        // A press that began before the prompt appeared was never recorded.
        assert!(!click_counts(shown, None, 2));
        // Pressed on one button, released on another.
        assert!(!click_counts(shown, Some((1, at(900))), 2));
    }

    #[::core::prelude::v1::test]
    fn cancel_reads_and_saves_nothing() {
        let unread = || -> io::Result<_> { panic!("settings read") };
        let unsaved = |_: &CustomUri| -> io::Result<()> { panic!("trust saved") };
        assert_eq!(request().decide(Answer::Cancel, &now(), unread, unsaved), Outcome::Close);
    }

    #[::core::prelude::v1::test]
    fn a_failed_save_keeps_the_prompt_and_opens_nothing() {
        let failed = |_: &CustomUri| Err(io::Error::other("disk full"));
        let Outcome::Retry(error) = request().decide(Answer::AlwaysOpen, &now(), ask_first, failed) else {
            panic!("a failed save opened the link");
        };
        assert!(error.contains("disk full"), "{error}");
    }

    #[::core::prelude::v1::test]
    fn a_click_that_no_longer_stands_closes_without_side_effects() {
        let unsaved = |_: &CustomUri| -> io::Result<()> { panic!("trust saved") };
        let moved = |edit: fn(&mut Now)| {
            let mut n = now();
            edit(&mut n);
            n
        };
        let stale = [
            moved(|n| n.source = None),
            moved(|n| n.source.as_mut().unwrap().epoch = 4),
            moved(|n| n.source.as_mut().unwrap().server = "unix:///other.sock".into()),
            moved(|n| n.source.as_mut().unwrap().session = "s2".into()),
            moved(|n| n.source.as_mut().unwrap().tab = Some("w2".into())),
            moved(|n| n.source.as_mut().unwrap().block = "b2".into()),
            moved(|n| n.target = None),
            moved(|n| n.target = PromptTarget::parse("rex-fixture://example.invalid/b")),
            moved(|n| n.handling = LinkHandling::Off),
            moved(|n| n.handling = LinkHandling::Click),
            moved(|n| n.policy = CustomSchemes::NeverOpen),
            moved(|n| n.policy = CustomSchemes::AlwaysOpen),
        ];
        for n in &stale {
            for answer in [Answer::OpenOnce, Answer::AlwaysOpen] {
                assert_eq!(request().decide(answer, n, ask_first, unsaved), Outcome::Close);
            }
        }
    }

    /// Another process turned clicks off, or links to apps to Never Open,
    /// or the file can't be read: this window's copy doesn't know yet.
    #[::core::prelude::v1::test]
    fn the_settings_file_decides_over_a_stale_window() {
        let unsaved = |_: &CustomUri| -> io::Result<()> { panic!("trust saved") };
        let committed = [
            Some((LinkHandling::Off, CustomSchemes::AskFirst)),
            Some((LinkHandling::Click, CustomSchemes::AskFirst)),
            Some((LinkHandling::CtrlClick, CustomSchemes::NeverOpen)),
            Some((LinkHandling::CtrlClick, CustomSchemes::AlwaysOpen)),
            None,
        ];
        for file in committed {
            let read = || file.ok_or_else(|| io::Error::other("unreadable"));
            for answer in [Answer::OpenOnce, Answer::AlwaysOpen] {
                assert_eq!(request().decide(answer, &now(), read, unsaved), Outcome::Close);
            }
        }
    }

    #[::core::prelude::v1::test]
    fn the_action_is_local_and_offers_the_three_policies() {
        let decl = crate::setting_actions::find(CUSTOM_SCHEMES_ACTION).unwrap();
        assert_eq!(decl.title, "Links That Open Apps");
        assert_eq!(
            decl.schema()["properties"]["value"]["enum"],
            serde_json::json!(["ask", "always", "never", "ask_first", "always_open", "never_open"])
        );
        let rows = decl.rows(&crate::keybind::Keymap::default(), &Settings::default());
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Change Links That Open Apps"]);
        let values = decl.values(&Settings::default());
        let titles: Vec<_> = values.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Ask First", "Always Open", "Never Open"]);
        let entry = crate::commands::entries().iter().find(|e| e.name == Some(CUSTOM_SCHEMES_ACTION)).unwrap();
        assert!(matches!(entry.scope, crate::commands::Scope::Refused(_)));
        assert!(!script_may_run(CUSTOM_SCHEMES_ACTION));
        assert!(script_may_run("client.setting.terminal.links.handling"));
        assert!(script_may_run("pane.split"));
    }

    #[::core::prelude::v1::test]
    fn only_always_open_from_a_binding_needs_the_local_step() {
        let actions = crate::actions::ClientActions::new();
        let command = |value: &str| actions.command(CUSTOM_SCHEMES_ACTION, Some(&serde_json::json!({"value": value})));
        assert_eq!(
            command("always"),
            Some(Command::Setting(CUSTOM_SCHEMES_ACTION, Some(serde_json::json!("always_open"))))
        );
        let decl = crate::setting_actions::find(CUSTOM_SCHEMES_ACTION).unwrap();
        for (value, policy) in [
            ("ask_first", CustomSchemes::AskFirst),
            ("always_open", CustomSchemes::AlwaysOpen),
            ("never_open", CustomSchemes::NeverOpen),
        ] {
            let mut s = Settings::default();
            decl.apply(&mut s, Some(&serde_json::json!(value))).unwrap();
            assert_eq!(s.custom_schemes, policy);
        }
        assert!(decl.apply(&mut Settings::default(), Some(&serde_json::json!("open"))).is_err());
    }

    #[::core::prelude::v1::test]
    fn a_failed_answer_reads_on_the_card() {
        use crate::{
            marks::test_tones::{ToneProbe, faint_tones},
            workspace::tests::{test_workspace_child, test_workspace_root},
        };
        if !test_workspace_child(module_path!(), "a_failed_answer_reads_on_the_card", |_, _| {}) {
            return;
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        for theme in [false, true].map(faint_tones) {
            let mut probe = ToneProbe::new();
            let window = probe.open([600.0, 400.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
            let workspace = window.update(&mut probe.app, |_, _, cx| cx.entity()).unwrap();
            let ground = theme.chrome;
            let seen = probe.swatches(ground, move |_, cx| {
                let card = workspace.update(cx, |ws, cx| {
                    ws.pending_terminal_link = Some(PendingTerminalLink {
                        request: request(),
                        checked_projection: None,
                        rows: Rows::default(),
                        pointer: Point::default(),
                        selected: 0,
                        navigated: false,
                        shown: Instant::now(),
                        press: None,
                        error: Some("Lab save failed".into()),
                        focus: cx.focus_handle(),
                        prior_focus: None,
                        _keys: cx.intercept_keystrokes(|_, _, _| {}),
                    });
                    ws.link_consent_overlay(&theme, size(px(600.0), px(400.0)), cx).unwrap()
                });
                vec![div().relative().w(px(600.0)).h(px(400.0)).child(card).into_any_element()]
            });
            assert!(seen >= "Labsavefailed".len(), "{seen}");
        }
    }
}
