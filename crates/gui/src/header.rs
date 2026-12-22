//! The bar across the top of a pane: what runs in it on the left, and
//! buttons to split, float, zoom and close it on the right. Floating cards
//! wear the same bar with their own buttons and can be dragged by it.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};
use rex_core::{program::Program, view::Window as RexWindow};

use crate::{
    icons::{self, IconName},
    marks::tile_paint::{self, ProgramTile},
    motion::{Feel, Spring},
    settings::{HeaderMode, TabIconColor},
    split::{Float, Placement},
    stage::{PaneFade, Paper, RADIUS, paper_mask, program_header_bg, ready_terminal_frame},
    theme::{Theme, alpha, color},
    workspace::{Command, Drag, Workspace},
};

/// Height of the bar, on tiled panes and floating cards alike.
pub const HEADER: f32 = 28.0;
/// The bar's button grid, which the window controls share so that the two
/// line up wherever they meet.
pub(crate) const BTN: f32 = 22.0;
pub(crate) const BTN_PITCH: f32 = 24.0;
pub(crate) const BTN_INSET: f32 = 4.0;
/// Corner radius of a button on that grid.
pub(crate) const BTN_RADIUS: f32 = 6.0;
/// The bar is slimmer than the toolbar, so its icons are a size down from
/// the toolbar's.
const ICON: f32 = crate::icons::COMPACT;
/// How far below the bar a pointer still reveals a bar shown on hover, so
/// it can be reached from the text without a precise aim.
const HOVER_SLACK: f32 = 10.0;
/// How long Reveal Pane Header keeps a hidden bar up once the pointer
/// isn't on it.
const REVEAL: Duration = Duration::from_millis(2600);
const TITLE_SIZE: f32 = 12.5;
const TITLE_TILE_HEIGHT: f32 = 16.0;
const TITLE_ICON_PAD: f32 = 8.0;
/// The icon slot's width, in whole even logical pixels, so the tile's centre
/// and the drag handle over it land on a whole pixel at 1x.
const TITLE_TILE_WIDTH: f32 = (TITLE_TILE_HEIGHT * tile_paint::ASPECT / 2.0).ceil() * 2.0;
const TITLE_START: f32 = TITLE_ICON_PAD + TITLE_TILE_WIDTH + 3.0;
const TITLE_MIN: f32 = TITLE_TILE_WIDTH + 2.0;
/// Where the pill that drags a pane starts, from the title's left edge.
const PILL_INSET: f32 = 6.0;
pub(crate) const UI_FONT: &str = ".SystemUIFont";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HeaderBtn {
    SplitRight,
    SplitDown,
    Float,
    Zoom,
    Close,
    Minimize,
    Dock,
}

mod accessibility;
pub(crate) use accessibility::{HeaderAction, HeaderNode};
pub(crate) mod title;
use title::HeaderTitle;
#[cfg(test)]
mod window_controls_tests;

use HeaderBtn::{Close, Dock, Float as FloatButton, Minimize, SplitDown, SplitRight, Zoom};

#[derive(Default)]
pub(crate) struct TitleHover {
    tracking: bool,
    pub(crate) painted: Option<(String, TitleArea)>,
    rest: Option<(String, Instant)>,
}

impl TitleHover {
    pub(crate) fn track(&mut self, tracking: bool) -> bool {
        self.rest.take_if(|_| !tracking);
        std::mem::replace(&mut self.tracking, tracking) != tracking
    }
}

pub(crate) struct TitleArea {
    icon: Option<Bounds<Pixels>>,
    text: Option<Bounds<Pixels>>,
}

impl TitleArea {
    fn contains(&self, at: Point<Pixels>) -> bool {
        [self.icon, self.text].into_iter().flatten().any(|r| r.contains(&at))
    }

    fn bounds(&self) -> Option<Bounds<Pixels>> {
        match (self.icon, self.text) {
            (Some(icon), Some(text)) => Some(icon.union(&text)),
            (icon, text) => icon.or(text),
        }
    }
}

const TILED: &[HeaderBtn] = &[SplitRight, SplitDown, FloatButton, Zoom, Close];
const ZOOMED: &[HeaderBtn] = &[Zoom, Close];
const PANE_WINDOW: &[HeaderBtn] = &[SplitRight, SplitDown, Close];
const FLOATING: &[HeaderBtn] = &[SplitRight, SplitDown, Dock, Zoom, Minimize, Close];

impl HeaderBtn {
    pub fn label(self, zoomed: bool) -> &'static str {
        match self {
            Self::SplitRight => "Split Right",
            Self::SplitDown => "Split Down",
            Self::Float => "Float Pane",
            Self::Zoom if zoomed => "Restore Pane",
            Self::Zoom => "Zoom Pane",
            Self::Close => "Close Pane",
            Self::Minimize => "Minimize Floating Window",
            Self::Dock => "Dock Pane",
        }
    }

    pub fn hint(self, keys: &crate::keybind::Keymap) -> Option<String> {
        match self {
            Self::SplitRight => keys.hint(&Command::SplitRight),
            Self::SplitDown => keys.hint(&Command::SplitDown),
            Self::Float | Self::Dock => keys.hint(&Command::FloatPane),
            Self::Zoom => keys.hint(&Command::Zoom),
            Self::Close => keys.hint(&Command::ClosePane),
            Self::Minimize => keys.hint(&Command::MinimizePane),
        }
    }
}

/// A floating card covers tiled panes even in the gaps between its own panes.
#[derive(Clone, Copy)]
enum Surface<'a> {
    Tiled(&'a str),
    Floating(&'a Float),
}

impl<'a> Surface<'a> {
    fn key(&self) -> &'a str {
        match self {
            Self::Tiled(block) => block,
            Self::Floating(f) => &f.layer,
        }
    }
}

fn surface_at<'a>(
    placement: &'a Placement,
    drawn: &'a [(String, Bounds<Pixels>)],
    p: Point<Pixels>,
    shelf: &crate::float_shelf::FloatShelf,
    raised: Option<&str>,
) -> Option<(Surface<'a>, Bounds<Pixels>)> {
    if let Some((f, bounds)) = crate::float_resize::topmost_at(placement, drawn, p, shelf) {
        return Some((Surface::Floating(f), bounds));
    }
    if let Some(raised) = raised
        && let Some((b, r)) = drawn.iter().find(|(b, r)| b == raised && r.contains(&p))
    {
        return Some((Surface::Tiled(b), *r));
    }
    drawn.iter().rev().find_map(|(block, bounds)| {
        (bounds.contains(&p) && placement.float_of(block).is_none()).then_some((Surface::Tiled(block), *bounds))
    })
}

/// The bar along the top of `b`.
pub fn bar(b: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds { size: size(b.size.width, px(HEADER)), ..b }
}

fn sliding_bar(r: Bounds<Pixels>, shown: f32) -> Option<Bounds<Pixels>> {
    if shown <= 0.001 {
        return None;
    }
    let mut hb = bar(r);
    hb.origin.y -= px((1.0 - shown) * HEADER * 0.5);
    Some(hb)
}

/// Where each of `btns` sits in `bar`, packed against its right end.
fn button_rects(bar: Bounds<Pixels>, btns: &[HeaderBtn]) -> Vec<(HeaderBtn, Bounds<Pixels>)> {
    if btns.is_empty() || bar.size.width <= px(0.0) {
        return Vec::new();
    }
    let y = bar.origin.y + px((HEADER - BTN) / 2.0);
    let n = btns.len() as f32;
    // Keep all controls inside a narrow card without dropping any actions.
    let inset = BTN_INSET.min(bar.size.width.as_f32() / 4.0);
    let scale = ((bar.size.width.as_f32() - 2.0 * inset) / (BTN + (n - 1.0) * BTN_PITCH)).clamp(0.0, 1.0);
    btns.iter()
        .enumerate()
        .map(|(i, b)| {
            let x = bar.right() - px(inset + (BTN + (n - 1.0 - i as f32) * BTN_PITCH) * scale);
            (*b, Bounds { origin: point(x, y), size: size(px(BTN * scale), px(BTN)) })
        })
        .collect()
}

/// Space a tiled pane keeps above its grid for the bar. Only an always
/// shown bar takes room; on hover or on request it lies over the text, so
/// the terminal doesn't reflow every time the pointer passes.
pub fn tiled_inset(mode: HeaderMode) -> f32 {
    if mode == HeaderMode::Always { HEADER } else { 0.0 }
}

/// Space reserved for the header of a floating card, or zero for a tiled pane.
pub fn float_header_inset(placement: &Placement, block: &str, r: Bounds<Pixels>) -> f32 {
    placement
        .float_of(block)
        .map_or(0.0, |f| (f.bounds.origin.y.as_f32() + HEADER - r.origin.y.as_f32()).clamp(0.0, HEADER))
}

/// Space above `block`'s grid: a floating card's bar over its top panes,
/// or a tiled pane's own bar.
pub fn pane_inset(placement: &Placement, block: &str, r: Bounds<Pixels>, mode: HeaderMode) -> f32 {
    if placement.float_of(block).is_some() { float_header_inset(placement, block, r) } else { tiled_inset(mode) }
}

/// A header button under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct BtnHit {
    /// The tiled block, or the floating layer, whose bar it's on.
    pub key: String,
    /// The block it acts on.
    pub block: String,
    pub btn: HeaderBtn,
    pub bounds: Bounds<Pixels>,
    pub enabled: bool,
    pub float: bool,
}

/// What a tab's layout allows its header buttons to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allow {
    pub panes: usize,
    pub zoomed: bool,
}

impl Allow {
    fn for_block(window: Option<RexWindow<'_>>, block: &str) -> Self {
        Self {
            panes: window.map_or(0, |w| w.blocks().count()),
            zoomed: window.is_some_and(|w| {
                w.tiled_zoomed_block_id() == Some(block) || w.fullscreen_zoomed_block_id() == Some(block)
            }),
        }
    }

    fn tiled_buttons(self) -> &'static [HeaderBtn] {
        if self.zoomed { ZOOMED } else { TILED }
    }

    /// Float, Zoom and Close have nothing to do for a tab's only tiled pane.
    pub fn enabled(self, btn: HeaderBtn) -> bool {
        match btn {
            HeaderBtn::Zoom => self.panes > 1 || self.zoomed,
            HeaderBtn::Float | HeaderBtn::Close => self.panes > 1,
            _ => true,
        }
    }
}

pub(crate) fn ui_run(text: &str, c: Hsla, weight: FontWeight) -> TextRun {
    TextRun {
        len: text.len(),
        font: Font { weight, ..font(UI_FONT) },
        color: c,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

fn button_icon(btn: HeaderBtn, zoomed: bool) -> crate::icons::IconName {
    use crate::icons::IconName;
    match btn {
        HeaderBtn::SplitRight => IconName::Columns2,
        HeaderBtn::SplitDown => IconName::Rows2,
        HeaderBtn::Float | HeaderBtn::Dock => IconName::Layers2,
        HeaderBtn::Zoom if zoomed => IconName::Minimize2,
        HeaderBtn::Zoom => IconName::Maximize2,
        HeaderBtn::Close => IconName::X,
        HeaderBtn::Minimize => IconName::Minus,
    }
}

fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a + (b.a - a.a) * t }
        .into()
}

/// How a button looks this frame.
struct Look {
    hover: f32,
    pressed: bool,
    enabled: bool,
    on: bool,
    /// How far the bar has come in.
    fade: f32,
}

/// Contrast is assessed at full reveal; during the slide both paper and ink fade in.
#[derive(Clone, Copy)]
pub(crate) struct HeaderBackdrop {
    grounds: [u32; 2],
    pub veil: Option<(u32, f32)>,
}

impl HeaderBackdrop {
    pub fn solid(paper: u32) -> Self {
        Self { grounds: [paper; 2], veil: None }
    }

    pub fn translucent(paper: u32, chrome: u32, opacity: f32) -> Self {
        // The desktop behind the window is unknown. Bound it by black and
        // white rather than assuming the chrome behind the paper is opaque.
        let mix = crate::contrast::mix;
        let grounds = [0, 0xffffff].map(|desktop| mix(mix(desktop, chrome, opacity), paper, opacity));
        Self { grounds, veil: None }
    }

    fn with_wash(self, rgb: u32, alpha: f32) -> Self {
        Self { grounds: self.grounds.map(|bg| crate::contrast::mix(bg, rgb, alpha)), ..self }
    }

    fn ratio(self, ink: Hsla) -> f32 {
        use crate::contrast::{luminance, mix};
        let rgb = ink.to_rgb();
        let channel = |v: f32| (255.0 * v).round() as u32;
        let fg = (channel(rgb.r) << 16) | (channel(rgb.g) << 8) | channel(rgb.b);
        // The veil goes over the whole card, including the foreground ink.
        let dim = |c| self.veil.map_or(c, |(color, amount)| mix(c, color, amount));
        let measure = |bg| {
            let ink = luminance(dim(mix(bg, fg, ink.a))) + 0.05;
            let bg = luminance(dim(bg)) + 0.05;
            (ink >= bg, ink.max(bg) / ink.min(bg))
        };
        let (light, low) = measure(self.grounds[0]);
        let (light_on_white, high) =
            if self.grounds[0] == self.grounds[1] { (light, low) } else { measure(self.grounds[1]) };
        // If their brightness crosses, some desktop between the extremes
        // will make the ink and its ground equally bright.
        if light == light_on_white { low.min(high) } else { 1.0 }
    }
}

fn header_ink(ink: Hsla, ground: Option<HeaderBackdrop>, minimum: f32) -> Hsla {
    let Some(bg) = ground else { return ink };
    if bg.ratio(ink) >= minimum {
        return ink;
    }
    let fallback = Theme::on_color(bg.grounds[0]);
    if (bg.veil.is_none() && bg.grounds[0] == bg.grounds[1]) || bg.ratio(fallback) >= minimum {
        return fallback;
    }
    // Dimming both candidates can change which fallback has better contrast.
    let (light, dark) = (Theme::on_color(0), Theme::on_color(0xffffff));
    if bg.ratio(light) > bg.ratio(dark) { light } else { dark }
}

/// The wash a hovered **Close** button paints at full hover, in
/// `theme.danger`. The pane header and both tab close buttons share it.
pub(crate) const CLOSE_HOVER_WASH: f32 = HOVER_WASH * DANGER_BOOST;
const HOVER_WASH: f32 = 0.12;
const DANGER_BOOST: f32 = 1.4;

fn paint_button(
    btn: HeaderBtn,
    b: Bounds<Pixels>,
    look: Look,
    theme: &Theme,
    contrast_bg: Option<HeaderBackdrop>,
    window: &mut Window,
    cx: &mut App,
) {
    let danger = btn == HeaderBtn::Close;
    let tone = if danger { theme.danger } else { theme.text };
    let rest = if look.enabled { alpha(theme.muted, 0.85) } else { alpha(theme.muted, 0.28) };
    let mut ink = mix(rest, color(tone), look.hover);
    let mut ground = contrast_bg;
    if look.on {
        let strength = if look.enabled { 1.0 } else { 0.35 };
        let wash = 0.18 * strength;
        window.paint_quad(fill(b, alpha(theme.accent, wash * look.fade)).corner_radii(px(BTN_RADIUS)));
        ground = ground.map(|bg| bg.with_wash(theme.accent, wash));
        ink = alpha(theme.accent, strength);
    }
    if look.hover > 0.001 || look.pressed {
        let strength = if look.pressed { 0.22 } else { HOVER_WASH * look.hover };
        let (tone, strength) = if danger { (theme.danger, strength * DANGER_BOOST) } else { (theme.text, strength) };
        window.paint_quad(fill(b, alpha(tone, strength * look.fade)).corner_radii(px(BTN_RADIUS)));
        ground = ground.map(|bg| bg.with_wash(tone, strength));
    }
    if look.enabled {
        ink = header_ink(ink, ground, 3.0);
    }
    ink.a *= look.fade;
    // A pressed button sinks by a pixel, the way a key goes down.
    let at = if look.pressed { Bounds { origin: b.origin + point(px(0.0), px(1.0)), ..b } } else { b };
    let icon_size = ICON.min(b.size.width.as_f32() * 0.85);
    crate::icons::paint(button_icon(btn, look.on), at, icon_size, ink, window, cx);
}

fn title_bar(hb: Bounds<Pixels>, lead: f32, toggle: Option<Bounds<Pixels>>) -> Bounds<Pixels> {
    let x = toggle.map_or(hb.origin.x + px(lead), |t| t.right() + px(4.0));
    Bounds { origin: point(x, hb.origin.y), size: size((hb.right() - x).max(px(0.0)), hb.size.height) }
}

fn title_max(title: Bounds<Pixels>, buttons: &[(HeaderBtn, Bounds<Pixels>)]) -> f32 {
    let end = buttons.first().map_or(title.right(), |(_, b)| b.origin.x);
    (end - title.origin.x).as_f32() - 16.0
}

fn title_icon(bar: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds {
        origin: bar.origin + point(px(TITLE_ICON_PAD), px(0.0)),
        size: size(px(TITLE_TILE_WIDTH), bar.size.height),
    }
}

fn drag_handle_rect(bar: Bounds<Pixels>, max: f32) -> Option<Bounds<Pixels>> {
    (max >= TITLE_MIN).then(|| Bounds {
        origin: title_icon(bar).center() - point(px(12.0), px(BTN / 2.0)),
        size: size(px(24.0), px(BTN)),
    })
}

/// The pill around a tiled pane's icon and title, or around the icon when only it fits.
fn drag_pill_rect(layout: &HeaderLayout, label: Option<&TitleLine>) -> Option<Bounds<Pixels>> {
    let Some(label) = label else {
        return drag_handle_rect(layout.title, layout.title_max());
    };
    let left = layout.title.left() + px(PILL_INSET);
    let mut right = label.at.x + label.line.width + px(TITLE_ICON_PAD);
    if let Some((_, button)) = layout.buttons.first() {
        right = right.min(button.left() - px(BTN_PITCH - BTN));
    }
    Some(Bounds::new(point(left, layout.title.center().y - px(BTN / 2.0)), size(right - left, px(BTN))))
}

fn pill_hit_area(bar: Bounds<Pixels>, pane: Bounds<Pixels>, pill: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(point(pill.left(), bar.top()), size(pill.size.width, bar.size.height)).intersect(&pane)
}

#[derive(Clone, Copy)]
enum TitleIcon {
    Glyph(IconName),
    Shell { name: IconName, ground: Hsla, edge: Hsla, ink: Hsla },
    Program(ProgramTile),
    Handle { bounds: Bounds<Pixels>, wash: Hsla, ink: Hsla },
}

impl TitleIcon {
    fn glyph(name: IconName) -> Self {
        Self::Glyph(name)
    }

    fn shell(name: IconName, theme: &Theme, fade: f32, active: bool) -> Self {
        Self::Shell {
            name,
            ground: alpha(theme.bg, fade),
            edge: tile_paint::neutral_edge(theme.text, active).opacity(fade),
            ink: alpha(if active { theme.text } else { theme.muted }, fade),
        }
    }

    fn paint(self, slot: Bounds<Pixels>, ink: Hsla, window: &mut Window, cx: &mut App) {
        let bounds = || tile_paint::centered(slot, tile_paint::dimensions(TITLE_TILE_HEIGHT), window);
        match self {
            Self::Glyph(name) => icons::paint(name, slot, ICON, ink, window, cx),
            Self::Shell { name, ground, edge, ink } => {
                let bounds = bounds();
                tile_paint::plate(bounds, ground, edge, window);
                icons::paint(name, bounds, tile_paint::shell_side(bounds), ink, window, cx);
            }
            Self::Program(tile) => {
                let bounds = bounds();
                tile.paint(bounds, window, cx);
            }
            Self::Handle { ink, .. } => icons::paint(IconName::Move, slot, ICON, ink, window, cx),
        }
    }
}

/// Paint the brand colours over the inactive pane's local veil.
pub(crate) struct HeaderArtwork {
    tile: ProgramTile,
    slot: Bounds<Pixels>,
    clip: ContentMask<Pixels>,
}

impl HeaderArtwork {
    pub(crate) fn paint(self, window: &mut Window, cx: &mut App) {
        window.with_content_mask(Some(self.clip), |window| {
            TitleIcon::Program(self.tile).paint(self.slot, self.tile.ink, window, cx);
        });
    }
}

struct MarkLook {
    focused: bool,
    fade: f32,
    show_artwork: bool,
}

impl MarkLook {
    fn icon(self, p: Program, theme: &Theme, setting: TabIconColor, pane_focused: bool) -> TitleIcon {
        let colour = crate::toolbar::icon_tinted(setting, true, pane_focused);
        let mut tile = ProgramTile::new(p, theme, colour, self.focused, self.show_artwork);
        tile.opacity = self.fade;
        TitleIcon::Program(tile)
    }
}

pub(crate) fn gallery_icon(
    theme: &Theme,
    mark: Option<&crate::activity::TabMark>,
    style: crate::toolbar::TabIconStyle,
) -> Div {
    use crate::activity::TabMark;
    let look = MarkLook { focused: true, fade: 1.0, show_artwork: true };
    let icon = match mark {
        Some(TabMark::Known(program)) => look.icon(*program, theme, style.tint, true),
        Some(TabMark::Shell(role)) => TitleIcon::shell(role.icon(), theme, 1.0, true),
        Some(TabMark::Block(view)) => TitleIcon::glyph(crate::block_view::icon(*view)),
        None => TitleIcon::shell(IconName::Terminal, theme, 1.0, true),
    };
    let ink = color(theme.text);
    div()
        .w(px(TITLE_TILE_WIDTH))
        .h(px(HEADER))
        .child(canvas(|_, _, _| (), move |slot, (), window, cx| icon.paint(slot, ink, window, cx)).size_full())
}

struct TitleLine {
    at: Point<Pixels>,
    line: ShapedLine,
    beside_icon: bool,
}

fn title_line(
    bar: Bounds<Pixels>,
    title: HeaderTitle<'_>,
    ink: [Hsla; 2],
    max: f32,
    reserve_icon: bool,
    window: &mut Window,
) -> Option<TitleLine> {
    let beside = max - TITLE_TILE_WIDTH - 1.0;
    // Without a drag pill, keep up to three em for the name before restoring the tile.
    let room = if reserve_icon && max >= TITLE_MIN { beside } else { beside.max(max.min(3.0 * TITLE_SIZE)) };
    let line = title.shape(room, ink, window)?;
    let beside_icon = line.width <= px(beside);
    let offset = if beside_icon { TITLE_START } else { TITLE_ICON_PAD };
    Some(TitleLine { at: bar.origin + point(px(offset), px(0.0)), line, beside_icon })
}

fn shows_title_icon(max: f32, label: Option<&TitleLine>) -> bool {
    max >= TITLE_MIN && label.is_none_or(|l| l.beside_icon)
}

fn title_area(
    bar: Bounds<Pixels>,
    label: Option<&TitleLine>,
    icon: TitleIcon,
    max: f32,
    clip: Bounds<Pixels>,
    window: &Window,
) -> TitleArea {
    let clipped = |bounds: Bounds<Pixels>| {
        let bounds = bounds.intersect(&clip);
        (!bounds.is_empty()).then_some(bounds)
    };
    let icon = shows_title_icon(max, label).then(|| {
        let slot = title_icon(bar);
        match icon {
            TitleIcon::Shell { .. } | TitleIcon::Program(_) => {
                tile_paint::centered(slot, tile_paint::dimensions(TITLE_TILE_HEIGHT), window)
            }
            TitleIcon::Glyph(_) | TitleIcon::Handle { .. } => {
                Bounds::new(slot.center() - point(px(ICON / 2.), px(ICON / 2.)), size(px(ICON), px(ICON)))
            }
        }
    });
    let text = label.map(|l| {
        let height = l.line.ascent + l.line.descent;
        let top = l.at.y + (bar.size.height - height) / 2.0;
        Bounds::new(point(l.at.x, top), size(l.line.width, height))
    });
    TitleArea { icon: icon.and_then(clipped), text: text.and_then(clipped) }
}

/// The icon and title at a bar's left, in no more than `max` width.
fn paint_title(
    bar: Bounds<Pixels>,
    label: Option<TitleLine>,
    icon: TitleIcon,
    ink: Hsla,
    max: f32,
    window: &mut Window,
    cx: &mut App,
) -> Option<HeaderArtwork> {
    if let TitleIcon::Handle { bounds, wash, .. } = icon {
        window.paint_quad(fill(bounds, wash).corner_radii(px(BTN / 2.0)));
    }
    if let Some(TitleLine { at, line, .. }) = &label {
        let _ = line.paint(*at, bar.size.height, TextAlign::Left, None, window, cx);
    }
    if !shows_title_icon(max, label.as_ref()) {
        return None;
    }
    let slot = title_icon(bar);
    match icon {
        TitleIcon::Program(tile) if tile.colour => Some(HeaderArtwork { tile, slot, clip: window.content_mask() }),
        _ => {
            icon.paint(slot, ink, window, cx);
            None
        }
    }
}

struct HeaderLayout {
    title: Bounds<Pixels>,
    toggle: Option<Bounds<Pixels>>,
    buttons: Vec<(HeaderBtn, Bounds<Pixels>)>,
}

impl HeaderLayout {
    fn title_max(&self) -> f32 {
        title_max(self.title, &self.buttons)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ShelfTitle<'a> {
    Block(&'a str),
    Lent(&'a str),
    Overflow(usize),
}

impl Workspace {
    fn header_mark(&self, block: &str, view: rex_core::block_view::View, look: MarkLook) -> Option<TitleIcon> {
        if view != rex_core::block_view::View::Terminal {
            return None;
        }
        use crate::activity::TabMark;
        let p = match self.activity.tab_mark(block) {
            Some(TabMark::Known(program)) => program,
            Some(TabMark::Block(_)) => return None,
            mark => {
                let name = match mark {
                    Some(TabMark::Shell(role)) => role.icon(),
                    _ => IconName::Terminal,
                };
                return Some(TitleIcon::shell(name, &self.theme, look.fade, look.focused));
            }
        };
        let setting = self.settings.tab_icon_color;
        // The tab's focused pane determines colour, not the shelf's representative or window focus.
        let pane_focused = setting == TabIconColor::ActivePanes
            && self.stage_tab().and_then(|tab| tab.focused_block_id()) == Some(block);
        Some(look.icon(p, &self.theme, setting, pane_focused))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_shelf_title(
        &self,
        r: Bounds<Pixels>,
        title: ShelfTitle<'_>,
        opacity: f32,
        show_artwork: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (title, icon) = match title {
            ShelfTitle::Block(block) => {
                let p = self.block_presentation(block);
                let look = MarkLook { focused: true, fade: opacity, show_artwork };
                let icon = self.header_mark(block, p.view, look).unwrap_or(TitleIcon::glyph(p.icon));
                (p.title, icon)
            }
            ShelfTitle::Lent(block) => (self.block_presentation(block).title, TitleIcon::glyph(IconName::ExternalLink)),
            ShelfTitle::Overflow(n) => (format!("+{n} more"), TitleIcon::glyph(IconName::Layers2)),
        };
        let bar = Bounds { size: size(r.size.width, r.size.height.min(px(30.0))), ..r };
        let max = r.size.width.as_f32() - 18.0;
        let ink = [self.theme.text, self.theme.muted].map(|rgb| alpha(rgb, opacity));
        let line = title_line(bar, HeaderTitle::plain(&title), ink, max, false, window);
        if let Some(artwork) = paint_title(bar, line, icon, ink[0], max, window, cx) {
            artwork.paint(window, cx);
        }
    }

    pub fn header_allow(&self, block: &str) -> Allow {
        Allow::for_block(self.stage_tab(), block)
    }

    /// Space above `block`'s grid when it's drawn at `r`.
    pub fn pane_inset(&self, block: &str, r: Bounds<Pixels>) -> f32 {
        pane_inset(&self.surface.placement, block, r, self.settings.pane_headers)
    }

    /// Whether the tiled `block`'s bar should be up now.
    fn header_wanted(&self, block: &str) -> bool {
        if self.resume_card_for(block) {
            return true;
        }
        let pressing = matches!(&self.surface.drag, Some(Drag::HeaderButton { key, .. }) if key == block);
        let revealed = self.surface.header_reveal.as_ref().is_some_and(|(b, at)| b == block && at.elapsed() < REVEAL);
        let hovered = self.surface.header_hover.as_deref() == Some(block);
        match self.settings.pane_headers {
            HeaderMode::Always => true,
            HeaderMode::Hover => hovered || pressing || revealed,
            HeaderMode::Hidden => pressing || revealed || (hovered && self.header_reveal_held(block)),
        }
    }

    /// A revealed bar stays while the pointer rests on it, past its time,
    /// until `expire_reveal` lets it go.
    fn header_reveal_held(&self, block: &str) -> bool {
        self.surface.header_reveal.as_ref().is_some_and(|(b, _)| b == block)
    }

    /// Whether `block`'s bar is up, or on its way up, for hit testing.
    pub fn header_live(&self, block: &str) -> bool {
        self.settings.pane_headers == HeaderMode::Always
            || self.surface.header_shown.get(block).is_some_and(|s| s.target() > 0.5)
    }

    pub(crate) fn painted_tiled_bar(&self, block: &str, r: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        let shown = if self.settings.pane_headers == HeaderMode::Always {
            1.0
        } else {
            self.surface.header_shown.get(block)?.value().clamp(0.0, 1.0)
        };
        sliding_bar(r, shown)
    }

    fn header_surface_at(&self, p: Point<Pixels>) -> Option<(Surface<'_>, Bounds<Pixels>)> {
        surface_at(
            &self.surface.placement,
            &self.surface.painted,
            p,
            &self.surface.float_shelf,
            self.surface.tiled_drop_presentation.raised(),
        )
    }

    pub(crate) fn hovered_pane_header(&self, pointer: Option<Point<Pixels>>) -> Option<&str> {
        self.header_surface_at(pointer?).map(|(surface, _)| surface.key())
    }

    /// The header button that hovering at `p` would reveal.
    pub fn button_at(&self, p: Point<Pixels>) -> Option<BtnHit> {
        let (surface, r) = self.header_surface_at(p)?;
        self.button_on(surface, r, p)
    }

    pub(crate) fn painted_button_at(&self, p: Point<Pixels>) -> Option<BtnHit> {
        // The frame and the current layout must agree on what the press targets.
        let hit = self.button_at(p)?;
        let painted = self.surface.painted_header_buttons.iter().find(|b| {
            b.key == hit.key
                && b.block == hit.block
                && b.float == hit.float
                && b.btn == hit.btn
                && b.bounds.contains(&p)
        })?;
        Some(BtnHit { enabled: painted.enabled && hit.enabled, ..painted.clone() })
    }

    fn record_painted_button(&mut self, mut hit: BtnHit, window: &Window) {
        hit.bounds = hit.bounds.intersect(&window.content_mask().bounds);
        if !hit.bounds.is_empty() {
            self.surface.painted_header_buttons.push(hit);
        }
    }

    fn button_on(&self, surface: Surface<'_>, r: Bounds<Pixels>, p: Point<Pixels>) -> Option<BtnHit> {
        let hb = bar(r);
        if !hb.contains(&p) {
            return None;
        }
        let hit = |layout: HeaderLayout| layout.buttons.into_iter().find(|(_, r)| r.contains(&p));
        let key = surface.key();
        match surface {
            Surface::Floating(f) => {
                let (btn, bounds) = hit(self.float_header_layout(hb, true))?;
                let block = self.float_target(f);
                Some(BtnHit {
                    key: key.to_owned(),
                    enabled: self.float_button_enabled(btn, &block),
                    block,
                    btn,
                    bounds,
                    float: true,
                })
            }
            Surface::Tiled(block) if self.header_live(block) => {
                let hb = self.painted_tiled_bar(block, r)?;
                let allow = self.header_allow(block);
                let (btn, bounds) = hit(self.tiled_header_layout(block, hb, Some(allow)))?;
                Some(BtnHit {
                    key: key.to_owned(),
                    block: block.to_owned(),
                    btn,
                    bounds,
                    enabled: allow.enabled(btn),
                    float: false,
                })
            }
            Surface::Tiled(_) => None,
        }
    }

    pub(crate) fn float_button_cursors(
        &self,
        frame: Bounds<Pixels>,
        float: &Float,
    ) -> impl Iterator<Item = (Bounds<Pixels>, CursorStyle)> {
        let block = self.float_target(float);
        self.float_header_layout(bar(frame), true).buttons.into_iter().map(move |(btn, bounds)| {
            let cursor =
                if self.float_button_enabled(btn, &block) { CursorStyle::PointingHand } else { CursorStyle::Arrow };
            (bounds.intersect(&frame), cursor)
        })
    }

    fn float_button_enabled(&self, btn: HeaderBtn, block: &str) -> bool {
        btn != HeaderBtn::Dock || self.tiled_anchor(block).is_some()
    }

    /// The block a floating card's buttons act on: its focused pane, or its first.
    pub fn float_target(&self, f: &Float) -> String {
        self.stage_focused_block()
            .filter(|id| f.blocks.iter().any(|block| block == id))
            .or_else(|| f.blocks.first().map(String::as_str))
            .unwrap_or_default()
            .to_owned()
    }

    /// The tiled pane whose bar is shown at `p`.
    pub fn header_at(&self, p: Point<Pixels>) -> Option<String> {
        let (Surface::Tiled(block), r) = self.header_surface_at(p)? else {
            return None;
        };
        (self.header_live(block) && bar(r).contains(&p)).then(|| block.to_owned())
    }

    /// Tracks the pointer for bars shown on hover and for button highlights.
    /// Returns whether anything changed.
    pub fn header_pointer(&mut self, p: Option<Point<Pixels>>, cx: &mut Context<Self>) -> bool {
        let unoccluded = |p: &Point<Pixels>| !self.surface.float_shelf.occludes_point(*p);
        let at = p.filter(unoccluded);
        let previous = self.surface.pointer.filter(unoccluded);
        let surface = at.and_then(|p| self.header_surface_at(p).map(|(s, r)| (s, r, p)));
        let old = self.hovered_pane_header(previous);
        let mut changed = surface.map(|(s, _, _)| s.key()) != old;
        if let Some((Surface::Tiled(block), _, p)) = surface
            && !changed
        {
            if let Some(area) = self.surface.painted_drag_pills.get(block) {
                changed |= area.contains(&p) != previous.is_some_and(|p| area.contains(&p));
            }
            if let Some((key, area)) = &self.surface.title_hover.painted {
                changed |= key == block && (area.contains(p) != previous.is_some_and(|p| area.contains(p)));
            }
        }
        let btn = surface.and_then(|(s, r, p)| self.button_on(s, r, p)).map(|h| (h.key, h.btn));
        self.surface.title_hover.rest.take_if(|_| changed);
        self.surface.pointer = p;
        changed |= self.refresh_header_hover(at);
        self.update_hovered_button(btn, cx) || changed
    }

    pub(crate) fn refresh_header_hover(&mut self, at: Option<Point<Pixels>>) -> bool {
        let zone = at.and_then(|p| {
            let (Surface::Tiled(block), r) = self.header_surface_at(p)? else { return None };
            let live = self.header_live(block);
            // The exit note moves down under a bar that is up, and must stay
            // reachable there. Where it rests, it must not call the bar.
            if self.note_hit(block, r).is_some_and(|b| b.contains(&p)) {
                return live.then(|| block.to_owned());
            }
            let reach = if live { HEADER + HOVER_SLACK } else { HEADER };
            (p.y < r.origin.y + px(reach)).then(|| block.to_owned())
        });
        let mut changed = self.expire_reveal();
        if zone != self.surface.header_hover {
            self.surface.header_hover = zone;
            changed = true;
        }
        changed
    }

    pub fn update_hovered_button(&mut self, btn: Option<(String, HeaderBtn)>, cx: &mut Context<Self>) -> bool {
        if btn == self.surface.hovered_btn {
            return false;
        }
        self.surface.hovered_btn = btn;
        self.surface.btn_hover_at = Instant::now();
        if self.surface.hovered_btn.is_some() {
            self.wake_header_tooltip(cx);
        }
        true
    }

    fn wake_header_tooltip(&self, cx: &mut Context<Self>) {
        // The tooltip comes up after a rest, which nothing else redraws for.
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(crate::tooltip::DELAY).await;
            key.update(&this, cx, |ws, cx| ws.redraw_entered_stage(cx));
        })
        .detach();
    }

    /// Shows the focused pane's bar for a moment when bars are hidden or
    /// shown on hover.
    pub fn reveal_header(&mut self, cx: &mut Context<Self>) {
        let Some(block) = self.target_block() else { return };
        if self.settings.pane_headers == HeaderMode::Always || self.surface.placement.float_of(&block).is_some() {
            return;
        }
        self.surface.header_reveal = Some((block, Instant::now()));
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REVEAL).await;
            key.update(&this, cx, |ws, cx| {
                ws.expire_reveal();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Lets a revealed bar go once its time is up and the pointer has left
    /// it. Returns whether it went.
    fn expire_reveal(&mut self) -> bool {
        let done =
            self.surface.header_reveal.as_ref().is_some_and(|(b, at)| {
                at.elapsed() >= REVEAL && self.surface.header_hover.as_deref() != Some(b.as_str())
            });
        if done {
            self.surface.header_reveal = None;
        }
        done
    }

    /// How far each button's hover has faded in.
    fn btn_hover(&mut self, key: &str, btn: HeaderBtn, enabled: bool, now: Instant, moving: &mut bool) -> f32 {
        let hovered = enabled && self.surface.hovered_btn.as_ref().is_some_and(|(k, b)| k == key && *b == btn);
        let s = self
            .surface
            .header_button_hovers
            .entry((key.to_owned(), btn))
            .or_insert_with(|| Spring::new(0.0, Feel::Quick));
        s.set(if hovered { 1.0 } else { 0.0 });
        let v = s.step(self.motion, now);
        *moving |= !s.settled();
        v.clamp(0.0, 1.0)
    }

    fn pressed(&self, key: &str, btn: HeaderBtn) -> bool {
        matches!(&self.surface.drag, Some(Drag::HeaderButton { key: k, btn: b, .. }) if k == key && *b == btn)
            && self.surface.hovered_btn.as_ref().is_some_and(|(k, b)| k == key && *b == btn)
    }

    /// The tiled pane at the top of the sidebar's side of the window: the
    /// first in reading order there. With the sidebar away its bar carries
    /// the sidebar toggle.
    fn leading_sidebar_pane(&self) -> Option<(String, Bounds<Pixels>)> {
        let layout = self.settings.toolbar_layout;
        if !layout.has_sidebar() {
            return None;
        }
        let order = |r: &Bounds<Pixels>| {
            if layout.is_right() {
                (-r.right().as_f32(), r.origin.y.as_f32())
            } else {
                (r.origin.x.as_f32(), r.origin.y.as_f32())
            }
        };
        let mut best: Option<(String, Bounds<Pixels>)> = None;
        for (block, r) in &self.surface.painted {
            if self.surface.placement.float_of(block).is_some() {
                continue;
            }
            let k = order(r);
            let earlier = best.as_ref().is_none_or(|(_, b)| {
                let bk = order(b);
                k.0 < bk.0 || (k.0 == bk.0 && k.1 < bk.1)
            });
            if earlier {
                best = Some((block.clone(), *r));
            }
        }
        best
    }

    fn header_action_band(&self, hb: Bounds<Pixels>) -> Bounds<Pixels> {
        if !self.surface.key.allows_stage_input() {
            return hb;
        }
        let [left, right] = self.toolbar.header_buttons.map(|band| band.filter(|b| hb.intersects(b)));
        let start = left.map_or(hb.origin.x, |b| b.right().min(hb.right()));
        let end = right.map_or(hb.right(), |b| b.origin.x);
        Bounds { origin: point(start, hb.origin.y), size: size((end - start).max(px(0.0)), hb.size.height) }
    }

    fn sidebar_toggle_rect(&self, block: &str, band: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
        if !self.surface.key.allows_stage_input() {
            return None;
        }
        if self.toolbar.chrome_title_strip {
            return None;
        }
        let controls =
            crate::toolbar::header_sidebar_controls(self.settings.toolbar_layout, self.sidebar.value() > 1.0);
        if !controls.contains(&crate::toolbar::SidebarControl::Toggle) {
            return None;
        }
        let (leading, _) = self.leading_sidebar_pane()?;
        if leading != block {
            return None;
        }
        let width = px(24.0).min(band.size.width - px(4.0));
        (width > px(0.0)).then(|| Bounds {
            origin: point(band.left() + px(4.0), band.top() + px((HEADER - 24.0) / 2.0)),
            size: size(width, px(24.0)),
        })
    }

    /// The block whose header holds the sidebar toggle under `p`.
    pub fn sidebar_toggle_at(&self, p: Point<Pixels>, _window: &Window) -> Option<String> {
        let (Surface::Tiled(block), r) = self.header_surface_at(p)? else { return None };
        if !self.header_live(block) {
            return None;
        }
        let hb = self.painted_tiled_bar(block, r)?;
        let toggle = self.sidebar_toggle_rect(block, self.header_action_band(hb))?;
        toggle.contains(&p).then(|| block.to_owned())
    }

    pub(crate) fn over_tiled_drag_header(&self, p: Point<Pixels>) -> bool {
        let Some((Surface::Tiled(block), pane)) = self.header_surface_at(p) else {
            return false;
        };
        // A hover header needs time to slide into view before the user can grab it.
        self.can_drag_tiled(block)
            && bar(pane).contains(&p)
            && (self.settings.pane_headers != HeaderMode::Hidden || self.painted_tiled_bar(block, pane).is_some())
    }

    fn title_pointer(
        &self,
        block: &str,
        pointer: Option<Point<Pixels>>,
        window: &Window,
        active_drag: bool,
    ) -> Option<Point<Pixels>> {
        let p = pointer?;
        let viewport = Bounds { origin: Point::default(), size: window.viewport_size() };
        (viewport.contains(&p)
            && self.header_live(block)
            && !self.tiled_drag_obscured()
            && self.surface.drag.is_none()
            && !active_drag
            && !window.has_active_prompt()
            && !self.surface.float_shelf.occludes_point(p)
            && !self.over_folding_toolbar(p, window))
        .then_some(p)
    }

    fn pill_pointer(
        &self,
        block: &str,
        pointer: Option<Point<Pixels>>,
        window: &Window,
        active_drag: bool,
    ) -> Option<Point<Pixels>> {
        self.title_pointer(block, pointer, window, active_drag).filter(|_| self.can_arm_tiled_drag(block))
    }

    /// The tiled pane whose last painted icon or title is under a stage press.
    pub(crate) fn tiled_drag_handle_at(&self, p: Point<Pixels>, window: &mut Window, cx: &App) -> Option<String> {
        self.tiled_title_at(p, window, |block, window| {
            self.pill_pointer(block, Some(p), window, cx.has_active_drag()).is_some()
        })
    }

    /// An overlay can hide the pill without turning the title into a window grip.
    pub(crate) fn tiled_drag_title_at(&self, p: Point<Pixels>, window: &mut Window) -> Option<String> {
        self.tiled_title_at(p, window, |block, _| self.header_live(block) && self.can_drag_tiled(block))
    }

    fn tiled_title_at(
        &self,
        p: Point<Pixels>,
        window: &mut Window,
        eligible: impl FnOnce(&str, &Window) -> bool,
    ) -> Option<String> {
        if self.surface.float_shelf.covers_point(p) {
            return None;
        }
        let (Surface::Tiled(block), _) = self.header_surface_at(p)? else {
            return None;
        };
        let viewport = Bounds { origin: Point::default(), size: window.viewport_size() };
        (viewport.contains(&p) && self.surface.painted_drag_pills.get(block)?.contains(&p) && eligible(block, window))
            .then(|| block.to_owned())
    }

    /// Sample once before GPUI builds the tree so paint and accessibility use the same frame.
    pub(crate) fn sample_tiled_header(&mut self, block: &str, now: Instant) -> bool {
        let wanted = self.header_wanted(block);
        let s = self.surface.header_shown.entry(block.to_owned()).or_insert_with(|| Spring::new(0.0, Feel::Quick));
        s.set(if wanted { 1.0 } else { 0.0 });
        if self.settings.pane_headers == HeaderMode::Always {
            s.snap(1.0);
        } else {
            s.step(self.motion, now);
        }
        !s.settled()
    }

    /// How far `block`'s pill has faded in. Hiding it is immediate.
    fn drag_pill_fade(&mut self, block: &str, shown: bool, now: Instant, moving: &mut bool) -> f32 {
        if !shown {
            self.surface.drag_pill.take_if(|(b, _)| b == block);
            return 0.0;
        }
        if self.surface.drag_pill.as_ref().is_none_or(|(b, _)| b != block) {
            self.surface.drag_pill = Some((block.to_owned(), Spring::new(0.0, crate::motion::DRAG_PILL)));
        }
        let Some((_, fade)) = &mut self.surface.drag_pill else { unreachable!() };
        fade.set(1.0);
        let value = fade.step(self.motion, now);
        *moving |= !fade.settled();
        value
    }

    fn tiled_header_layout(&self, block: &str, hb: Bounds<Pixels>, allow: Option<Allow>) -> HeaderLayout {
        let band = self.header_action_band(hb);
        let toggle = self.sidebar_toggle_rect(block, band);
        let title = title_bar(band, 0.0, toggle);
        let buttons =
            allow.map_or(&[][..], |allow| if self.is_layer_stage() { PANE_WINDOW } else { allow.tiled_buttons() });
        HeaderLayout { title, toggle, buttons: button_rects(title, buttons) }
    }

    fn float_header_layout(&self, hb: Bounds<Pixels>, show_buttons: bool) -> HeaderLayout {
        let band = self.header_action_band(hb);
        HeaderLayout {
            title: band,
            toggle: None,
            buttons: button_rects(band, if show_buttons { FLOATING } else { &[] }),
        }
    }

    /// Draws a tiled pane's bar at the top of `r`, which reserves room for
    /// it or lets it lie over the text, sliding in.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_pane_header(
        &mut self,
        block: &str,
        r: Bounds<Pixels>,
        bg: u32,
        contrast_bg: Option<HeaderBackdrop>,
        is_focus: bool,
        hovered: bool,
        show_artwork: bool,
        now: Instant,
        moving: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<HeaderArtwork> {
        let reserved = self.settings.pane_headers == HeaderMode::Always;
        let shown = if reserved { 1.0 } else { self.surface.header_shown[block].value().clamp(0.0, 1.0) };
        let hb = self.painted_tiled_bar(block, r)?;
        let theme = self.theme.clone();
        if !reserved {
            // Lying over the text, the bar needs its own ground and an edge.
            window.with_content_mask(Some(ContentMask { bounds: r }), |window| {
                if let Some(mask) = paper_mask(hb.intersect(&r), window) {
                    window.with_content_mask(Some(mask), |window| {
                        window.paint_quad(fill(r, alpha(bg, shown)).corner_radii(px(RADIUS)));
                    });
                }
                let line =
                    Bounds { origin: point(hb.origin.x, hb.bottom() - px(1.0)), size: size(hb.size.width, px(1.0)) };
                window.paint_quad(fill(line, alpha(theme.faint, 0.30 * shown)));
            });
        }
        let draggable = self.can_drag_tiled(block);
        let allow = (is_focus || hovered).then(|| self.header_allow(block));
        let reserve_icon = draggable && allow.is_some();
        let layout = self.tiled_header_layout(block, hb, allow);
        let title_max = layout.title_max();
        let presentation = self.block_presentation(block);
        let label = HeaderTitle { base: &presentation.title, host: self.pane_host_label(block) };
        let title_ink = |ground| {
            [if is_focus { theme.text } else { theme.muted }, theme.muted]
                .map(|rgb| header_ink(color(rgb), ground, 4.5).opacity(shown))
        };
        let mut ink = title_ink(contrast_bg);
        let mut line = title_line(layout.title, label, ink, title_max, reserve_icon, window);
        let mut pill = None;
        if draggable
            && self.header_live(block)
            && let Some(bounds) = drag_pill_rect(&layout, line.as_ref())
        {
            let hit = pill_hit_area(hb, r, bounds).intersect(&window.content_mask().bounds);
            self.surface.painted_drag_pills.insert(block.to_owned(), hit);
            if self
                .pill_pointer(block, self.surface.pointer.filter(|_| hovered), window, cx.has_active_drag())
                .is_some_and(|p| hit.contains(&p))
            {
                pill = Some(bounds);
            }
        }
        let fade = self.drag_pill_fade(block, pill.is_some(), now, moving);
        let icon = if let Some(bounds) = pill {
            let ground = contrast_bg.map(|bg| bg.with_wash(theme.text, 0.08));
            let washed_ink = title_ink(ground);
            if ink != washed_ink {
                ink = washed_ink;
                let label = HeaderTitle { base: &presentation.title, host: self.pane_host_label(block) };
                line = title_line(layout.title, label, ink, title_max, reserve_icon, window);
            }
            let ink = header_ink(color(theme.muted), ground, 3.0).opacity(shown);
            TitleIcon::Handle { bounds, wash: alpha(theme.text, 0.08 * shown * fade), ink }
        } else {
            let show_artwork = show_artwork && (reserved || self.surface.header_shown[block].settled());
            let look = MarkLook { focused: is_focus, fade: shown, show_artwork };
            self.header_mark(block, presentation.view, look).unwrap_or(TitleIcon::glyph(presentation.icon))
        };
        let HeaderLayout { title, toggle, buttons } = layout;
        window.with_content_mask(Some(ContentMask { bounds: r }), |window| {
            if hovered && self.surface.title_hover.tracking && self.header_live(block) {
                let clip = window.content_mask().bounds;
                let area = title_area(title, line.as_ref(), icon, title_max, clip, window);
                self.surface.title_hover.painted = Some((block.to_owned(), area));
            }
            if let Some(t) = toggle {
                crate::bounds::painted("toggle-sidebar", t, window);
                let hovered =
                    self.surface.pointer.is_some_and(|p| t.contains(&p) && !self.surface.float_shelf.occludes_point(p));
                if hovered {
                    window.paint_quad(fill(t, alpha(theme.text, 0.08 * shown)).corner_radii(px(6.0)));
                }
                let ground = contrast_bg.map(|bg| bg.with_wash(theme.text, if hovered { 0.08 } else { 0.0 }));
                let mut ink = header_ink(color(theme.muted), ground, 3.0);
                ink.a *= shown;
                let glyph = if self.settings.toolbar_layout.is_right() {
                    crate::icons::IconName::PanelRight
                } else {
                    crate::icons::IconName::PanelLeft
                };
                crate::icons::paint(glyph, t, ICON, ink, window, cx);
            }
            if crate::bounds::enabled()
                && let TitleIcon::Handle { bounds, .. } = icon
            {
                let bounds = bounds.intersect(&window.content_mask().bounds);
                if bounds.size.width > px(0.0) && bounds.size.height > px(0.0) {
                    crate::bounds::painted(format!("pane-drag-handle:{block}"), bounds, window);
                }
            }
            let artwork = paint_title(title, line, icon, ink[0], title_max, window, cx);
            if let Some(allow) = allow {
                if crate::bounds::enabled() && allow.zoomed {
                    crate::bounds::painted(format!("pane-zoomed:{block}"), hb, window);
                }
                for (btn, b) in buttons {
                    if crate::bounds::enabled() {
                        let name = match btn {
                            HeaderBtn::SplitRight => "pane-split-right",
                            HeaderBtn::SplitDown => "pane-split-down",
                            HeaderBtn::Float | HeaderBtn::Dock => "pane-float",
                            HeaderBtn::Zoom => "pane-zoom",
                            HeaderBtn::Close => "pane-close",
                            HeaderBtn::Minimize => "pane-minimize",
                        };
                        crate::bounds::painted(format!("{name}:{block}"), b, window);
                    }
                    let enabled = allow.enabled(btn);
                    self.record_painted_button(
                        BtnHit { key: block.into(), block: block.into(), btn, bounds: b, enabled, float: false },
                        window,
                    );
                    let hover = self.btn_hover(block, btn, enabled, now, moving);
                    let look = Look {
                        hover,
                        pressed: enabled && self.pressed(block, btn),
                        enabled,
                        on: btn == HeaderBtn::Zoom && allow.zoomed,
                        fade: shown,
                    };
                    paint_button(btn, b, look, &theme, contrast_bg, window, cx);
                }
            }
            artwork
        })
    }

    /// Draws a floating card's bar across the top of `f_b`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_float_header(
        &mut self,
        f: &Float,
        f_b: Bounds<Pixels>,
        fade: PaneFade,
        focused: bool,
        hovered: bool,
        show_artwork: bool,
        now: Instant,
        moving: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = self.theme.clone();
        let block = self.float_target(f);
        let presentation = self.block_presentation(&block);
        let frame =
            ready_terminal_frame(self.terminals.get(&block), presentation.view == rex_core::block_view::View::Terminal);
        let tint =
            program_header_bg(frame, self.settings.pane_padding_color, self.settings.pane_padding_program_background)
                .map(Paper::rgb);
        let bg = tint.unwrap_or(theme.bg);
        let hb = bar(f_b);
        let top_only =
            Corners { top_left: px(RADIUS), top_right: px(RADIUS), bottom_left: px(0.0), bottom_right: px(0.0) };
        let base_surface = tint.unwrap_or_else(|| crate::themes::mix(bg, theme.raised, 0.55));
        let surface = crate::themes::mix(base_surface, theme.chrome, fade.surface);
        window.paint_quad(fill(hb, color(surface)).corner_radii(top_only));
        let hairline = Bounds { origin: point(hb.origin.x, hb.bottom() - px(1.0)), size: size(hb.size.width, px(1.0)) };
        window.paint_quad(fill(hairline, alpha(theme.faint, 0.25)));
        let layout = self.float_header_layout(hb, focused || hovered);
        let title_max = layout.title_max();
        let header_veil = fade.header_veil();
        let veil = (header_veil > 0.0).then_some((theme.chrome, header_veil));
        let contrast_bg = tint.map(|_| HeaderBackdrop { veil, ..HeaderBackdrop::solid(surface) });
        let ink = [if focused { theme.text } else { theme.muted }, theme.muted]
            .map(|color_rgb| header_ink(color(color_rgb), contrast_bg, 4.5));
        let animating = self.surface.float_shelf.animating(&f.layer);
        let look = MarkLook { focused, fade: 1.0, show_artwork: show_artwork && !animating };
        let icon = self.header_mark(&block, presentation.view, look).unwrap_or(TitleIcon::glyph(presentation.icon));
        let artwork = window.with_content_mask(Some(ContentMask { bounds: f_b }), |window| {
            let label = HeaderTitle { base: &presentation.title, host: self.pane_host_label(&block) };
            let line = title_line(layout.title, label, ink, title_max, false, window);
            let artwork = paint_title(layout.title, line, icon, ink[0], title_max, window, cx);
            for (btn, b) in layout.buttons {
                if crate::bounds::enabled() && !animating {
                    let name = match btn {
                        HeaderBtn::Minimize => Some("pane-minimize"),
                        HeaderBtn::Close => Some("pane-close"),
                        _ => None,
                    };
                    if let Some(name) = name {
                        crate::bounds::painted(format!("{name}:{block}"), b, window);
                    }
                }
                let enabled = self.float_button_enabled(btn, &block);
                self.record_painted_button(
                    BtnHit { key: f.layer.clone(), block: block.clone(), btn, bounds: b, enabled, float: true },
                    window,
                );
                let hover = self.btn_hover(&f.layer, btn, enabled, now, moving);
                let look = Look {
                    hover,
                    pressed: enabled && self.pressed(&f.layer, btn),
                    enabled,
                    on: btn == HeaderBtn::Dock,
                    fade: 1.0,
                };
                paint_button(btn, b, look, &theme, contrast_bg, window, cx);
            }
            artwork
        });
        if let Some((chrome, amount)) = veil {
            window.paint_quad(fill(hb, alpha(chrome, amount)).corner_radii(top_only));
        }
        if let Some(artwork) = artwork {
            artwork.paint(window, cx);
        }
    }

    fn title_tooltip(
        &mut self,
        anchor: Option<(String, Bounds<Pixels>)>,
        stage: Size<Pixels>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Bounds<Pixels>, crate::tooltip::Card, f32)> {
        let Some((block, bounds)) = anchor else {
            self.surface.title_hover.rest = None;
            return None;
        };
        let now = cx.background_executor().now();
        if self.surface.title_hover.rest.as_ref().is_none_or(|(id, _)| *id != block) {
            self.surface.title_hover.rest = Some((block, now));
            self.wake_header_tooltip(cx);
            return None;
        }
        let (block, since) = self.surface.title_hover.rest.as_ref()?;
        let rest = now.duration_since(*since).as_secs_f32() - crate::tooltip::DELAY.as_secs_f32();
        let show = crate::tooltip::show_for(rest, self.motion)?;
        let title = self.block_presentation(block).title;
        let folder = self.activity.terminals.get(block).and_then(|term| {
            let cwd = term.cwd.as_deref().and_then(crate::activity::clean_title_text)?;
            let home = term.home.as_deref().and_then(crate::activity::clean_title_text);
            let folder = crate::block_view::title_directory(&cwd, home.as_deref());
            (!title.ends_with(&cwd) && !title.ends_with(&folder)).then_some(folder)
        });
        let details = [folder.as_deref(), self.pane_host_label(block)];
        let ink = [theme.text, theme.muted].map(|rgb| alpha(rgb, show));
        Some((bounds, crate::tooltip::Card::pane_title(&title, details, ink, stage, window)?, show))
    }

    pub fn paint_tooltip(
        &mut self,
        stage: Bounds<Pixels>,
        interface: &Theme,
        now: Instant,
        moving: &mut bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.surface.drag.is_some() {
            self.surface.title_hover.track(false);
            return;
        }
        let Some((key, btn)) = self.surface.hovered_btn.clone() else {
            let anchor = self.surface.title_hover.painted.as_ref().and_then(|(block, area)| {
                let at = self.title_pointer(block, self.surface.pointer, window, cx.has_active_drag())?;
                area.bounds().filter(|_| area.contains(at)).map(|bounds| (block.clone(), bounds))
            });
            if let Some((anchor, card, show)) = self.title_tooltip(anchor, stage.size, interface, window, cx) {
                *moving |= show < 1.0;
                let placed = crate::tooltip::place(anchor, card.size, stage, crate::tooltip::Side::Below);
                card.paint(placed, show, interface.raised, interface.faint, window, cx);
            }
            return;
        };
        self.surface.title_hover.rest = None;
        let Some(p) = self.surface.pointer else { return };
        let Some(hit) = self.button_at(p).filter(|h| h.key == key && h.btn == btn) else { return };
        let rest = now.duration_since(self.surface.btn_hover_at).as_secs_f32() - crate::tooltip::DELAY.as_secs_f32();
        let Some(show) = crate::tooltip::show_for(rest, self.motion) else { return };
        *moving |= show < 1.0;
        let label = btn.label(self.header_allow(&hit.block).zoomed);
        let hint = btn.hint(&self.keys);
        let card = crate::tooltip::Card::new(label, hint.as_deref(), show, interface, window);
        let placed = crate::tooltip::place(hit.bounds, card.size, stage, crate::tooltip::Side::Below);
        card.paint(placed, show, interface.raised, interface.faint, window, cx);
    }

    /// Runs a header button on the block it belongs to.
    pub fn run_header_button(&mut self, hit: &BtnHit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stage_pointer_in(window) {
            return;
        }
        // The active tab can change before the next paint replaces the old card.
        if hit.float && self.floating_layer_id(&hit.block) != Some(hit.key.as_str()) {
            return;
        }
        if !self.surface.key.allows_stage_input() {
            self.activate_presented_header(hit, cx);
            return;
        }
        let cmd = match hit.btn {
            HeaderBtn::SplitRight => Command::SplitRight,
            HeaderBtn::SplitDown => Command::SplitDown,
            HeaderBtn::Float => Command::FloatPane,
            HeaderBtn::Zoom => Command::Zoom,
            HeaderBtn::Minimize => Command::MinimizePane,
            HeaderBtn::Close if hit.float => {
                self.close_float(&hit.key, &hit.block);
                return;
            }
            HeaderBtn::Close => Command::ClosePane,
            HeaderBtn::Dock => {
                self.unfloat_block(&hit.block);
                return;
            }
        };
        self.command_on(&hit.block, cmd, window, cx);
    }

    /// Closes a floating card by closing the panes in it. `session.close_layer`
    /// is the call that says this outright, but on server revision 9 it never
    /// answers while a client follows its panes' output, and an ordered call
    /// left unanswered holds the ones queued behind it until its deadline,
    /// then warns that the server didn't answer a close that worked. The
    /// server drops the layer once its last pane closes.
    fn close_float(&mut self, layer: &str, pane: &str) {
        let mut blocks = self.surface.placement.layer_blocks(layer);
        if blocks.is_empty() {
            blocks.push(pane.to_owned());
        }
        let Some(connection) = self.close_connection() else { return };
        let closes = blocks
            .into_iter()
            .map(|block| {
                crate::closing::UndoableClose::new(
                    "block.close",
                    serde_json::json!({"session_id": self.shown_id(), "block_id": block}),
                    connection,
                    self.implicit_end.clone(),
                )
                .in_layer(layer)
            })
            .collect();
        self.queue_close_batch(closes);
    }
}

#[cfg(test)]
mod tests;
