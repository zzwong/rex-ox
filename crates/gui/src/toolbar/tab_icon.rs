//! Which icons a tab shows and how a tile or a stack of tiles paints.

use gpui_kit::{prelude::*, *};
use serde_json::Value;

use super::{ICON_OFFSET, TAB_ICON, TAB_ICON_HEIGHT};
use crate::{
    activity::{TabMark, TabStatusMark},
    icons::{self, IconName},
    marks::tile_paint::{self, ProgramTile},
    settings::{ShellIconTheme, TabIconColor},
    theme::{Theme, alpha, color},
    workspace::Workspace,
};

/// One tile per pane, including idle shells. An empty view still has a shell tile.
pub(crate) fn select_tab_icons<T>(programs: impl IntoIterator<Item = Option<T>>, limit: u8) -> Vec<Option<T>> {
    let limit = usize::from(limit);
    if limit == 0 {
        return Vec::new();
    }
    let mut out: Vec<_> = programs.into_iter().take(limit).collect();
    if out.is_empty() {
        out.push(None);
    }
    out
}

impl Workspace {
    /// Live tabs already have the pane rows. Only a stale focus needs
    /// the session and sidebar lookup used for cached tabs.
    pub(crate) fn window_tab_icons(&self, w: &Value, limit: u8) -> Vec<Option<TabMark>> {
        let window = rex_core::view::Window::of(w);
        let focused = window.focused_block_id();
        let mark = |id, b: rex_core::view::Block<'_>| {
            let p = crate::block_view::interface_presentation(&rex_core::block_view::Interface::of_row(b.raw()), None);
            tab_mark_for_presentation(&p, self.activity.tab_mark(id))
        };
        let first = focused.into_iter().map(|id| match window.block(id) {
            Some(b) => mark(id, b),
            None => self.pane_tab_mark(id),
        });
        let others = window
            .blocks()
            .filter_map(|b| Some((b.id()?, b)))
            .filter(|(id, _)| Some(*id) != focused)
            .map(|(id, b)| mark(id, b));
        select_tab_icons(first.chain(others), limit)
    }

    /// The icons a tab shows, in the toolbar and the sidebar alike: the
    /// programs its panes run, focused pane first, at most `limit` of them,
    /// or the shell's when none is known. A known program's mark is the one
    /// its pane's header shows.
    pub(crate) fn tab_icons<'a>(
        &self,
        focused: Option<&'a str>,
        blocks: impl IntoIterator<Item = &'a str>,
        limit: u8,
    ) -> Vec<Option<TabMark>> {
        let others = blocks.into_iter().filter(|id| Some(*id) != focused);
        select_tab_icons(focused.into_iter().chain(others).map(|b| self.pane_tab_mark(b)), limit)
    }

    pub(crate) fn pane_tab_mark(&self, block: &str) -> Option<TabMark> {
        tab_mark_for_presentation(&self.block_presentation(block), self.activity.tab_mark(block))
    }

    pub(crate) fn tab_card_icon(&self, mark: Option<&TabMark>, focus: IconFocus, theme: &Theme) -> AnyElement {
        tab_icon_at_height(theme, mark, focus, self.tab_icon_style(), true, crate::tooltip::LIST_ICON_HEIGHT)
            .into_any_element()
    }

    pub(crate) fn tab_icon_style(&self) -> TabIconStyle {
        TabIconStyle { tint: self.settings.tab_icon_color, shell: self.settings.shell_icon_theme }
    }
}

pub(crate) fn tab_mark_for_presentation(p: &crate::block_view::Presentation, mark: Option<TabMark>) -> Option<TabMark> {
    use rex_core::block_view::View::Terminal;
    match (p.view, p.icon, mark) {
        (Terminal, _, Some(mark)) => Some(mark),
        (_, IconName::Folder, _) => Some(TabMark::FileBrowser),
        (Terminal, _, None) => None,
        (view, _, _) => Some(TabMark::Block(view)),
    }
}

/// Whether an icon takes its program's colour, independent of highlights.
pub(crate) fn icon_tinted(color: TabIconColor, tab_active: bool, pane_focused: bool) -> bool {
    match color {
        TabIconColor::Always => true,
        TabIconColor::ActivePanes => pane_focused,
        TabIconColor::ActiveOnly => tab_active,
        TabIconColor::Never => false,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct IconFocus {
    pub tab_active: bool,
    pub pane_focused: bool,
}

pub(crate) fn tab_icons_width(count: usize) -> f32 {
    if count == 0 { 0.0 } else { TAB_ICON + (count - 1) as f32 * ICON_OFFSET }
}

/// The gap between stacked tiles, rounded to whole device pixels so every tile
/// sits the same distance right and up from the one in front.
pub(crate) fn stack_step(window: &Window) -> Pixels {
    window.pixel_snap(px(ICON_OFFSET))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_icon_group(
    theme: &Theme,
    icons: &[Option<TabMark>],
    focus: IconFocus,
    mark: Option<TabStatusMark>,
    style: TabIconStyle,
    step: Pixels,
    opacity: f32,
    show_artwork: bool,
) -> Option<Div> {
    tab_icon_group_with_chrome(theme, icons, focus, focus.tab_active, mark, style, step, opacity, show_artwork)
}

/// Paint back to front so the lead tile and its status are never obscured.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_icon_group_with_chrome(
    theme: &Theme,
    icons: &[Option<TabMark>],
    focus: IconFocus,
    chrome_tab_active: bool,
    mark: Option<TabStatusMark>,
    style: TabIconStyle,
    step: Pixels,
    opacity: f32,
    show_artwork: bool,
) -> Option<Div> {
    (!icons.is_empty()).then(|| {
        let depth = (icons.len() - 1) as f32;
        let step = f32::from(step);
        icons.iter().enumerate().rev().fold(
            div()
                .relative()
                .flex_shrink_0()
                .w(px(tab_icons_width(icons.len())))
                .h(px(TAB_ICON_HEIGHT + depth * ICON_OFFSET))
                .when(opacity < 1.0, |d| d.opacity(opacity)),
            |d, (i, prog)| {
                let mark = mark.filter(|_| i == 0);
                let pie = matches!(mark, Some(TabStatusMark::Progress(_)));
                let focus = IconFocus { pane_focused: focus.pane_focused && i == 0, ..focus };
                let face = if pie {
                    IconFace::Symbol {
                        glyph: None,
                        fill: theme.bg,
                        edge: tile_paint::neutral_edge(theme.text, chrome_tab_active),
                    }
                } else {
                    style.resolve(theme, prog.as_ref(), focus, chrome_tab_active, show_artwork)
                };
                let tile = icon_tile(face, TAB_ICON_HEIGHT);
                d.child(
                    tile.absolute()
                        .left(px(step * i as f32))
                        .top(px(step * (depth - i as f32)))
                        .children(crate::tab_status::icon_mark(mark, theme).map(|glyph| {
                            div().child(glyph).when(!pie, |d| d.absolute().top(px(-1.0)).right(px(-1.0)))
                        })),
                )
            },
        )
    })
}

pub(crate) fn tab_icon(
    theme: &Theme,
    program: Option<&TabMark>,
    focus: IconFocus,
    style: TabIconStyle,
    show_artwork: bool,
) -> Div {
    tab_icon_at_height(theme, program, focus, style, show_artwork, TAB_ICON_HEIGHT)
}

pub(crate) fn tab_icon_at_height(
    theme: &Theme,
    program: Option<&TabMark>,
    focus: IconFocus,
    style: TabIconStyle,
    show_artwork: bool,
    height: f32,
) -> Div {
    icon_tile(style.resolve(theme, program, focus, true, show_artwork), height)
}

// Keep the Default shell ground and ink independent of the theme.
pub(super) const SHELL_PLATE: u32 = 0x2a2d31;
pub(super) const SHELL_GREEN: u32 = 0x6fc478;
pub(super) const SHELL_NEUTRAL: u32 = 0xaeb5b1;

#[derive(Clone, Copy)]
pub(crate) struct TabIconStyle {
    pub tint: TabIconColor,
    pub shell: ShellIconTheme,
}

#[derive(Debug, PartialEq)]
pub(super) enum IconFace {
    Program(ProgramTile),
    Symbol { glyph: Option<(IconName, Hsla)>, fill: u32, edge: Hsla },
}

impl TabIconStyle {
    pub(super) fn resolve(
        self,
        theme: &Theme,
        program: Option<&TabMark>,
        focus: IconFocus,
        active: bool,
        show_artwork: bool,
    ) -> IconFace {
        let tinted = icon_tinted(self.tint, focus.tab_active, focus.pane_focused);
        if let Some(TabMark::Known(p)) = program {
            return IconFace::Program(ProgramTile::new(*p, theme, tinted, active, show_artwork));
        }
        let (name, is_shell) = match program {
            Some(TabMark::Block(view)) => (crate::block_view::icon(*view), false),
            Some(TabMark::FileBrowser) => (IconName::Folder, false),
            Some(TabMark::Shell(role)) => (role.icon(), true),
            _ => (IconName::Terminal, true),
        };
        let (ink, fill, edge) = if is_shell && self.shell == ShellIconTheme::Default {
            (color(if tinted { SHELL_GREEN } else { SHELL_NEUTRAL }), SHELL_PLATE, 0xffffff)
        } else {
            let strength = if active { 1.0 } else { 0.8 };
            let ink = if !tinted || !is_shell {
                theme.muted
            } else if self.shell == ShellIconTheme::Accent {
                theme.legible_through(theme.accent, (theme.bg, 1.0 - strength), [theme.bg])
            } else {
                theme.fg
            };
            (alpha(ink, strength), theme.bg, theme.text)
        };
        IconFace::Symbol { glyph: Some((name, ink)), fill, edge: tile_paint::neutral_edge(edge, active) }
    }
}

pub(super) fn icon_tile(face: IconFace, height: f32) -> Div {
    let dimensions = tile_paint::dimensions(height);
    div()
        .relative()
        .w(dimensions.width)
        .h(dimensions.height)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let bounds = tile_paint::centered(bounds, dimensions, window);
                    match face {
                        IconFace::Program(tile) => tile.paint(bounds, window, cx),
                        IconFace::Symbol { glyph, fill, edge } => {
                            tile_paint::plate(bounds, color(fill), edge, window);
                            if let Some((name, ink)) = glyph {
                                icons::paint(name, bounds, tile_paint::shell_side(bounds), ink, window, cx);
                            }
                        }
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
}
