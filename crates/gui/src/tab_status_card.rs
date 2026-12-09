//! The interactive Program Status card beside a sidebar tab.

use std::time::Instant;

use gpui_kit::{prelude::*, *};
use rex_core::{
    program::{Program, reported_program, status::Status},
    session,
};

use crate::{
    activity::{State, TabMark, Terminal, clean_title_text},
    chrome::progress_pie,
    dirs,
    motion::Style,
    status_motion::working_dots,
    tab_card::{Source, Tab, pane_order},
    tab_status_tree,
    theme::{Theme, alpha, color},
    toolbar::IconFocus,
    tooltip,
    workspace::Workspace,
};

const WIDTH: f32 = 268.0;
const TITLE_H: f32 = 20.0;
const ROW_H: f32 = 19.0;
const DETAIL_H: f32 = 15.0;
const PANE_GAP: f32 = 6.0;
const INDENT: f32 = 14.0;

struct ReportingPane<'a> {
    terminal: &'a Terminal,
    title: String,
    focus: IconFocus,
}

impl Workspace {
    pub(crate) fn sidebar_status_card(
        &mut self,
        tab: &Tab,
        hover: &tooltip::Hover,
        stage: Bounds<Pixels>,
        show: f32,
        theme: &Theme,
        now: Instant,
    ) -> Option<(Bounds<Pixels>, AnyElement)> {
        let panes = self.reporting_panes(&tab.source)?;
        if panes.is_empty() {
            return None;
        }
        let paint = StatusPaint { theme, now, moving: self.motion != Style::Off };
        let width = tooltip::sidebar_card_bounds(hover.bounds, size(px(WIDTH), px(0.0)), stage, hover.side).size.width;
        let mut dots = false;
        let mut height = TITLE_H;
        let groups = panes
            .iter()
            .zip(tab_status_tree::panes(panes.iter().map(|pane| pane.terminal), self.settings.include_idle_processes));
        let mut body = div().flex().flex_col();
        for (i, (pane, tree)) in groups.enumerate() {
            let mut group = div().flex().flex_col().when(i > 0, |d| d.mt(px(PANE_GAP)));
            if panes.len() > 1 {
                group = group.child(heading(pane.title.clone(), theme, 11.0).text_color(color(theme.muted)));
                height += TITLE_H;
            }
            if i > 0 {
                height += PANE_GAP;
            }
            let app = tree.root.and_then(|r| r.reported_app.as_deref());
            let program = app.and_then(reported_program);
            let name = program
                .map(Program::name)
                .or(app)
                .or_else(|| tree.root.and_then(|r| r.title.as_deref()))
                .unwrap_or(&pane.title);
            let dir = pane
                .terminal
                .cwd
                .as_deref()
                .map(|cwd| dirs::abbreviate(cwd, pane.terminal.home.as_deref().unwrap_or_default()));
            let root = StatusRow {
                name,
                mark: program.map(TabMark::Known),
                depth: 0,
                status: tree.status,
                message: tree.root.and_then(|r| r.msg.as_deref()),
                directory: dir,
            };
            // Keep a step for every level without squeezing the labels out.
            let deepest = tree.children.iter().map(|child| child.depth).max().unwrap_or(1);
            let indent = INDENT.min(width.as_f32() / (3 * deepest) as f32);
            let mut append = |group: Div, row: StatusRow<'_>| {
                dots |= row.status.state == State::Working && row.status.progress.is_none();
                let (element, row_height) = row.element(self, pane.focus, &paint, indent);
                height += row_height;
                group.child(element)
            };
            group = append(group, root);
            for child in tree.children {
                group = append(
                    group,
                    StatusRow {
                        name: child.title,
                        mark: child.app.and_then(reported_program).map(TabMark::Known),
                        depth: child.depth,
                        status: Status { state: child.record.state, progress: child.record.progress },
                        message: child.record.msg.as_deref(),
                        directory: None,
                    },
                );
            }
            body = body.child(group);
        }
        if dots {
            self.status_tick();
        }
        let size = size(px(WIDTH), px(height) + tooltip::LIST_VERTICAL_INSET);
        let bounds = tooltip::sidebar_card_bounds(hover.bounds, size, stage, hover.side);
        let card = tooltip::list_surface(bounds.origin - stage.origin, bounds.size, show, theme)
            .occlude()
            .id(SharedString::from(format!("status-card:{}", hover.key)))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(heading(tab.title.clone(), theme, 12.5).opacity(show))
            .child(div().id("status-rows").flex_1().min_h_0().overflow_y_scroll().child(body.opacity(show)));
        Some((bounds, card.into_any_element()))
    }

    fn reporting_panes<'a>(&'a self, source: &Source) -> Option<Vec<ReportingPane<'a>>> {
        let panes = if let Source::Live { window } = source {
            let w = session::windows(self.snapshot().raw()).find(|w| w["window_id"].as_str() == Some(window))?;
            let blocks: Vec<_> = session::window_blocks(w).filter_map(|b| b["block_id"].as_str()).collect();
            let focused = w["focused_block_id"].as_str().filter(|id| blocks.contains(id));
            let tab_active = self.stage_tab().and_then(|tab| tab.id()) == Some(window);
            pane_order(focused, blocks)
                .into_iter()
                .filter_map(|block| {
                    let terminal = with_reports(self.activity.terminals.get(block))?;
                    Some(ReportingPane {
                        terminal,
                        title: self.block_presentation(block).title,
                        focus: IconFocus { tab_active, pane_focused: focused == Some(block) },
                    })
                })
                .collect()
        } else {
            let (tab, activity) = source.cached(self)?;
            let focused = tab.focused_block_id.as_deref().filter(|id| tab.blocks.iter().any(|b| b == id));
            pane_order(focused, tab.blocks.iter().map(String::as_str))
                .into_iter()
                .filter_map(|block| {
                    let terminal = with_reports(activity.terminals.get(block))?;
                    Some(ReportingPane {
                        terminal,
                        title: tab
                            .terminal_name(block, activity, self.settings.prefer_generated)
                            .unwrap_or_else(|| "Terminal".into()),
                        focus: IconFocus { tab_active: false, pane_focused: focused == Some(block) },
                    })
                })
                .collect()
        };
        Some(panes)
    }
}

fn with_reports(terminal: Option<&Terminal>) -> Option<&Terminal> {
    terminal.filter(|pane| !pane.records.is_empty())
}

fn heading(title: impl Into<SharedString>, theme: &Theme, font: f32) -> Div {
    div()
        .h(px(TITLE_H))
        .flex_shrink_0()
        .flex()
        .items_center()
        .text_size(px(font))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme.text))
        .child(div().min_w_0().truncate().child(title.into()))
}

struct StatusRow<'a> {
    name: &'a str,
    mark: Option<TabMark>,
    depth: usize,
    status: Status,
    message: Option<&'a str>,
    directory: Option<String>,
}

struct StatusPaint<'a> {
    theme: &'a Theme,
    now: Instant,
    moving: bool,
}

impl StatusRow<'_> {
    fn element(self, ws: &Workspace, focus: IconFocus, paint: &StatusPaint<'_>, indent: f32) -> (Div, f32) {
        let icon = crate::marks::tile_paint::dimensions(tooltip::LIST_ICON_HEIGHT);
        let msg = self.message.and_then(clean_title_text);
        let details = msg.into_iter().chain(self.directory);
        let mut height = ROW_H;
        let row = div().pl(px(self.depth as f32 * indent)).flex().flex_col().child(
            div()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(div().w(icon.width).h(icon.height).flex_shrink_0().child(ws.tab_card_icon(
                    self.mark.as_ref(),
                    focus,
                    paint.theme,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .text_color(color(paint.theme.text))
                        .child(clean_title_text(self.name).unwrap_or_else(|| "Program".into())),
                )
                .child(paint.status(self.status)),
        );
        let row = details.fold(row, |row, detail| {
            height += DETAIL_H;
            row.child(
                div()
                    .pl(icon.width + px(6.0))
                    .h(px(DETAIL_H))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(color(paint.theme.muted))
                    .child(div().min_w_0().truncate().child(detail)),
            )
        });
        (row, height)
    }
}

impl StatusPaint<'_> {
    fn status(&self, status: Status) -> Div {
        let theme = self.theme;
        let trail = div().flex_shrink_0().flex().items_center().gap(px(5.0)).text_size(px(11.0));
        match (status.state, status.progress) {
            (State::Working, None) => trail.child(working_dots(color(theme.muted), self.now, self.moving)),
            (State::Working, Some(p)) => trail
                .text_color(color(theme.muted))
                .child(format!("{p}%"))
                .child(progress_pie(f32::from(p) / 100.0, color(theme.ok))),
            (state, progress) => {
                let ink = match state {
                    State::Blocked => theme.ansi[4],
                    State::Error => theme.danger,
                    State::Done => theme.ok,
                    _ => theme.muted,
                };
                trail
                    .text_color(color(ink))
                    .child(
                        div()
                            .when(matches!(state, State::Blocked | State::Error), |d| {
                                d.px(px(5.0)).rounded(px(5.0)).bg(alpha(ink, 0.14))
                            })
                            .child(state.heading()),
                    )
                    .when_some(progress.filter(|_| state == State::Blocked), |d, p| {
                        d.child(format!("{p}%")).child(progress_pie(f32::from(p) / 100.0, color(ink)))
                    })
            }
        }
    }
}
