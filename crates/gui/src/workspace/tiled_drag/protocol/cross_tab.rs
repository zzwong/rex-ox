use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use rex_core::session::create::{Direction, MalformedCreateReply, Side};

use super::{super::presentation::only_block, *};

const HORIZONTAL: &str = "horizontal";
const AFTER: &str = "after";
const TERMINAL_MISSING: &str = "This Rex server doesn't offer terminal panes.";
/// Covers one unanswered request and one unanswered recovery read, at 15 seconds each.
const INPUT_PAUSE_LIMIT: Duration = Duration::from_secs(30);

async fn check_shell_creator(ctl: &Control, connection: u64) -> Result<()> {
    let creators = ctl
        .call_on_connection(connection, "block_creator.list", json!({}))
        .await
        .context("checking the terminal creator")?;
    if !lists_flavor(&creators, session::SHELL_FLAVOR) {
        return Err(anyhow!(TERMINAL_MISSING));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Placement {
    Beside { anchor: String, direction: &'static str, side: &'static str },
    Wrap { root: String },
    NewTab,
}

impl Placement {
    pub(super) fn on_tab(view: SessionView<'_>, window: &str) -> Option<Self> {
        let window = view.window(window)?;
        let layout = &tiled_layer(window)?["layout"];
        if let Some(anchor) = layout["block_id"].as_str().filter(|id| tiled_contains(window, id)) {
            Some(Self::Beside { anchor: anchor.to_owned(), direction: HORIZONTAL, side: AFTER })
        } else {
            let root = nonempty(&layout["split"]["split_id"])?;
            Some(Self::Wrap { root: root.to_owned() })
        }
    }

    pub(super) fn anchor_block(&self) -> Option<&str> {
        match self {
            Self::Beside { anchor, .. } => Some(anchor),
            _ => None,
        }
    }

    pub(super) fn first(&self, job: &PaneDrop, ctl: &Control) -> Answer {
        let connection = job.connection;
        match self {
            Self::Beside { anchor, direction, side } => {
                let reply = ctl.request_on_connection(connection, MOVE, job.move_payload(anchor, direction, side));
                Box::pin(async move { reply.await.map(|_| CrossFirst::Moved) })
            }
            // move_block anchors on blocks only. Place a shell beside the root
            // so the destination's existing layout stays together on the left.
            Self::Wrap { root } => {
                let mut split =
                    NewSplit::new(&job.session, session::shell_layout(None), Direction::Horizontal, Side::After);
                split.anchor_id = Some(root.clone());
                split.ratio = Some(0.5);
                split.focus = Some(false);
                let ctl = ctl.clone();
                Box::pin(async move {
                    check_shell_creator(&ctl, connection).await?;
                    let reply = ctl.prepare_creation(connection).map(|action| action.with(split).request_placeholder());
                    let (blocks, _) = reply?.await?;
                    Ok(CrossFirst::Created { blocks, window: None })
                })
            }
            Self::NewTab => {
                let mut window = NewWindow::new(&job.session, session::shell_layout(None));
                window.focus = Some(false);
                let ctl = ctl.clone();
                Box::pin(async move {
                    check_shell_creator(&ctl, connection).await?;
                    let reply =
                        ctl.prepare_creation(connection).map(|action| action.with(window).request_placeholder());
                    let (blocks, window) = reply?.await?;
                    Ok(CrossFirst::Created { blocks, window })
                })
            }
        }
    }
}

pub(super) enum CrossFirst {
    Moved,
    Created { blocks: Vec<String>, window: Option<String> },
}

#[derive(Debug)]
pub(super) struct FocusUnconfirmed;

impl std::fmt::Display for FocusUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The pane moved, but Rex did not confirm the final focus.")
    }
}

impl std::error::Error for FocusUnconfirmed {}

enum Focus {
    Moved,
    Keep { window: String, preferred: Option<String> },
}

impl Focus {
    fn new(job: &PaneDrop, view: SessionView<'_>, origin: Window<'_>) -> Self {
        if matches!(job.route, Route::NewTab) || !origin.blocks().any(|b| b.id() != Some(job.source.as_str())) {
            Self::Moved
        } else {
            let preferred = view
                .active_window()
                .and_then(Window::focused_block_id)
                .filter(|&id| id != job.source)
                .map(str::to_owned);
            let window = view.active_window_id().unwrap_or(&job.active).to_owned();
            Self::Keep { window, preferred }
        }
    }

    fn correction<'a>(&'a self, job: &'a PaneDrop, view: SessionView<'a>, landed: Window<'a>) -> Option<&'a str> {
        let (window, block) = match self {
            Self::Moved => (landed, job.source.as_str()),
            Self::Keep { window, preferred } => {
                let window = view.window(window)?;
                let block = preferred
                    .as_deref()
                    .filter(|id| window.blocks().any(|b| b.id() == Some(*id)))
                    .or_else(|| window.focused_block_id())
                    .or_else(|| window.blocks().find_map(|b| b.id()))?;
                (window, block)
            }
        };
        (view.active_window_id() != window.id() || window.focused_block_id() != Some(block)).then_some(block)
    }
}

pub(super) struct CrossPlan {
    pub(super) placement: Placement,
    focus: Focus,
    existing_blocks: HashSet<String>,
}

impl CrossPlan {
    pub(super) fn new(job: &PaneDrop, view: SessionView<'_>) -> Option<Self> {
        if !job.is_cross_tab() || !job.matches_view(view) {
            return None;
        }
        let placement = match &job.route {
            Route::Tile { block, action: Action::Split { direction, side }, .. } => {
                Placement::Beside { anchor: block.clone(), direction, side }
            }
            Route::Tile { .. } => return None,
            Route::Tab { window } => Placement::on_tab(view, window)?,
            Route::NewTab => Placement::NewTab,
        };
        let existing_blocks = if placement.anchor_block().is_none() {
            view.blocks().filter_map(|b| b.id().map(str::to_owned)).collect()
        } else {
            HashSet::new()
        };
        Some(Self { placement, focus: Focus::new(job, view, view.window(&job.origin)?), existing_blocks })
    }

    pub(super) fn shows_destination(&self, job: &PaneDrop) -> bool {
        match &self.focus {
            Focus::Moved => true,
            Focus::Keep { window, .. } => job.route.window() == Some(window),
        }
    }

    pub(super) async fn finish(
        self,
        job: &PaneDrop,
        ctl: &Control,
        first: Result<CrossFirst>,
        announce_holder: impl FnOnce(&str, Option<&str>) -> oneshot::Receiver<()>,
    ) -> (Option<Value>, Option<anyhow::Error>) {
        let moved = self.move_and_clean_up(job, ctl, first, announce_holder).await;
        // Reconcile failures too. The first change may have landed even if a
        // move, cleanup or reply was lost; don't guess from the RPC outcome.
        if !ctl.is_up() || ctl.connection() != job.connection {
            return (None, Some(moved.err().unwrap_or_else(|| anyhow!("the connection to Rex changed"))));
        }
        let raw = match job.read_view(ctl).await {
            Ok(raw) if SessionView::of(&raw).supersedes(&job.session, 0) => raw,
            Ok(_) => return (None, Some(moved.err().unwrap_or_else(|| anyhow!("Rex returned a different session")))),
            Err(error) => return (None, Some(moved.err().unwrap_or_else(|| error.context("checking the drop")))),
        };
        let created_window = match moved {
            Ok(window) => window,
            Err(error) => return (Some(raw), Some(error)),
        };
        let view = SessionView::of(&raw);
        let destination = job.route.window().or(created_window.as_deref());
        let Some(landed) = view.window_of(&job.source).filter(|w| {
            w.id().is_some_and(|id| id != job.origin && destination.is_none_or(|dest| id == dest))
                && tiled_contains(*w, &job.source)
        }) else {
            return (Some(raw), Some(anyhow!("Rex did not show the pane in the destination tab")));
        };
        let Some(block) = self.focus.correction(job, view, landed) else { return (Some(raw), None) };
        let focus = session::FocusRequest::Block(block.to_owned());
        let focused = ctl.call_on_connection(job.connection, focus.method(), focus.payload(&job.session)).await;
        if let Err(error) = focused {
            // An unanswered request may have moved focus, so the view read before it proves nothing.
            let view = (!control::is_outcome_unknown(&error)).then_some(raw);
            return (view, Some(FocusUnconfirmed.into()));
        }
        // Do not hand the GUI the pre-correction active tab as the final view.
        match job.read_view(ctl).await {
            Ok(final_view) if SessionView::of(&final_view).supersedes(&job.session, view.revision()) => {
                (Some(final_view), None)
            }
            _ => (None, Some(FocusUnconfirmed.into())),
        }
    }

    async fn move_and_clean_up(
        &self,
        job: &PaneDrop,
        ctl: &Control,
        first: Result<CrossFirst>,
        announce_holder: impl FnOnce(&str, Option<&str>) -> oneshot::Receiver<()>,
    ) -> Result<Option<String>> {
        let context = match self.placement {
            Placement::Beside { .. } => {
                first.context("moving the pane")?;
                return Ok(None);
            }
            Placement::Wrap { .. } => "making room in the destination tab",
            Placement::NewTab => "making the new tab",
        };
        let CrossFirst::Created { blocks, window: created_window } = first.context(context)? else {
            unreachable!("a placeholder placement sends a create");
        };
        let holder = match blocks.as_slice() {
            [holder] if !self.existing_blocks.contains(holder) => holder,
            _ => {
                return Err(match self.placement {
                    Placement::NewTab => MalformedCreateReply::for_operation::<NewWindow>(),
                    Placement::Wrap { .. } => MalformedCreateReply::for_operation::<NewSplit>(),
                    Placement::Beside { .. } => unreachable!("moving beside a pane does not create a placeholder"),
                }
                .into());
            }
        };
        if matches!(self.placement, Placement::NewTab) {
            // The move can change Rex's focus, so typing must pause before it is sent.
            let _ = announce_holder(holder, created_window.as_deref()).await;
        }
        let moved = ctl.call_on_connection(job.connection, MOVE, job.move_payload(holder, HORIZONTAL, AFTER)).await;
        // The close stays behind the move on this connection, even if the
        // move went unanswered. Never clean up on a replacement connection.
        let closed =
            ctl.call_on_connection(job.connection, CLOSE, json!({"session_id": job.session, "block_id": holder})).await;
        match (moved, closed) {
            (Err(move_error), Err(close_error)) if control::is_outcome_unknown(&close_error) => {
                Err(close_error.context(format!("closing the placeholder shell after the move failed: {move_error:#}")))
            }
            (Err(move_error), Err(close_error)) => {
                Err(move_error
                    .context(format!("moving the pane; could not close the placeholder shell: {close_error:#}")))
            }
            (Err(error), _) => Err(error.context("moving the pane")),
            (_, Err(error)) => Err(error.context("closing the placeholder shell")),
            (Ok(_), Ok(_)) => Ok(created_window),
        }
    }
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| !id.trim().is_empty())
}

#[derive(Default)]
pub(crate) struct PendingDrops {
    next: u64,
    entries: Vec<Pending>,
}

struct Pending {
    id: u64,
    control_id: u64,
    connection: u64,
    session: String,
    source: String,
    origin: String,
    destination: Option<String>,
    holder: Option<String>,
    holder_window: Option<String>,
    input_paused: Option<Instant>,
    /// Kept only so the layout isn't rebalanced. None of the drop's requests is still waiting for a reply.
    layout_only: bool,
    view: DropView,
}

enum DropView {
    Queued,
    Working,
    Through(u64),
    Reading,
    AwaitNewer { revision: u64, job: Box<PaneDrop> },
}

impl Pending {
    fn in_scope(&self, control_id: u64, connection: u64, session: &str) -> bool {
        self.control_id == control_id && self.connection == connection && self.session == session
    }

    fn destination<'a>(&'a self, view: SessionView<'a>) -> Option<&'a str> {
        self.destination.as_deref().or_else(|| {
            if let Some(window) = &self.holder_window {
                return view.window(window).and_then(Window::id);
            }
            let holder = self.holder.as_deref()?;
            view.window_of(holder)
                .or_else(|| view.window_of(&self.source))
                .and_then(Window::id)
                .filter(|&id| id != self.origin)
        })
    }

    fn pauses_input(&self, view: SessionView<'_>) -> bool {
        self.input_paused.is_some_and(|since| since.elapsed() < INPUT_PAUSE_LIMIT)
            // The drop leaves focus on its source, so no later step can move focus from this view.
            && !view
                .active_window()
                .is_some_and(|w| w.id() != Some(&self.origin) && w.focused_block_id() == Some(&self.source))
    }
}

impl PendingDrops {
    pub(super) fn begin(&mut self, control_id: u64, job: &PaneDrop) -> u64 {
        let id = self.next;
        self.next += 1;
        self.entries.push(Pending {
            id,
            control_id,
            connection: job.connection,
            session: job.session.clone(),
            source: job.source.clone(),
            origin: job.origin.clone(),
            destination: job.route.window().map(str::to_owned),
            holder: None,
            holder_window: None,
            input_paused: None,
            layout_only: false,
            view: DropView::Queued,
        });
        id
    }

    #[cfg(test)]
    pub(super) fn next(&self) -> u64 {
        self.next
    }

    #[cfg(test)]
    pub(super) fn expire_input_pause(&mut self) {
        for pending in &mut self.entries {
            pending.input_paused = Instant::now().checked_sub(INPUT_PAUSE_LIMIT);
        }
    }

    pub(super) fn authorize(&mut self, id: u64) {
        if let Some(p) = self.get_mut(id) {
            p.view = DropView::Working;
        }
    }

    pub(super) fn cancel(&mut self, id: u64) {
        self.entries.retain(|p| p.id != id);
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Pending> {
        self.entries.iter_mut().find(|p| p.id == id)
    }
}

impl Workspace {
    fn shown_pane_drops(&self) -> impl Iterator<Item = &Pending> {
        self.pane_drop_pending.entries.iter().filter(|p| {
            p.in_scope(self.incarnation(), self.last_direct_epoch(), self.shown_id())
                && self.current_control(p.connection)
                && !self.was_destroyed()
        })
    }

    pub(in crate::workspace) fn shown_pane_drop_pending(&self) -> bool {
        self.shown_pane_drops().next().is_some()
    }

    pub(in crate::workspace) fn pane_drop_in_progress(&self) -> bool {
        self.shown_pane_drops().any(|p| !p.layout_only)
    }

    /// A new-tab drop can move Rex's focus before the window shows it.
    pub(in crate::workspace) fn pane_drop_pauses_input(&self) -> bool {
        self.shown_pane_drops().any(|p| !p.layout_only && p.pauses_input(self.snapshot()))
    }

    pub(crate) fn pane_drop_blocks_balance(&self, window: &str) -> bool {
        let view = self.snapshot();
        self.shown_pane_drops()
            .any(|p| !matches!(p.view, DropView::Queued) && (p.origin == window || p.destination(view) == Some(window)))
    }

    pub(crate) fn new_tab_drop_pending(&self) -> bool {
        let view = self.snapshot();
        self.shown_pane_drops().any(|p| {
            matches!(p.view, DropView::Queued | DropView::Working)
                && p.destination.is_none()
                && !view.window_of(&p.source).is_some_and(|w| w.id() != Some(&p.origin) && only_block(w, &p.source))
        })
    }

    pub(crate) fn is_pane_drop_holder_tab(&self, window: Window<'_>) -> bool {
        self.shown_pane_drops().any(|p| {
            matches!(p.view, DropView::Working)
                && p.destination.is_none()
                && p.holder.as_deref().is_some_and(|holder| {
                    window.blocks().any(|block| block.id() == Some(holder))
                        && window.blocks().all(|block| matches!(block.id(), Some(id) if id == holder || id == p.source))
                })
        })
    }

    pub(in crate::workspace) fn observe_pane_drop_view(&mut self) {
        let mut entries = std::mem::take(&mut self.pane_drop_pending.entries);
        let (control_id, connection) = (self.incarnation(), self.last_direct_epoch());
        let (session, revision) = (self.shown_id(), self.snapshot().revision());
        let mut reads = Vec::new();
        // Autobalance has now recorded this layout without resizing it.
        entries.retain_mut(|p| {
            if !p.in_scope(control_id, connection, session) {
                return false;
            }
            if matches!(p.view, DropView::AwaitNewer { revision: after, .. } if revision > after)
                && let DropView::AwaitNewer { job, .. } = std::mem::replace(&mut p.view, DropView::Reading)
            {
                reads.push(*job);
            }
            !matches!(p.view, DropView::Through(through) if revision >= through)
        });
        self.pane_drop_pending.entries = entries;
        for job in reads {
            self.read_pane_drop_recovery(control_id, job);
        }
    }

    pub(super) fn note_pane_drop_holder(&mut self, control_id: u64, id: u64, holder: String, window: Option<String>) {
        if let Some(pending) = self.pane_drop_pending.get_mut(id).filter(|p| p.control_id == control_id) {
            pending.holder = Some(holder);
            pending.holder_window = window;
            pending.input_paused = Some(Instant::now());
        }
        if self.pane_drop_pauses_input()
            && let Some(input) = &self.input
        {
            input.invalidate_unaddressed_keys();
        }
    }

    fn read_pane_drop_recovery(&self, control_id: u64, job: PaneDrop) {
        let Some(ctl) = self.installed_control().cloned().filter(|_| self.current_control(job.connection)) else {
            return;
        };
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let recovered =
                job.read_view(&ctl).await.ok().filter(|view| SessionView::of(view).supersedes(&job.session, 0));
            job.finish_cross(&tx, control_id, CrossView::Recovered(recovered), None);
        });
    }

    pub(super) fn finish_cross_tab_drop(
        &mut self,
        control_id: u64,
        job: &PaneDrop,
        view: CrossView,
        error: Option<String>,
    ) {
        let in_scope = control_id == self.incarnation()
            && job.connection == self.last_direct_epoch()
            && job.connection == self.accepted_epoch()
            && job.session == self.shown_id()
            && !self.was_destroyed()
            && self.installed_control().is_some_and(|ctl| ctl.connection() == job.connection);
        let current = in_scope && self.current_control(job.connection);
        let refresh = error.is_some() && current && matches!(view, CrossView::Skipped | CrossView::NeedsRecovery);
        if let Some(error) = error.filter(|_| in_scope) {
            self.toast(error, true);
        }
        let floor = self.view_floor();
        let mut pending = job.pending.and_then(|id| {
            self.pane_drop_pending.get_mut(id).filter(|p| p.in_scope(control_id, job.connection, &job.session))
        });
        let view = match view {
            CrossView::NeedsRecovery if current => {
                if let Some(pending) = &mut pending {
                    pending.view = DropView::Reading;
                    self.read_pane_drop_recovery(control_id, job.clone());
                    return;
                }
                None
            }
            CrossView::Recovered(None) if current => {
                if let Some(pending) = pending {
                    // A subsequent event can still describe an intermediate
                    // layout. Use it to trigger one new read, not to lift the
                    // guard or to repeat any mutation.
                    pending.view = DropView::AwaitNewer { revision: floor, job: Box::new(job.clone()) };
                    // A newer view may never come, so typing can't wait for it.
                    pending.layout_only = true;
                }
                return;
            }
            CrossView::Final(view) => Some(view),
            CrossView::Recovered(view) if pending.is_some() => view,
            CrossView::Recovered(_) => return,
            CrossView::Skipped | CrossView::NeedsRecovery => None,
        };
        let view = view.filter(|v| {
            let view = SessionView::of(v);
            current && view.supersedes(&job.session, floor) && view.revision() > floor
        });
        if let Some(pending) = pending {
            if let Some(ref view) = view {
                // The final layout itself must still be exempt from balancing.
                pending.view = DropView::Through(SessionView::of(view).revision());
            } else {
                let id = pending.id;
                self.pane_drop_pending.cancel(id);
            }
        }
        if refresh {
            self.refresh_view();
        }
        if let Some(view) = view {
            let _ = self.msg_tx.send(Msg::View {
                control_id,
                connection: job.connection,
                session: job.session.clone(),
                view,
            });
        }
    }
}
