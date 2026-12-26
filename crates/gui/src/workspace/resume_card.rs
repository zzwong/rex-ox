use std::{future::pending, pin::pin, time::Duration};

use gpui_kit::{prelude::*, *};
use rex_core::program_resume::{Arguments, CommandKind, Details, Inspection, Record, Refusal, Source, State};
use tokio::sync::watch;

use crate::{
    theme::{Theme, alpha, color},
    tooltip,
};

use super::{FocusView, Workspace};

pub(crate) const LABEL: &str = "Show Program Resume";
const CAPTION: &str = "The server decides whether to restart a program. This app shows what the server reported.";
const ARGUMENTS: &str = "Show Arguments";
const ROW_H: f32 = 19.0;

#[derive(Clone, PartialEq, Eq)]
struct Target {
    host: String,
    generation: u64,
    session: String,
    tab: String,
    block: String,
}

pub(super) struct PendingResumeFocus {
    target: Target,
    reached: bool,
    _task: Task<()>,
}

#[derive(Clone, PartialEq, Eq)]
struct Ticket {
    target: Target,
    update: Option<u64>,
    id: u64,
}

impl Ticket {
    fn matches(&self, reply: &Self, target: Option<&Target>, update: Option<u64>) -> bool {
        self == reply && target == Some(&self.target) && update == self.update
    }
}

#[derive(Default)]
enum Lookup {
    #[default]
    None,
    Pending,
    Unavailable,
    Ready(Details),
}

/// A card's claim on one block's details: the request it waits for, what it
/// may show, and whether the workspace has moved past it.
struct Claim {
    ticket: Ticket,
    lookup: Lookup,
    revealed: bool,
    retired: bool,
}

impl Claim {
    /// Drops the details now rather than when the card is dropped.
    fn discard(&mut self) {
        self.lookup = Lookup::None;
        self.revealed = false;
    }

    /// Retires the claim once the view has moved, so a reply that arrives
    /// afterwards shows nothing.
    fn retire_if_moved(&mut self, target: Option<&Target>) {
        if target != Some(&self.ticket.target) {
            self.retired = true;
            self.discard();
        }
    }

    /// Whether the result of `ticket` still belongs to what the card shows.
    /// `current` is whether the block's open inspection survived the events
    /// seen since it started.
    fn accepts(&self, ticket: &Ticket, target: Option<&Target>, update: Option<u64>, current: bool) -> bool {
        !self.retired
            && current
            && matches!(self.lookup, Lookup::Pending)
            && self.ticket.matches(ticket, target, update)
    }

    /// A newer report, a clear or a disconnect revokes the details held here,
    /// even one that leaves the projection's rows as they were.
    fn observe(&mut self, update: Option<u64>, current: bool) {
        if !current || update != self.ticket.update {
            self.discard();
        }
    }

    fn can_reveal(&self) -> bool {
        !self.retired && matches!(&self.lookup, Lookup::Ready(details) if !details.arguments.is_empty())
    }

    fn revealed_details(&self) -> Option<&Details> {
        match &self.lookup {
            Lookup::Ready(details) if self.revealed && !self.retired => Some(details),
            _ => None,
        }
    }

    /// The rows to show: the reply's command-free fields once it has arrived
    /// and decoded, and the event projection's while it is out or when it
    /// failed. The projection starts empty after every connect, so its rows
    /// can't be trusted to describe the command the reply holds arguments
    /// for.
    fn rows(&self, state: &State) -> Vec<Row> {
        match &self.lookup {
            Lookup::Ready(details) => reply_rows(details),
            _ => rows(state),
        }
    }
}

pub(super) struct Card {
    claim: Claim,
    inspection: Inspection,
    focus: FocusHandle,
    prior_focus: Option<FocusHandle>,
    reveal_focus: FocusHandle,
    arguments_scroll: ScrollHandle,
    reply: Option<tokio::task::AbortHandle>,
    _task: Task<()>,
}

impl Drop for Card {
    fn drop(&mut self) {
        self.discard_details();
    }
}

impl Card {
    fn discard_details(&mut self) {
        if let Some(reply) = self.reply.take() {
            reply.abort();
        }
        self.claim.discard();
    }

    fn observe(&mut self, update: Option<u64>) {
        let current = self.inspection.is_current();
        self.claim.observe(update, current);
    }

    fn can_reveal(&self) -> bool {
        self.inspection.is_current() && self.claim.can_reveal()
    }
}

/// A command-free row. A placeholder has no source or verdict.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    name: String,
    source: Option<&'static str>,
    chosen: bool,
    trust: Option<&'static str>,
    refusal: Option<&'static str>,
    recorded_at: Option<String>,
}

impl Row {
    fn placeholder(name: &str) -> Self {
        Self { name: name.into(), source: None, chosen: false, trust: None, refusal: None, recorded_at: None }
    }

    fn facts(&self) -> String {
        let mut text = [self.source, self.chosen.then_some("Chosen"), self.trust]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        if let Some(refusal) = self.refusal {
            text.push_str(" — ");
            text.push_str(refusal);
        }
        text
    }

    fn lines(&self) -> usize {
        1 + usize::from(self.trust.is_some()) + usize::from(self.recorded_at.is_some())
    }
}

fn name(program: Option<&str>) -> &str {
    program.unwrap_or("Unnamed program")
}

fn record_row(record: &Record) -> Row {
    Row {
        name: name(record.program.as_deref()).to_owned(),
        source: Some(match record.source {
            Source::Detected => "Detected",
            Source::Reported => "Reported",
            Source::NotSupplied => "Source not supplied",
            Source::Other => "Source unavailable",
        }),
        chosen: record.chosen,
        trust: Some(if record.trusted { "Trusted" } else { "Not trusted" }),
        refusal: (!record.trusted).then_some(match record.refusal {
            Some(Refusal::ExtraArgument) => "Extra argument",
            Some(Refusal::WordExcepted) => "Excluded word",
            Some(Refusal::FlagsDiffer) => "Flags differ",
            Some(Refusal::FlagNotListed) => "Flag not listed",
            Some(Refusal::NoRule) => "No rule",
            Some(Refusal::Wrapped) => "Wrapped command",
            Some(Refusal::ProgramDiffers) => "Program differs",
            Some(Refusal::FlagValue) => "Flag value differs",
            Some(Refusal::DirNotAllowed) => "Folder not allowed",
            Some(Refusal::LaunchUnreadable) => "Launch command unavailable",
            Some(Refusal::ConfigIncomplete) => "Rule is incomplete",
            None | Some(Refusal::Other) => "Reason unavailable",
        }),
        recorded_at: record.reported_at.as_deref().and_then(crate::activity::parse_rfc3339).map(recorded_ago),
    }
}

/// How long ago the server says the record was made, as the Activity list
/// counts it. A server clock ahead of this one reads as just now.
fn recorded_ago(at: std::time::SystemTime) -> String {
    match crate::activity::elapsed(Some(at), std::time::SystemTime::now()).as_str() {
        "now" => "Recorded just now".to_owned(),
        ago => format!("Recorded {ago} ago"),
    }
}

fn rows(state: &State) -> Vec<Row> {
    match state {
        State::Unsupported => vec![Row::placeholder("This server doesn't report Program Resume")],
        State::Unknown => vec![Row::placeholder("No report from this pane yet")],
        State::Empty { .. } => vec![Row::placeholder("Nothing to resume")],
        State::Present { records, .. } => records.iter().map(record_row).collect(),
    }
}

fn reply_rows(details: &Details) -> Vec<Row> {
    if details.records.is_empty() {
        return vec![Row::placeholder("Nothing to resume")];
    }
    details.records.iter().map(record_row).collect()
}

/// An argument as the card shows it, and whether it stands for nothing. An
/// empty argument would otherwise leave a gap that reads as a missing line.
fn argument_text(line: &str) -> (SharedString, bool) {
    match line.is_empty() {
        true => ("\"\"".into(), true),
        false => (line.to_owned().into(), false),
    }
}

fn group_label(details: &Details, args: &Arguments) -> String {
    let record = details.records.get(args.record);
    let kind = match args.kind {
        CommandKind::Assembled
            if !record.is_some_and(|r| r.trusted)
                && !details.arguments.iter().any(|a| a.record == args.record && a.kind == CommandKind::Reported) =>
        {
            // A refusal can carry the report as-is, not a command the server assembled to run.
            "Recorded arguments"
        }
        CommandKind::Assembled => "Assembled arguments",
        CommandKind::Reported => "Reported arguments",
    };
    if details.records.len() > 1 {
        let program = name(record.and_then(|r| r.program.as_deref()));
        format!("{program} · {kind}")
    } else {
        kind.to_owned()
    }
}

async fn wait_for_resume_focus(mut focus: watch::Receiver<Option<FocusView>>, mut view: watch::Receiver<u64>) -> bool {
    if focus.borrow().is_none() {
        let _ = focus.changed().await;
    }
    let Some(FocusView::Confirmed(revision)) = *focus.borrow() else { return false };
    view.wait_for(|&seen| seen >= revision).await.is_ok()
}

impl Workspace {
    fn resume_target(&self) -> Option<Target> {
        self.resume_target_for(self.main_focused_block()?)
    }

    fn resume_target_for(&self, block: &str) -> Option<Target> {
        let generation = self.accepted_epoch();
        if !self.surface.key.allows_stage_input()
            || !self.surface.window_active
            || !self.current_control(generation)
            || self.is_switching()
            || self.switches.host.is_some()
            || self.was_destroyed()
        {
            return None;
        }
        let tab = self.stage_tab()?;
        if self.terminals.is_suppressed(block)
            || !tab.blocks().any(|b| b.id() == Some(block) && rex_core::session::is_terminal(b.raw()))
        {
            return None;
        }
        Some(Target {
            host: self.endpoint().to_owned(),
            generation,
            session: self.shown_id().to_owned(),
            tab: tab.id()?.to_owned(),
            block: block.to_owned(),
        })
    }

    pub(crate) fn resume_menu_ready(&self, block: &str) -> bool {
        self.resume_target_for(block).is_some()
    }

    pub(crate) fn open_resume_from_menu(&mut self, block: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.resume_target_for(block) else { return };
        if self.main_focused_block() == Some(block) && !self.should_focus_pane(block) {
            self.open_resume_card(window, cx);
            return;
        }
        let reached = self.resume_target().as_ref() == Some(&target);
        let pending_target = target.clone();
        self.focus_pane(block, cx);
        let Some(focus) = self.pending_pane_focus().filter(|f| f.block.as_deref() == Some(block)) else { return };
        let (focus, view) = (focus.revision.clone(), self.view_progress());
        let (navigation, incarnation) = (self.navigation, self.incarnation());
        let key = self.surface.key;
        // Don't request records until both the focus reply and the shown view agree.
        let task = cx.spawn_in(window, async move |this, cx| {
            let deadline = cx.background_executor().timer(Duration::from_secs(20));
            let confirmed = matches!(
                futures::future::select(pin!(wait_for_resume_focus(focus, view)), pin!(deadline)).await,
                futures::future::Either::Left((true, _))
            );
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.with_surface_in(key, window, |ws, window| {
                    ws.cancel_resume_focus();
                    if confirmed
                        && ws.current_navigation(navigation, target.generation)
                        && ws.incarnation() == incarnation
                        && ws.surface.focus.is_focused(window)
                        && ws.resume_target().as_ref() == Some(&target)
                        && !ws.announced_after(&target.session, ws.view_floor())
                    {
                        ws.open_resume_card(window, cx);
                    }
                });
            });
        });
        self.pending_resume_focus = Some(PendingResumeFocus { target: pending_target, reached, _task: task });
    }

    pub(super) fn note_pending_resume_view(&mut self) {
        if self.pending_resume_focus.is_none() {
            return;
        }
        let target = self.resume_target();
        if let Some(pending) = &mut self.pending_resume_focus {
            if target.as_ref() == Some(&pending.target) {
                pending.reached = true;
            } else if pending.reached {
                // Do not revive an old menu choice if a later view returns to this pane.
                self.cancel_resume_focus();
            }
        }
    }

    pub(crate) fn cancel_resume_focus(&mut self) {
        self.pending_resume_focus = None;
    }

    pub(crate) fn resume_focus_escape(&mut self) -> bool {
        self.pending_resume_focus
            .take()
            .is_some_and(|pending| self.main_focused_block() == Some(pending.target.block.as_str()))
    }

    pub(super) fn open_resume_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_palette_focus_change(window, cx, Self::activate_resume_card);
    }

    fn activate_resume_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.resume_target() else { return };
        if self.surface.target.as_ref().is_some_and(|block| block != &target.block) {
            return;
        }
        self.cancel_tiled_drag();
        self.close_resume_card(window, cx);
        if self.surface.find.is_some() {
            self.close_find(window, cx);
        }
        let ctl = self.installed_control().unwrap();
        let model = ctl.program_resume();
        let mut updates = model.updates();
        let inspection = model.inspect(&target.session, &target.block);
        let update = inspection.update;
        let reply = ctl.request_program_resume(target.generation, &target.session, &target.block);
        let lookup = if reply.is_some() {
            Lookup::Pending
        } else if ctl.program_resume_details_refused(target.generation) {
            Lookup::Unavailable
        } else {
            Lookup::None
        };
        self.resume_request_id += 1;
        let ticket = Ticket { target, update, id: self.resume_request_id };
        let requested = ticket.clone();
        let reply = reply.map(|reply| self.rt.spawn(reply));
        let abort = reply.as_ref().map(tokio::task::JoinHandle::abort_handle);
        let key = self.surface.key;
        let task = cx.spawn(async move |this, cx| {
            let reply = async move {
                match reply {
                    Some(reply) => reply.await.ok().flatten(),
                    None => pending().await,
                }
            };
            tokio::pin!(reply);
            let mut waiting = true;
            loop {
                tokio::select! {
                    result = &mut reply, if waiting => {
                        waiting = false;
                        if key.update(&this, cx, |ws, cx| ws.finish_resume_lookup(&requested, result, cx)).is_none() {
                            break;
                        }
                    }
                    result = updates.changed() => {
                        if result.is_err() || key.update(&this, cx, |ws, cx| {
                            ws.refresh_resume_details();
                            cx.notify();
                        }).is_none() {
                            break;
                        }
                    }
                }
            }
        });
        let prior_focus = window.focused(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.resume_card = Some(Card {
            claim: Claim { ticket, lookup, revealed: false, retired: false },
            inspection,
            focus,
            prior_focus,
            reveal_focus: cx.focus_handle(),
            arguments_scroll: ScrollHandle::new(),
            reply: abort,
            _task: task,
        });
        cx.notify();
    }

    fn finish_resume_lookup(&mut self, ticket: &Ticket, result: Option<Details>, cx: &mut Context<Self>) {
        let target = self.resume_target();
        let update = self
            .installed_control()
            .and_then(|ctl| ctl.program_resume().observation(&ticket.target.session, &ticket.target.block).1);
        let Some(card) = self.resume_card.as_mut() else { return };
        let current = card.inspection.is_current();
        if card.claim.accepts(ticket, target.as_ref(), update, current) {
            card.reply = None;
            card.claim.lookup = result.map_or(Lookup::Unavailable, Lookup::Ready);
        }
        cx.notify();
    }

    /// Retire the payload immediately, even when a view change has no Window
    /// with which to return focus. Rendering removes the retired surface.
    pub(super) fn retire_resume_if_moved(&mut self) {
        if self.resume_card.is_none() {
            return;
        }
        let target = self.resume_target();
        if let Some(card) = &mut self.resume_card {
            card.claim.retire_if_moved(target.as_ref());
        }
    }

    pub(crate) fn resume_card_for(&self, block: &str) -> bool {
        self.resume_card.as_ref().is_some_and(|card| !card.claim.retired && card.claim.ticket.target.block == block)
    }

    pub(crate) fn close_resume_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_resume_focus();
        if let Some(card) = self.resume_card.take() {
            if card.focus.is_focused(window) || card.reveal_focus.is_focused(window) {
                card.prior_focus.as_ref().unwrap_or(&self.surface.focus).focus(window, cx);
            }
            cx.notify();
        }
    }

    fn refresh_resume_details(&mut self) {
        self.retire_resume_if_moved();
        let observed = self.resume_card.as_ref().zip(self.installed_control()).map(|(card, ctl)| {
            let target = &card.claim.ticket.target;
            ctl.program_resume().observation(&target.session, &target.block).1
        });
        if let (Some(card), Some(update)) = (&mut self.resume_card, observed) {
            card.observe(update);
        }
    }

    fn reveal_resume_arguments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An event can arrive between painting and the click.
        self.refresh_resume_details();
        let Some(card) = self.resume_card.as_mut() else { return };
        if card.can_reveal() {
            card.claim.revealed = true;
            card.focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn resume_card_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(card) = &self.resume_card else { return false };
        // With two focus stops, stepping forward and back visit the same pair.
        if card.can_reveal() && !card.claim.revealed {
            if card.reveal_focus.is_focused(window) {
                card.focus.focus(window, cx);
            } else {
                card.reveal_focus.focus(window, cx);
            }
        }
        true
    }

    fn resume_card_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = &self.resume_card else { return };
        match event.keystroke.key.as_str() {
            "escape" => self.close_resume_card(window, cx),
            "enter" | "space" if card.reveal_focus.is_focused(window) => self.reveal_resume_arguments(window, cx),
            key if card.claim.revealed => {
                let scroll = &card.arguments_scroll;
                let max = scroll.max_offset();
                let at = scroll.offset();
                let to = match key {
                    "left" => at + point(px(48.0), px(0.0)),
                    "right" => at - point(px(48.0), px(0.0)),
                    "up" => at + point(px(0.0), px(ROW_H)),
                    "down" => at - point(px(0.0), px(ROW_H)),
                    "pageup" => at + point(px(0.0), px(ROW_H * 7.0)),
                    "pagedown" => at - point(px(0.0), px(ROW_H * 7.0)),
                    _ => at,
                };
                scroll.set_offset(point(to.x.clamp(-max.x, px(0.0)), to.y.clamp(-max.y, px(0.0))));
                cx.notify();
            }
            _ => {}
        }
        cx.stop_propagation();
    }

    pub(crate) fn resume_card_overlay(
        &mut self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.retire_resume_if_moved();
        let card = self.resume_card.as_ref()?;
        if card.claim.retired || !card.focus.is_focused(window) && !card.reveal_focus.is_focused(window) {
            self.close_resume_card(window, cx);
            return None;
        }
        let block = &card.claim.ticket.target.block;
        let mut pane = self.surface.placement.float_of(block).map_or_else(
            || self.painted_bounds(block).unwrap_or(self.surface.stage_area),
            |f| crate::stage::float_drawn_bounds(f, &self.surface.painted, Point::default()),
        );
        pane.origin -= frame_origin;
        let (state, update) = self.installed_control()?.program_resume().observation(self.shown_id(), block);
        let card = self.resume_card.as_mut()?;
        card.observe(update);
        if card.reveal_focus.is_focused(window) && !card.can_reveal() {
            card.focus.focus(window, cx);
        }
        let rows = card.claim.rows(&state);
        let mut description = rows
            .iter()
            .map(|row| {
                let facts = row.facts();
                [Some(row.name.as_str()), (!facts.is_empty()).then_some(facts.as_str()), row.recorded_at.as_deref()]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .collect::<Vec<_>>()
            .join(". ");
        description.push_str(". ");
        description.push_str(CAPTION);
        #[cfg(test)]
        tests::record_rendered_text(&description);
        let status = match card.claim.lookup {
            Lookup::Pending => Some("Loading details…"),
            Lookup::Unavailable => Some("Details unavailable"),
            _ => None,
        };
        let mut extra_h = if status.is_some() { ROW_H } else { 0.0 };
        let mut extra = None;
        if card.can_reveal() {
            if let Some(details) = card.claim.revealed_details() {
                let groups = details.arguments.iter().enumerate().map(|(i, args)| {
                    let label = group_label(details, args);
                    #[cfg(test)]
                    tests::record_rendered_text(&label);
                    let lines = args.lines.iter().enumerate().map(|(j, line)| {
                        let (text, empty) = argument_text(line);
                        #[cfg(test)]
                        tests::record_rendered_text(text.as_ref());
                        div()
                            .id(("program-resume-argument", j))
                            .role(Role::Label)
                            .when(empty, |d| d.aria_label("Empty argument"))
                            .aria_value(text.clone())
                            .when(empty, |d| d.text_color(color(theme.muted)))
                            .h(px(ROW_H))
                            .whitespace_nowrap()
                            .child(text)
                    });
                    div()
                        .id(("program-resume-argument-group", i))
                        .role(Role::Group)
                        .aria_label(label.clone())
                        .flex()
                        .flex_col()
                        .child(div().h(px(ROW_H)).text_color(color(theme.muted)).child(label))
                        .children(lines)
                });
                let count: usize = details.arguments.iter().map(|args| args.lines.len() + 1).sum();
                extra_h = ROW_H * (count.min(10) as f32) + 8.0;
                extra = Some(
                    div()
                        .id("program-resume-arguments")
                        .flex()
                        .flex_col()
                        .pt(px(4.0))
                        .border_t_1()
                        .border_color(alpha(theme.faint, 0.45))
                        .overflow_scroll()
                        .track_scroll(&card.arguments_scroll)
                        .max_h(px(extra_h))
                        .child(div().flex().flex_col().self_start().flex_shrink_0().children(groups))
                        .map(|d| crate::kinetic::both(d, &card.arguments_scroll))
                        .into_any_element(),
                );
            } else {
                #[cfg(test)]
                tests::record_rendered_text(ARGUMENTS);
                extra_h = 28.0;
                extra = Some(
                    crate::bounds::watching(
                        div()
                            .id("program-resume-reveal")
                            .role(Role::Button)
                            .aria_label(ARGUMENTS)
                            .track_focus(&card.reveal_focus)
                            .w_auto()
                            .self_start()
                            .flex_shrink_0()
                            .h(px(24.0))
                            .px(px(7.0))
                            .mt(px(4.0))
                            .flex()
                            .items_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(color(theme.chrome))
                            .hover(|s| s.bg(alpha(theme.accent, 0.18)))
                            .when(card.reveal_focus.is_focused(window), |d| {
                                d.border_1().border_color(color(theme.accent))
                            })
                            .child(ARGUMENTS)
                            .on_click(cx.listener(|ws, _, window, cx| ws.reveal_resume_arguments(window, cx))),
                        "program-resume-reveal",
                    )
                    .into_any_element(),
                );
            }
        }
        let w = viewport.width.min(px(472.0));
        let row_lines: usize = rows.iter().map(Row::lines).sum();
        let h = viewport.height.min(px(row_lines as f32 * ROW_H + 52.0 + extra_h));
        let header = crate::header::bar(pane);
        let stage = Bounds { origin: Point::default(), size: viewport };
        let pos = tooltip::place(header, size(w, h), stage, tooltip::Side::Below).origin;
        let visible_rows = rows.into_iter().map(|row| {
            let facts = row.facts();
            let muted = |text: String| div().h(px(ROW_H)).truncate().text_color(color(theme.muted)).child(text);
            div()
                .flex_shrink_0()
                .child(div().h(px(ROW_H)).truncate().child(row.name))
                .children((!facts.is_empty()).then(|| muted(facts)))
                .children(row.recorded_at.map(muted))
        });
        Some(
            crate::bounds::watching(
                tooltip::list_surface(pos, size(w, h), 1.0, theme)
                    .id("program-resume-card")
                    .when(matches!(state, State::Unsupported), |d| {
                        crate::bounds::watching(d, "program-resume-unsupported")
                    })
                    .role(Role::Dialog)
                    .aria_label("Program Resume")
                    .aria_description(description)
                    .track_focus(&card.focus)
                    .occlude()
                    .text_size(px(12.0))
                    .on_mouse_down_out(cx.listener(|ws, _, window, cx| ws.close_resume_card(window, cx)))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(Self::resume_card_key))
                    .child(
                        div()
                            .id("program-resume-content")
                            .overflow_y_scroll()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .children(visible_rows)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .line_height(px(15.0))
                                    .text_color(color(theme.muted))
                                    .child(CAPTION),
                            )
                            .children(status.map(|status| {
                                div()
                                    .id("program-resume-status")
                                    .role(Role::Status)
                                    .aria_label(status)
                                    .text_color(color(theme.muted))
                                    .h(px(ROW_H))
                                    .flex_shrink_0()
                                    .child(status)
                            }))
                            .children(extra)
                            .map(crate::kinetic::untracked),
                    ),
                "program-resume-card",
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests;
