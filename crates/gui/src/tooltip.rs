//! Tooltips for the controls around the panes. They centre on their control
//! and stay inside the window, as the pane header's own tooltips do, rather
//! than following the pointer as GPUI's built-in tooltip does.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use crate::{
    header::ui_run,
    theme::{Theme, alpha, color},
};

/// How long a pointer rests on a control before its tooltip comes up. Every
/// tooltip in the window keeps the same pace.
pub(crate) const DELAY: Duration = Duration::from_millis(450);
const FADE: f32 = 0.12;
/// The space between a control and its tooltip, above or below.
const GAP: f32 = 6.0;
/// How far a tooltip stays from the window's sides and ends.
const EDGE: f32 = 4.0;
const HEIGHT: f32 = 24.0;

/// The side of its control a tooltip or card hangs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Below,
    Above,
    Right,
    Left,
}

/// Where a tooltip of `size` sits for an `anchor`, inside `stage`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    pub origin: Point<Pixels>,
    /// The side it ended up on, which may not be the one asked for at an
    /// edge of the window.
    pub side: Side,
}

/// Places a tooltip against its control and keeps it inside the window: under
/// or over it, centred, or beside it and centred on its height. A side with
/// no room takes the other one; then it shifts just enough to fit.
pub(crate) fn place(anchor: Bounds<Pixels>, size: Size<Pixels>, stage: Bounds<Pixels>, prefer: Side) -> Placement {
    let w = size.width.as_f32();
    let h = size.height.as_f32();
    let left = stage.origin.x.as_f32() + EDGE;
    let right = (stage.right().as_f32() - w - EDGE).max(left);
    let top = stage.origin.y.as_f32() + EDGE;
    let bottom = (stage.bottom().as_f32() - h - EDGE).max(top);
    let (origin, side) = match prefer {
        Side::Below | Side::Above => {
            let x = (anchor.center().x.as_f32() - w / 2.0).clamp(left, right);
            let above_y = anchor.top().as_f32() - GAP - h;
            let below_y = anchor.bottom().as_f32() + GAP;
            let fits_above = above_y >= top;
            let fits_below = below_y <= bottom;
            let above = if prefer == Side::Above { fits_above || !fits_below } else { !fits_below && fits_above };
            let y = if above { above_y } else { below_y }.clamp(top, bottom);
            (point(px(x), px(y)), if above { Side::Above } else { Side::Below })
        }
        Side::Right | Side::Left => {
            let y = (anchor.center().y.as_f32() - h / 2.0).clamp(top, bottom);
            let right_x = anchor.right().as_f32() + GAP;
            let left_x = anchor.left().as_f32() - GAP - w;
            let fits_right = right_x + w <= stage.right().as_f32() - EDGE;
            let fits_left = left_x >= left;
            let on_right = if prefer == Side::Right { fits_right || !fits_left } else { !fits_left && fits_right };
            let x = if on_right { right_x } else { left_x }.clamp(left, right);
            (point(px(x), px(y)), if on_right { Side::Right } else { Side::Left })
        }
    };
    Placement { origin, side }
}

/// Places an interactive sidebar card beside its row, aligned at the top.
pub(crate) fn sidebar_card_bounds(
    anchor: Bounds<Pixels>,
    preferred: Size<Pixels>,
    stage: Bounds<Pixels>,
    side: Side,
) -> Bounds<Pixels> {
    let room = (stage.right() - anchor.right()).max(anchor.left() - stage.left()) - px(EDGE + GAP);
    let width = preferred.width.min(room.max(px(180.0))).min((stage.size.width - px(2.0 * EDGE)).max(px(0.0)));
    let height = preferred.height.min((stage.size.height - px(2.0 * EDGE)).max(px(0.0)));
    let size = size(width, height);
    let origin = place(anchor, size, stage, side).origin;
    let y =
        anchor.top().clamp(stage.top() + px(EDGE), (stage.bottom() - height - px(EDGE)).max(stage.top() + px(EDGE)));
    Bounds { origin: point(origin.x, y), size }
}

/// The short gap is passable only where the row and card face one another.
pub(crate) fn sidebar_card_contains(anchor: Bounds<Pixels>, card: Bounds<Pixels>, p: Point<Pixels>) -> bool {
    if anchor.contains(&p) || card.contains(&p) {
        return true;
    }
    let (left, right) = if anchor.left() < card.left() { (anchor, card) } else { (card, anchor) };
    p.x >= left.right()
        && p.x <= right.left()
        && p.y >= left.top().max(right.top())
        && p.y < left.bottom().min(right.bottom())
}

/// The colours a tooltip draws its ground and edge in.
#[derive(Clone, Copy)]
pub(crate) struct Colors {
    pub ground: u32,
    pub edge: u32,
}

impl Colors {
    pub(crate) fn of(theme: &Theme) -> Self {
        Self { ground: theme.raised, edge: theme.faint }
    }
}

/// What a control's tooltip says. Most name the control and its keys; a tab
/// shows a card of its panes instead, which the window reads when it draws.
#[derive(Clone)]
pub(crate) enum Body {
    Text { label: SharedString, hint: Option<SharedString> },
    ToolbarTab { title: SharedString, window: SharedString },
    SidebarTab(crate::tab_card::Tab),
    Activity(crate::tab_card::ActivityRow),
}

/// A control's tooltip while it is under the pointer.
#[derive(Clone)]
pub(crate) struct Hover {
    pub key: String,
    pub bounds: Bounds<Pixels>,
    pub body: Body,
    pub side: Side,
    pub colors: Colors,
    window: u64,
}

/// A tooltip the frame shows, and when its control was first hovered.
pub(crate) struct Shown {
    pub hover: Hover,
    pub at: Instant,
    pub sidebar: Option<SidebarTip>,
}

pub(crate) type MeasuredAnchor = Rc<Cell<Option<Bounds<Pixels>>>>;

pub(crate) struct SidebarTip {
    /// The row reports its clipped bounds during prepaint, even after hover-out.
    pub anchor: MeasuredAnchor,
    pub card: Option<Bounds<Pixels>>,
    pub button_tip: Option<(Hover, Instant)>,
}

impl Shown {
    /// Whether this is a tab's card rather than a one-line tooltip.
    pub(crate) fn is_card(&self) -> bool {
        matches!(self.hover.body, Body::ToolbarTab { .. } | Body::SidebarTab(_) | Body::Activity(_))
    }
}

thread_local! {
    /// The controls whose tooltip is due, in the order the pointer entered
    /// them; the innermost is the one shown. Hover arrives as an element
    /// callback without the workspace in reach, and a frame reads it back.
    static HOVERED: RefCell<Vec<Hover>> = const { RefCell::new(Vec::new()) };
    /// The keys each window laid out in the frame being prepared, so a removed control drops its tooltip.
    static LAID_OUT: RefCell<HashMap<u64, HashSet<String>>> = RefCell::new(HashMap::new());
}

fn window_key(window: &Window) -> u64 {
    window.window_handle().window_id().as_u64()
}

fn mark_laid_out(key: &str, window: &Window) {
    LAID_OUT.with(|windows| {
        windows.borrow_mut().entry(window_key(window)).or_default().insert(key.to_owned());
    });
}

/// Whether `key` is in `window`'s last laid-out set.
pub(crate) fn laid_out(key: &str, window: &Window) -> bool {
    LAID_OUT.with(|windows| windows.borrow().get(&window_key(window)).is_some_and(|keys| keys.contains(key)))
}

/// Starts collecting the keys `window` lays out in its new frame.
pub(crate) fn reset_laid_out(window: &Window) {
    LAID_OUT.with(|windows| {
        windows.borrow_mut().remove(&window_key(window));
    });
}

/// Drops a closed window's laid-out keys and hovered controls.
pub(crate) fn forget_window(id: u64) {
    LAID_OUT.with(|windows| {
        windows.borrow_mut().remove(&id);
    });
    HOVERED.with(|hovered| {
        hovered.borrow_mut().retain(|held| held.window != id);
    });
}

/// Drops `window`'s hovered controls that were not laid out in its last frame.
pub(crate) fn forget_stale_hovered(window: &Window) {
    let id = window_key(window);
    LAID_OUT.with(|windows| {
        let windows = windows.borrow();
        let keys = windows.get(&id);
        HOVERED.with(|hovered| {
            hovered.borrow_mut().retain(|held| held.window != id || keys.is_some_and(|keys| keys.contains(&held.key)));
        });
    });
}

fn set_hovered(hover: Hover) {
    HOVERED.with(|h| {
        let mut held = h.borrow_mut();
        match held.iter_mut().find(|other| other.key == hover.key) {
            Some(other) => *other = hover,
            None => held.push(hover),
        }
    });
}

/// Drops a control's hover. A control inside another, such as a row's close
/// button, leaves the one around it to be found next.
pub(crate) fn forget(key: &str) {
    HOVERED.with(|h| h.borrow_mut().retain(|held| held.key != key));
}

pub(crate) fn hovered(window: &Window) -> Option<Hover> {
    let id = window_key(window);
    HOVERED.with(|h| h.borrow().iter().rev().find(|held| held.window == id).cloned())
}

/// Wraps `element` so its tooltip is anchored to it. `key` identifies the
/// control between frames.
fn wrapper(
    element: impl IntoElement + 'static,
    key: SharedString,
    measure: Option<MeasuredAnchor>,
    hovered_with: impl Fn(&Window, Bounds<Pixels>, bool) + 'static,
) -> Stateful<Div> {
    let bounds = measure.unwrap_or_default();
    let measured = bounds.clone();
    let laid_out_key = key.clone();
    div()
        .flex_shrink_0()
        .on_children_prepainted(move |children, window, _| {
            measured.set(visible_anchor(&children, window));
            mark_laid_out(&laid_out_key, window);
        })
        .child(element)
        .id(SharedString::from(format!("tip:{key}")))
        .on_hover(move |is_hovered, window, _| {
            if *is_hovered {
                if let Some(bounds) = bounds.get() {
                    hovered_with(window, bounds, true);
                }
            } else {
                hovered_with(window, Bounds::default(), false);
            }
            // Nothing else redraws for a hover alone.
            window.refresh();
        })
}

fn visible_anchor(children: &[Bounds<Pixels>], window: &Window) -> Option<Bounds<Pixels>> {
    clipped_anchor(*children.first()?, window.content_mask().bounds)
}

fn clipped_anchor(bounds: Bounds<Pixels>, mask: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let bounds = bounds.intersect(&mask);
    (!bounds.is_empty()).then_some(bounds)
}

/// Wraps `element` so its tooltip is anchored to it: `label` with the keys
/// that do the same, on `side` of the control.
pub(crate) fn anchor(
    element: impl IntoElement + 'static,
    key: impl Into<SharedString>,
    label: impl Into<SharedString>,
    hint: Option<String>,
    side: Side,
    theme: &Theme,
) -> Stateful<Div> {
    let key: SharedString = key.into();
    let body = Body::Text { label: label.into(), hint: hint.map(Into::into) };
    anchor_card(element, key, body, side, theme, None)
}

/// Anchors a pane card to a toolbar tab.
pub(crate) fn anchor_tab(
    element: impl IntoElement + 'static,
    key: impl Into<SharedString>,
    title: SharedString,
    window: SharedString,
    side: Side,
    theme: &Theme,
) -> Stateful<Div> {
    anchor_card(element, key, Body::ToolbarTab { title, window }, side, theme, None)
}

/// Wraps a sidebar row that can show a pane's live program reports.
pub(crate) fn anchor_sidebar_tab(
    element: impl IntoElement + 'static,
    key: impl Into<SharedString>,
    tab: crate::tab_card::Tab,
    side: Side,
    theme: &Theme,
    measured: Option<MeasuredAnchor>,
) -> Stateful<Div> {
    anchor_card(element, key, Body::SidebarTab(tab), side, theme, measured)
}

/// Wraps an Activity row so its card is anchored to it, with the same delay
/// and dismissal as a tab's.
pub(crate) fn anchor_activity(
    element: impl IntoElement + 'static,
    key: impl Into<SharedString>,
    row: crate::tab_card::ActivityRow,
    side: Side,
    theme: &Theme,
) -> Stateful<Div> {
    anchor_card(element, key, Body::Activity(row), side, theme, None)
}

fn anchor_card(
    element: impl IntoElement + 'static,
    key: impl Into<SharedString>,
    body: Body,
    side: Side,
    theme: &Theme,
    measure: Option<MeasuredAnchor>,
) -> Stateful<Div> {
    let key: SharedString = key.into();
    let colors = Colors::of(theme);
    let on_hover_key = key.clone();
    let tooltip_key = key.clone();
    wrapper(element, key, measure, move |window, bounds, is_hovered| {
        if is_hovered {
            set_hovered(Hover {
                key: tooltip_key.to_string(),
                bounds,
                body: body.clone(),
                side,
                colors,
                window: window_key(window),
            });
        } else {
            forget(&on_hover_key);
        }
    })
}

/// A tooltip that is prepared only while its control was laid out in this frame.
struct Gated {
    inner: AnyElement,
    key: String,
}

/// Wraps a tooltip so a control that has left the tree takes its tooltip with it.
pub(crate) fn gated(element: AnyElement, key: String) -> AnyElement {
    Gated { inner: element, key }.into_any_element()
}

impl Element for Gated {
    type RequestLayoutState = ();
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if laid_out(&self.key, window) {
            self.inner.prepaint(window, cx);
            true
        } else {
            forget(&self.key);
            window.on_next_frame(|window, _| window.refresh());
            false
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *prepaint {
            self.inner.paint(window, cx);
        }
    }
}

/// A tooltip's label and keys, shaped and ready to place.
pub(crate) struct Card {
    label: ShapedLine,
    hint: Option<crate::keycaps::Keycaps>,
    pub size: Size<Pixels>,
}

impl Card {
    pub(crate) fn new(label: &str, hint: Option<&str>, show: f32, theme: &Theme, window: &mut Window) -> Self {
        let label_line = {
            let run = ui_run(label, alpha(theme.text, show), FontWeight::NORMAL);
            window.text_system().shape_line(label.into(), px(12.0), &[run], None)
        };
        let hint_line = hint.map(|h| crate::keycaps::Keycaps::new(h, alpha(theme.muted, show), window));
        let gap = if hint_line.is_some() { 10.0 } else { 0.0 };
        let w = label_line.width.as_f32() + gap + hint_line.as_ref().map_or(0.0, |l| l.width.as_f32()) + 18.0;
        Self { label: label_line, hint: hint_line, size: size(px(w), px(HEIGHT)) }
    }

    pub(crate) fn paint(
        &self,
        placement: Placement,
        show: f32,
        ground: u32,
        edge: u32,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The card starts a shade nearer its control and moves away as it
        // fades in.
        let lift = if placement.side == Side::Above { 4.0 * (1.0 - show) } else { -4.0 * (1.0 - show) };
        let b = Bounds { origin: placement.origin + point(px(0.0), px(lift)), size: self.size };
        let shadow = BoxShadow {
            color: alpha(0x000000, 0.30 * show),
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
            inset: false,
        };
        window.paint_drop_shadows(b, Corners::all(px(7.0)), &[shadow]);
        window.paint_quad(quad(
            b,
            px(7.0),
            alpha(ground, 0.98 * show),
            px(1.0),
            alpha(edge, 0.45 * show),
            BorderStyle::Solid,
        ));
        let _ =
            self.label.paint(point(b.origin.x + px(9.0), b.origin.y), px(HEIGHT), TextAlign::Left, None, window, cx);
        if let Some(keys) = &self.hint {
            let at = point(b.right() - px(9.0) - keys.width, b.origin.y + px((HEIGHT - crate::keycaps::HEIGHT) / 2.0));
            keys.paint(at, window, cx);
        }
    }
}

/// One line of a card: the glyph its row shows, and the two things it says
/// about the row's subject.
pub(crate) struct Line {
    pub icon: AnyElement,
    pub text: SharedString,
    /// Muted, after the text; the directory a pane's shell is in, for one.
    pub detail: Option<SharedString>,
    /// How far along a program is, at the line's trailing edge with a pie.
    pub progress: Option<u8>,
    /// Drawn in the muted ink, as the message and directory under a process.
    pub soft: bool,
}

/// A card with a title over one line per subject: a tab's panes, and later
/// the rows of another list. It measures itself when it is made, so its
/// caller can place it with `place` before it draws.
pub(crate) struct List {
    title: SharedString,
    lines: Vec<Line>,
    pub size: Size<Pixels>,
}

const LIST_PAD_X: f32 = 10.0;
const LIST_PAD_Y: f32 = 8.0;
const LIST_TITLE_H: f32 = 19.0;
pub(crate) const LIST_LINE_H: f32 = 19.0;
pub(crate) const LIST_ICON_HEIGHT: f32 = 16.0;
const LIST_GAP: f32 = 7.0;
const LIST_TITLE_SIZE: f32 = 12.5;
const LIST_SIZE: f32 = 12.0;
/// The widest a percentage can be, and the pie drawn after it.
const LIST_PERCENT: &str = "100%";
const LIST_PROGRESS_GAP: f32 = 5.0;
const LIST_PIE: f32 = 14.0;
/// Room for a shaped width and the box that draws it to differ by a hair.
const LIST_SLACK: f32 = 2.0;
const LIST_BORDER: f32 = 1.0;
pub(crate) const LIST_VERTICAL_INSET: Pixels = px(2.0 * (LIST_PAD_Y + LIST_BORDER));

impl List {
    pub(crate) fn new(title: SharedString, lines: Vec<Line>, show: f32, theme: &Theme, window: &mut Window) -> Self {
        let shape = |text: &str, weight, c: Hsla, window: &mut Window| {
            let run = ui_run(text, c, weight);
            window.text_system().shape_line(text.to_owned().into(), px(LIST_SIZE), &[run], None).width.as_f32()
        };
        let title_w = {
            let run = ui_run(&title, alpha(theme.text, show), FontWeight::SEMIBOLD);
            window.text_system().shape_line(title.clone(), px(LIST_TITLE_SIZE), &[run], None).width.as_f32()
        };
        let percent_w = shape(LIST_PERCENT, FontWeight::NORMAL, alpha(theme.muted, show), window);
        let mut widest: f32 = title_w;
        for line in &lines {
            let ink = if line.soft { alpha(theme.muted, show) } else { alpha(theme.text, show) };
            let icon = crate::marks::tile_paint::dimensions(LIST_ICON_HEIGHT);
            let mut w = icon.width.as_f32() + LIST_GAP + shape(&line.text, FontWeight::NORMAL, ink, window);
            if let Some(detail) = &line.detail {
                w += LIST_GAP + shape(detail, FontWeight::NORMAL, alpha(theme.muted, show), window);
            }
            if line.progress.is_some() {
                w += LIST_GAP + percent_w + LIST_PROGRESS_GAP + LIST_PIE;
            }
            widest = widest.max(w);
        }
        let h = LIST_VERTICAL_INSET + px(LIST_TITLE_H + lines.len() as f32 * LIST_LINE_H);
        let w = 2.0 * (LIST_PAD_X + LIST_BORDER) + widest + LIST_SLACK;
        Self { title, lines, size: size(px(w), h) }
    }

    /// The card itself, with its top left corner at `origin`.
    pub(crate) fn element(self, origin: Point<Pixels>, show: f32, theme: &Theme) -> AnyElement {
        let text = alpha(theme.text, show);
        let title = div()
            .h(px(LIST_TITLE_H))
            .flex()
            .items_center()
            .text_size(px(LIST_TITLE_SIZE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(text)
            .whitespace_nowrap()
            .child(self.title);
        let lines = self.lines.into_iter().map(|line| line.element(show, theme));
        list_surface(origin, self.size, show, theme).child(title).children(lines).into_any_element()
    }
}

impl Line {
    pub(crate) fn element(self, show: f32, theme: &Theme) -> Div {
        let muted = alpha(theme.muted, show);
        let ink = if self.soft { muted } else { alpha(theme.text, show) };
        div()
            .h(px(LIST_LINE_H))
            .flex()
            .items_center()
            .gap(px(LIST_GAP))
            .text_size(px(LIST_SIZE))
            .child({
                let icon = crate::marks::tile_paint::dimensions(LIST_ICON_HEIGHT);
                div().w(icon.width).h(icon.height).flex_shrink_0().opacity(show).child(self.icon)
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(LIST_GAP))
                    .child(div().flex_shrink_0().max_w_full().truncate().text_color(ink).child(self.text))
                    .children(self.detail.map(|detail| div().min_w_0().truncate().text_color(muted).child(detail))),
            )
            .children(self.progress.map(|percent| {
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(LIST_PROGRESS_GAP))
                    .text_color(muted)
                    .child(format!("{percent}%"))
                    .child(crate::chrome::progress_pie(f32::from(percent) / 100.0, color(theme.ok)))
            }))
    }
}

pub(crate) fn list_surface(origin: Point<Pixels>, size: Size<Pixels>, show: f32, theme: &Theme) -> Div {
    div()
        .absolute()
        .left(origin.x)
        .top(origin.y)
        .w(size.width)
        .h(size.height)
        .flex()
        .flex_col()
        .px(px(LIST_PAD_X))
        .py(px(LIST_PAD_Y))
        .rounded(px(7.0))
        .overflow_hidden()
        .bg(alpha(theme.raised, 0.98 * show))
        .border_1()
        .border_color(alpha(theme.faint, 0.45 * show))
        .shadow(vec![BoxShadow {
            color: alpha(0x000000, 0.30 * show),
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
            inset: false,
        }])
}

/// Draws a card of `title` over `lines` against `anchor`: measured, placed on
/// `side` of its control and kept inside `stage`. A tab's card is one of
/// these, and a list of rows elsewhere can be another.
#[allow(clippy::too_many_arguments)]
pub(crate) fn list_card(
    title: impl Into<SharedString>,
    lines: Vec<Line>,
    anchor: Bounds<Pixels>,
    side: Side,
    stage: Bounds<Pixels>,
    show: f32,
    theme: &Theme,
    window: &mut Window,
) -> AnyElement {
    let card = List::new(title.into(), lines, show, theme, window);
    let placed = place(anchor, card.size, stage, side);
    card.element(placed.origin - stage.origin, show, theme)
}

/// Fades a tooltip in over its first moment.
pub(crate) fn show_for(rest: f32, motion: crate::motion::Style) -> Option<f32> {
    if rest < 0.0 {
        return None;
    }
    Some(if motion == crate::motion::Style::Off { 1.0 } else { crate::motion::ease_out_cubic(rest / FADE) })
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Bounds, Pixels, point, px, size};

    use super::{Side, clipped_anchor, place, sidebar_card_bounds, sidebar_card_contains};

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    #[test]
    fn a_sidebar_card_stays_inside_the_window_and_bridges_the_gap_on_either_side() {
        let stage = b(0.0, 0.0, 460.0, 320.0);
        for (row, side, gap_x) in
            [(b(8.0, 10.0, 180.0, 28.0), Side::Right, 190.0), (b(272.0, 10.0, 180.0, 28.0), Side::Left, 270.0)]
        {
            let bounds = sidebar_card_bounds(row, size(px(300.0), px(380.0)), stage, side);
            assert!(stage.contains(&bounds.origin));
            assert!(bounds.right() < stage.right() && bounds.bottom() < stage.bottom());
            assert!(sidebar_card_contains(row, bounds, point(px(gap_x), px(20.0))));
            assert!(!sidebar_card_contains(row, bounds, point(px(gap_x), px(45.0))));
        }
    }

    #[test]
    fn a_hover_in_an_inset_frame_hits_only_the_visible_part_of_its_anchor() {
        let stage = b(21.0, 21.0, 460.0, 320.0);
        let anchor = clipped_anchor(b(30.0, 23.0, 120.0, 30.0), b(21.0, 39.0, 460.0, 250.0)).unwrap();
        assert!(anchor.contains(&point(px(70.0), px(45.0))));
        assert!(!anchor.contains(&point(px(70.0), px(34.0))));
        let tip = place(anchor, size(px(100.0), px(24.0)), stage, Side::Below);
        assert_eq!(tip.origin, point(px(40.0), px(59.0)));
        assert_eq!(tip.origin - stage.origin, point(px(19.0), px(38.0)));
    }

    #[test]
    fn a_sidebar_card_tracks_a_row_in_an_inset_frame() {
        let stage = b(20.0, 20.0, 460.0, 320.0);
        let row = b(28.0, 30.0, 180.0, 28.0);
        let card = sidebar_card_bounds(row, size(px(232.0), px(160.0)), stage, Side::Right);
        assert_eq!(card.origin - stage.origin, point(px(194.0), px(10.0)));
        assert!(sidebar_card_contains(row, card, point(px(210.0), px(40.0))));
        assert!(sidebar_card_contains(row, card, point(px(220.0), px(70.0))));
    }

    #[test]
    fn a_tooltip_centres_under_its_control() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let got = place(b(300.0, 100.0, 40.0, 30.0), size(px(100.0), px(24.0)), stage, Side::Below);
        assert_eq!(got.origin, point(px(270.0), px(136.0)));
        assert_eq!(got.side, Side::Below);
    }

    #[test]
    fn a_tooltip_shifts_inward_at_each_edge() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let at_left = place(b(0.0, 100.0, 20.0, 30.0), size(px(100.0), px(24.0)), stage, Side::Below);
        assert_eq!(at_left.origin.x, px(4.0));
        let at_right = place(b(780.0, 100.0, 20.0, 30.0), size(px(100.0), px(24.0)), stage, Side::Below);
        assert_eq!(at_right.origin.x, px(800.0 - 100.0 - 4.0));
    }

    #[test]
    fn a_tooltip_flips_above_when_there_is_no_room_below() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let got = place(b(300.0, 560.0, 40.0, 30.0), size(px(100.0), px(24.0)), stage, Side::Below);
        assert_eq!(got.side, Side::Above);
        assert_eq!(got.origin.y, px(560.0 - 6.0 - 24.0));
    }

    #[test]
    fn tabs_below_place_a_tooltip_above_its_control() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let got = place(b(300.0, 300.0, 40.0, 30.0), size(px(100.0), px(24.0)), stage, Side::Above);
        assert_eq!(got.side, Side::Above);
        assert_eq!(got.origin.y, px(300.0 - 6.0 - 24.0));
    }

    #[test]
    fn a_control_at_the_very_top_still_gets_a_tooltip_below() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let got = place(b(300.0, 0.0, 40.0, 30.0), size(px(100.0), px(24.0)), stage, Side::Above);
        assert_eq!(got.side, Side::Below);
        assert_eq!(got.origin.y, px(36.0));
    }

    #[test]
    fn a_card_beside_its_control_centres_on_its_height() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let row = b(0.0, 200.0, 200.0, 30.0);
        let got = place(row, size(px(120.0), px(80.0)), stage, Side::Right);
        assert_eq!(got.origin, point(px(206.0), px(175.0)));
        assert_eq!(got.side, Side::Right);
    }

    #[test]
    fn a_card_beside_a_sidebar_on_the_right_goes_to_the_rows_left() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let row = b(560.0, 200.0, 200.0, 30.0);
        let got = place(row, size(px(120.0), px(80.0)), stage, Side::Left);
        assert_eq!(got.origin, point(px(434.0), px(175.0)));
        assert_eq!(got.side, Side::Left);
    }

    #[test]
    fn a_card_beside_its_control_takes_the_other_side_when_it_has_no_room() {
        let stage = b(0.0, 0.0, 800.0, 600.0);
        let row = b(600.0, 200.0, 190.0, 30.0);
        let got = place(row, size(px(200.0), px(80.0)), stage, Side::Right);
        assert_eq!(got.side, Side::Left);
        assert_eq!(got.origin.x, px(600.0 - 6.0 - 200.0));
        let near_top = place(b(0.0, 4.0, 200.0, 30.0), size(px(120.0), px(80.0)), stage, Side::Right);
        assert_eq!(near_top.origin.y, px(4.0), "kept inside the window's ends");
    }
}
