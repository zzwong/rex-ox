use super::{Group, Line, Workspace, front_line};
use gpui_kit::{prelude::*, *};

#[derive(Clone, PartialEq, Eq)]
struct Target {
    session: String,
    block: String,
    record: String,
}

impl Target {
    fn from_line(line: &Line) -> Self {
        Self { session: line.session.clone(), block: line.block.clone(), record: line.id.clone() }
    }

    fn matches(&self, line: &Line) -> bool {
        self.session == line.session && self.block == line.block && self.record == line.id
    }
}

#[derive(Default)]
pub(crate) struct SidebarActivity {
    pub(crate) expanded: bool,
    pub(crate) splitting: bool,
    pub(crate) scroll: ScrollHandle,
    host: String,
    selected: Option<Target>,
    reveal: bool,
    previous_slot: Option<usize>,
}

impl SidebarActivity {
    pub(crate) fn selected(&self, line: &Line) -> bool {
        self.selected.as_ref().is_some_and(|target| target.matches(line))
    }

    pub(crate) fn sync(&mut self, host: &str, groups: &[Group]) {
        if self.host != host {
            self.host = host.to_owned();
            self.selected = None;
            self.scroll = ScrollHandle::new();
        }
        let mut rows = groups.iter().flat_map(|group| &group.lines);
        if !rows.clone().any(|line| self.selected(line)) {
            self.selected = rows.nth(front_line(groups)).map(Target::from_line);
            self.reveal = true;
        }
    }

    pub(crate) fn reveal(&mut self) {
        self.reveal = true;
    }

    pub(crate) fn track_slot(&mut self, slot: usize, focused: bool) {
        // Follow the program across a resize, a change of group or a taller
        // message above it. A wheel scroll away from it takes precedence.
        let viewport = self.scroll.bounds();
        let visible = self.previous_slot.and_then(|i| self.scroll.bounds_for_item(i)).is_some_and(|row| {
            let offset = self.scroll.offset().y;
            row.top() + offset >= viewport.top() && row.bottom() + offset <= viewport.bottom()
        });
        if focused && (self.reveal || visible) {
            self.scroll.scroll_to_item(slot);
            self.reveal = false;
        }
        self.previous_slot = Some(slot);
    }

    fn step(&mut self, lines: &[Line], by: isize) {
        if lines.is_empty() {
            return;
        }
        let current = lines.iter().position(|line| self.selected(line)).unwrap_or(0);
        let next = (current as isize + by).rem_euclid(lines.len() as isize) as usize;
        self.selected = Some(Target::from_line(&lines[next]));
        self.reveal = true;
    }
}

impl Workspace {
    pub(crate) fn activity_fills_sidebar(&self) -> bool {
        self.activity_sidebar && self.sidebar_activity.expanded
    }

    pub(crate) fn toggle_activity_height(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_activity.expanded = !self.sidebar_activity.expanded;
        self.sidebar_activity.splitting = !self.sidebar_activity.expanded;
        self.sidebar_activity.reveal();
        self.activity_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn move_sidebar_activity(&mut self, by: isize, cx: &mut Context<Self>) {
        self.sidebar_activity.step(&self.flat_lines(cx), by);
        cx.notify();
    }

    pub(super) fn accept_sidebar_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_activity.host != self.endpoint() {
            return;
        }
        let Some(line) = self.flat_lines(cx).into_iter().find(|line| self.sidebar_activity.selected(line)) else {
            return;
        };
        if line.tab.is_some() && self.terminal_presence(&line.session, &line.block) == Some(true) {
            self.surface.focus.focus(window, cx);
            self.go_to_program(&line.session, &line.block, cx);
        }
    }
}
