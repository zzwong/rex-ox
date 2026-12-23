use std::{collections::HashMap, time::Instant};

use gpui_kit::*;

use super::Surface;
use crate::{
    activity::clean_title_text,
    block_view::title_directory,
    rename::Target,
    theme::{Theme, alpha},
    tooltip::{self, Card, DELAY, Side},
    workspace::Workspace,
};

/// The rest on a pane title that brings up a card with the whole of it.
#[derive(Default)]
pub(crate) struct TitleHover {
    /// Set by a pointer move and cleared by other input, so a dismissed card waits for the next move.
    pub(crate) armed: bool,
    pub(crate) painted: HashMap<String, Bounds<Pixels>>,
    pub(super) rest: Option<Rest>,
}

pub(super) struct Rest {
    block: String,
    since: Instant,
    shown: bool,
    _wake: Task<()>,
}

impl Workspace {
    pub(crate) fn dismiss_title_card(&mut self, cx: &mut Context<Self>) {
        self.surface.title_hover.armed = false;
        if self.surface.title_hover.rest.take().is_some_and(|rest| rest.shown) {
            self.redraw_entered_stage(cx);
        }
    }

    /// Follows the pointer between frames, which needs a redraw only to take a card down.
    pub(crate) fn follow_title(&mut self, stage: &Hitbox, window: &Window, cx: &mut Context<Self>) {
        if self.rest_on_title(stage, window, cx) {
            self.redraw_entered_stage(cx);
        }
    }

    /// Starts, keeps or ends the rest. Returns whether that takes a card down.
    fn rest_on_title(&mut self, stage: &Hitbox, window: &Window, cx: &mut Context<Self>) -> bool {
        let block = self.title_under_mouse(stage, window, cx);
        if self.surface.title_hover.rest.as_ref().map(|rest| &rest.block) == block.as_ref() {
            return false;
        }
        let since = cx.background_executor().now();
        let rest = block.map(|block| Rest { block, since, shown: false, _wake: self.tooltip_wake(cx) });
        std::mem::replace(&mut self.surface.title_hover.rest, rest).is_some_and(|old| old.shown)
    }

    fn title_under_mouse(&self, stage: &Hitbox, window: &Window, cx: &App) -> Option<String> {
        let p = window.mouse_position();
        if !self.surface.title_hover.armed
            || !window.is_window_active()
            || !stage.is_hovered(window)
            || self.surface.drag.is_some()
            || cx.has_active_drag()
            // The shelf and the folding toolbar leave the stage's hitbox hovered under them.
            || self.surface.float_shelf.occludes_point(p)
            || (self.surface.key.allows_stage_input() && self.over_folding_toolbar(p, window))
        {
            return None;
        }
        let block = match self.header_surface_at(p)?.0 {
            Surface::Tiled(block) => block.to_owned(),
            Surface::Floating(float) => self.float_target(float),
        };
        let renaming = self.stage_rename().is_some_and(|r| r.target == Target::Pane(block.clone()));
        (!renaming && self.surface.title_hover.painted.get(&block)?.contains(&p)).then_some(block)
    }

    pub(crate) fn paint_title_card(
        &mut self,
        stage: &Hitbox,
        theme: &Theme,
        moving: &mut bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.rest_on_title(stage, window, cx);
        let Some(Rest { block, since, .. }) = &self.surface.title_hover.rest else { return };
        let rested = cx.background_executor().now().duration_since(*since).as_secs_f32();
        let Some(show) = tooltip::show_for(rested - DELAY.as_secs_f32(), self.motion) else { return };
        let title = self.block_presentation(block).title;
        let folder = self.activity.terminals.get(block).and_then(|term| {
            let cwd = term.cwd.as_deref().and_then(clean_title_text)?;
            let home = term.home.as_deref().and_then(clean_title_text);
            let folder = title_directory(&cwd, home.as_deref());
            (!title.ends_with(&cwd) && !title.ends_with(&folder)).then_some(folder)
        });
        // A host named "x" must still show beside a title such as "linux".
        let named = |host: &&str| title.strip_suffix(host).is_some_and(|rest| !rest.ends_with(char::is_alphanumeric));
        let details = [folder.as_deref(), self.pane_host_label(block).filter(|host| !named(host))];
        let ink = [theme.text, theme.muted].map(|rgb| alpha(rgb, show));
        let Some(card) = Card::pane_title(&title, details, ink, stage.size, window) else { return };
        let placed = tooltip::place(self.surface.title_hover.painted[block], card.size, stage.bounds, Side::Below);
        card.paint(placed, show, theme.raised, theme.faint, window, cx);
        *moving |= show < 1.0;
        self.surface.title_hover.rest.as_mut().unwrap().shown = true;
    }
}
