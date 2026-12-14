//! The bar across the top of a pane: what runs in it on the left, and
//! buttons to split, float, zoom and close it on the right. Floating cards
//! wear the same bar with their own buttons and can be dragged by it.

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};
use rex_core::{program::Program, view::Window as RexWindow};
use unicode_segmentation::UnicodeSegmentation;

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
#[cfg(test)]
mod window_controls_tests;

use HeaderBtn::{Close, Dock, Float as FloatButton, Minimize, SplitDown, SplitRight, Zoom};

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

/// Shapes `text` to fit `max` wide, ending in an ellipsis when it doesn't.
fn fitted(text: &str, size: Pixels, c: Hsla, weight: FontWeight, max: f32, window: &mut Window) -> Option<ShapedLine> {
    if max < 12.0 || text.is_empty() {
        return None;
    }
    let shape = |t: String, window: &mut Window| {
        let run = ui_run(&t, c, weight);
        window.text_system().shape_line(t.into(), size, &[run], None)
    };
    let line = shape(text.to_owned(), window);
    if line.width.as_f32() <= max {
        return Some(line);
    }
    // Measure whole prefixes. A visual glyph index need not follow the
    // logical order of mixed-direction text or end on a grapheme boundary.
    let cuts: Vec<_> = text.grapheme_indices(true).skip(1).map(|(i, _)| i).collect();
    let mut best = None;
    let mut remaining = cuts.as_slice();
    while !remaining.is_empty() {
        let mid = remaining.len() / 2;
        let head = text[..remaining[mid]].trim_end();
        let line = shape(format!("{head}…"), window);
        if line.width.as_f32() <= max {
            if !head.is_empty() {
                best = Some(line);
            }
            remaining = &remaining[mid + 1..];
        } else {
            remaining = &remaining[..mid];
        }
    }
    best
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
            Self::Handle { bounds, wash, ink } => {
                window.paint_quad(fill(bounds, wash).corner_radii(px(BTN / 2.0)));
                icons::paint(IconName::Move, bounds, ICON, ink, window, cx);
            }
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
    title: &str,
    ink: Hsla,
    max: f32,
    reserve_icon: bool,
    window: &mut Window,
) -> Option<TitleLine> {
    let beside = max - TITLE_TILE_WIDTH - 1.0;
    // Keep up to three em for the name before restoring the tile. As the
    // pane grows, the icon must never replace letters already on screen.
    let room = if reserve_icon && max >= TITLE_MIN { beside } else { beside.max(max.min(3.0 * TITLE_SIZE)) };
    let line = fitted(title, px(TITLE_SIZE), ink, FontWeight::MEDIUM, room, window)?;
    let beside_icon = line.width <= px(beside);
    let offset = if beside_icon { TITLE_START } else { TITLE_ICON_PAD };
    Some(TitleLine { at: bar.origin + point(px(offset), px(0.0)), line, beside_icon })
}

/// The icon and title at a bar's left, in no more than `max` width.
fn paint_title(
    bar: Bounds<Pixels>,
    title: &str,
    icon: TitleIcon,
    ink: Hsla,
    max: f32,
    window: &mut Window,
    cx: &mut App,
) -> Option<HeaderArtwork> {
    let label = title_line(bar, title, ink, max, matches!(icon, TitleIcon::Handle { .. }), window);
    if let Some(TitleLine { at, line, .. }) = &label {
        let _ = line.paint(*at, bar.size.height, TextAlign::Left, None, window, cx);
    }
    if max < TITLE_MIN || label.is_some_and(|l| !l.beside_icon) {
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
        if let Some(artwork) =
            paint_title(bar, &title, icon, alpha(self.theme.text, opacity), r.size.width.as_f32() - 18.0, window, cx)
        {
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

    /// The header button at `p`. The pointer itself reveals the button row,
    /// even when the click arrives before the next paint.
    pub fn button_at(&self, p: Point<Pixels>) -> Option<BtnHit> {
        let (surface, r) = self.header_surface_at(p)?;
        self.button_on(surface, r, p)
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
        // The bar's reveal can stay up below the strip that shows the handle.
        if let Some((Surface::Tiled(block), r, p)) = surface
            && let Some(hb) = self.painted_tiled_bar(block, r)
        {
            changed |= hb.contains(&p) != previous.is_some_and(|p| hb.contains(&p));
        }
        let btn = surface.and_then(|(s, r, p)| self.button_on(s, r, p)).map(|h| (h.key, h.btn));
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
            // The tooltip comes up after a rest, which nothing else redraws for.
            let key = self.surface.key;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::tooltip::DELAY).await;
                key.update(&this, cx, |ws, cx| ws.redraw_entered_stage(cx));
            })
            .detach();
        }
        true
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

    /// The tiled handle at a point already routed to the stage. Use the press
    /// position itself as the hover so a click needn't wait for a repaint.
    pub(crate) fn tiled_drag_handle_at(
        &self,
        p: Point<Pixels>,
        window: &Window,
        can_drag_tiled: impl FnOnce(&str) -> bool,
    ) -> Option<String> {
        if self.surface.float_shelf.covers_point(p) {
            return None;
        }
        let (Surface::Tiled(block), pane) = self.header_surface_at(p)? else {
            return None;
        };
        let hb = self.painted_tiled_bar(block, pane)?;
        if !hb.contains(&p) || !can_drag_tiled(block) {
            return None;
        }
        let layout = self.tiled_header_layout(block, hb, Some(self.header_allow(block)));
        let handle = drag_handle_rect(layout.title, layout.title_max())?;
        let viewport = Bounds { origin: Point::default(), size: window.viewport_size() };
        handle.intersect(&pane).intersect(&viewport).contains(&p).then(|| block.to_owned())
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

    fn shows_drag_handle(&self, block: &str, hb: Bounds<Pixels>, hovered: bool) -> bool {
        hovered && self.surface.pointer.is_some_and(|p| hb.contains(&p)) && self.can_drag_tiled(block)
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
        let allow = (is_focus || hovered).then(|| self.header_allow(block));
        let layout = self.tiled_header_layout(block, hb, allow);
        let title_max = layout.title_max();
        let HeaderLayout { title, toggle, buttons } = layout;
        let presentation = self.block_presentation(block);
        let mut ink = header_ink(color(if is_focus { theme.text } else { theme.muted }), contrast_bg, 4.5);
        ink.a *= shown;
        let icon = if self.shows_drag_handle(block, hb, hovered)
            && let Some(bounds) = drag_handle_rect(title, title_max)
        {
            let ground = contrast_bg.map(|bg| bg.with_wash(theme.text, 0.08));
            let mut ink = header_ink(color(theme.muted), ground, 3.0);
            ink.a *= shown;
            TitleIcon::Handle { bounds, wash: alpha(theme.text, 0.08 * shown), ink }
        } else {
            let show_artwork = show_artwork && (reserved || self.surface.header_shown[block].settled());
            let look = MarkLook { focused: is_focus, fade: shown, show_artwork };
            self.header_mark(block, presentation.view, look).unwrap_or(TitleIcon::glyph(presentation.icon))
        };
        window.with_content_mask(Some(ContentMask { bounds: r }), |window| {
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
            let artwork = paint_title(title, &presentation.title, icon, ink, title_max, window, cx);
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
        let ink = header_ink(color(if focused { theme.text } else { theme.muted }), contrast_bg, 4.5);
        let animating = self.surface.float_shelf.animating(&f.layer);
        let look = MarkLook { focused, fade: 1.0, show_artwork: show_artwork && !animating };
        let icon = self.header_mark(&block, presentation.view, look).unwrap_or(TitleIcon::glyph(presentation.icon));
        let artwork = window.with_content_mask(Some(ContentMask { bounds: f_b }), |window| {
            let artwork = paint_title(layout.title, &presentation.title, icon, ink, title_max, window, cx);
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

    /// The name of the hovered button, once the pointer has rested on it.
    pub fn paint_tooltip(
        &self,
        stage: Bounds<Pixels>,
        interface: &Theme,
        now: Instant,
        moving: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.surface.drag.is_some() {
            return;
        }
        let Some((key, btn)) = self.surface.hovered_btn.clone() else { return };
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
mod tests {
    mod scene;

    use gpui_kit::{Bounds, point, px, size};

    use super::*;
    use crate::split::Float;

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    #[::core::prelude::v1::test]
    fn header_contrast_uses_the_veil_over_both_paper_and_ink() {
        let paper = HeaderBackdrop { veil: Some((Theme::kiln().chrome, 0.6)), ..HeaderBackdrop::solid(0xffffff) };
        let white = color(0xffffff);
        assert_eq!(paper.ratio(white), 1.0);
        let ink = header_ink(white, Some(paper), 4.5);
        assert!(paper.ratio(ink) >= 3.0);
        assert_eq!(header_ink(ink, Some(paper), 3.0), ink);
        assert_eq!(header_ink(white, None, 4.5), white);
    }

    #[::core::prelude::v1::test]
    fn header_tiles_follow_tab_focus_and_keep_the_ground_during_motion() {
        let theme = Theme::kiln();
        let look = || MarkLook { focused: true, fade: 1.0, show_artwork: true };
        for (setting, pane_focused, eligible) in [
            (TabIconColor::Always, false, true),
            (TabIconColor::ActiveOnly, false, true),
            (TabIconColor::ActivePanes, true, true),
            (TabIconColor::ActivePanes, false, false),
            (TabIconColor::Never, true, false),
        ] {
            for program in [Program::Lua, Program::ClaudeCode] {
                let TitleIcon::Program(tile) = look().icon(program, &theme, setting, pane_focused) else {
                    panic!("expected a program tile")
                };
                assert_eq!(tile.colour, eligible);
            }
        }
        for moving in [MarkLook { fade: 0.5, ..look() }, MarkLook { show_artwork: false, ..look() }] {
            let (fade, show_artwork) = (moving.fade, moving.show_artwork);
            let TitleIcon::Program(tile) = moving.icon(Program::Lua, &theme, TabIconColor::Always, true) else {
                panic!("expected a program tile")
            };
            assert!(tile.colour);
            assert_eq!(tile.opacity, fade);
            assert_eq!(tile.show_artwork, show_artwork);
        }
    }

    #[::core::prelude::v1::test]
    fn neutral_header_tiles_keep_their_focus_ink_and_fade() {
        let theme = Theme::kiln();
        for (focused, expected) in [(true, theme.text), (false, theme.muted)] {
            let look = MarkLook { focused, fade: 0.5, show_artwork: false };
            let TitleIcon::Program(tile) = look.icon(Program::ClaudeCode, &theme, TabIconColor::Never, focused) else {
                panic!("expected a program tile")
            };
            assert_eq!(tile.ink, color(expected));
            assert_eq!(tile.opacity, 0.5);
            assert!(!tile.colour);
        }
    }

    #[::core::prelude::v1::test]
    fn translucent_header_ink_does_not_assume_an_opaque_chrome() {
        let theme = Theme::kiln();
        let paper = HeaderBackdrop::translucent(0xffffff, theme.chrome, 0.3);
        let ink = header_ink(color(theme.text), Some(paper), 4.5);
        assert_eq!(ink, Theme::on_color(0xffffff));
        assert!(paper.ratio(ink) > paper.ratio(color(theme.text)));
    }

    #[::core::prelude::v1::test]
    fn only_an_always_shown_bar_takes_room_from_the_grid() {
        assert_eq!(tiled_inset(HeaderMode::Always), HEADER);
        assert_eq!(tiled_inset(HeaderMode::Hover), 0.0);
        assert_eq!(tiled_inset(HeaderMode::Hidden), 0.0);
    }

    #[::core::prelude::v1::test]
    fn pane_inset_uses_the_float_bar_for_floating_panes_whatever_the_mode() {
        let r = b(100.0, 120.0, 400.0, 300.0);
        let placement = Placement {
            panes: vec![("tiled".into(), r), ("floated".into(), r)],
            dividers: Vec::new(),
            floats: vec![Float {
                layer: "l1".into(),
                bounds: r,
                wire_bounds: [0.0; 4],
                blocks: vec!["floated".into()],
            }],
        };
        for mode in HeaderMode::ALL {
            assert_eq!(pane_inset(&placement, "floated", r, mode), HEADER);
            assert_eq!(pane_inset(&placement, "tiled", r, mode), tiled_inset(mode));
        }
        let lower = Bounds { origin: r.origin + point(px(0.0), px(10.0)), ..r };
        assert_eq!(pane_inset(&placement, "floated", lower, HeaderMode::Always), HEADER - 10.0);
        let below_bar = Bounds { origin: r.origin + point(px(0.0), px(200.0)), ..r };
        assert_eq!(pane_inset(&placement, "floated", below_bar, HeaderMode::Always), 0.0);
    }

    #[::core::prelude::v1::test]
    fn compact_titles_use_the_icon_slot_without_moving_the_controls() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "compact_titles_use_the_icon_slot_without_moving_the_controls",
            |workspace, cx| {
                workspace
                    .update(cx, |_, window, _| {
                        for (width, controls) in [(173., TILED), (197., FLOATING)] {
                            let hb = bar(b(10.5, 30., width, 200.));
                            let buttons = button_rects(hb, controls);
                            let max = title_max(hb, &buttons);
                            let label = title_line(hb, "sleep ~", color(0), max, false, window).unwrap();
                            assert!(!label.beside_icon);
                            assert_eq!(label.at.x, hb.left() + px(TITLE_ICON_PAD));
                            assert!(label.line.text.starts_with('s'));
                            assert!(label.at.x + label.line.width < buttons[0].1.left());
                            assert!(buttons.iter().all(|(_, b)| b.size.width == px(BTN)));
                            assert!(title_line(hb, "sleep ~", color(0), max, true, window).is_none());
                            assert!(drag_handle_rect(hb, max).unwrap().right() <= buttons[0].1.left());
                        }
                        for title in ["Tests", "Build queue", "数据更新"] {
                            let mut shown = 0;
                            for width in 165..=280 {
                                let hb = bar(b(0., 0., width as f32, 100.));
                                let max = title_max(hb, &button_rects(hb, TILED));
                                let label = title_line(hb, title, color(0), max, false, window);
                                let len = label.map_or(0, |l| l.line.text.trim_end_matches('…').len());
                                assert!(len >= shown, "{title} lost text at width {width}");
                                shown = len;
                            }
                            assert_eq!(shown, title.len());
                        }
                        let hb = bar(b(0., 0., 400., 100.));
                        let wide = title_line(hb, "sleep ~", color(0), 200., false, window).unwrap();
                        assert!(wide.beside_icon);
                        assert_eq!(wide.at.x, px(TITLE_START));
                        assert_eq!(wide.line.text.as_ref(), "sleep ~");
                        assert!(title_line(hb, "sleep ~", color(0), 4., false, window).is_none());
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn pane_titles_truncate_at_complete_graphemes() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "pane_titles_truncate_at_complete_graphemes",
            |workspace, cx| {
                workspace
                    .update(cx, |_, window, _| {
                        let title = "e\u{301}quipe 👩‍💻 数据 — Lab";
                        let mut saw_shortened = false;
                        for width in (12..180).step_by(3) {
                            let Some(line) =
                                fitted(title, px(TITLE_SIZE), color(0), FontWeight::MEDIUM, width as f32, window)
                            else {
                                continue;
                            };
                            assert!(line.width <= px(width as f32));
                            if let Some(head) = line.text.strip_suffix('…') {
                                saw_shortened = true;
                                assert!(!head.is_empty() && title.starts_with(head));
                                assert!(title.grapheme_indices(true).any(|(i, _)| i == head.len()));
                            } else {
                                assert_eq!(line.text.as_ref(), title);
                            }
                        }
                        assert!(saw_shortened);
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn buttons_pack_against_the_right_end_in_order() {
        let hb = bar(b(0.0, 50.0, 400.0, 300.0));
        let rects = button_rects(hb, TILED);
        assert_eq!(rects.iter().map(|(b, _)| *b).collect::<Vec<_>>(), TILED);
        let last = rects.last().unwrap().1;
        assert_eq!(last.right(), hb.right() - px(BTN_INSET));
        for pair in rects.windows(2) {
            assert_eq!(pair[1].1.origin.x - pair[0].1.origin.x, px(BTN_PITCH));
        }
        for (_, r) in &rects {
            assert!(r.origin.y >= hb.origin.y && r.bottom() <= hb.bottom());
        }
    }

    #[::core::prelude::v1::test]
    fn tiled_drag_handle_hits_only_the_visible_leading_slot() {
        crate::workspace::tests::with_test_workspace(
            module_path!(),
            "tiled_drag_handle_hits_only_the_visible_leading_slot",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                        ws.settings.pane_headers = HeaderMode::Always;
                        let pane = b(60.0, 54.0, 400.0, 100.0);
                        ws.surface.placement = Placement { panes: vec![("tile".into(), pane)], ..Placement::default() };
                        ws.surface.painted = ws.surface.placement.panes.clone();
                        ws.surface.pointer = None;
                        ws.surface.header_hover = None;
                        let at = |x, y| point(px(x), px(y));
                        let hit = |ws: &Workspace, x, y| ws.tiled_drag_handle_at(at(x, y), window, |b| b == "tile");

                        assert_eq!(hit(ws, 77.0, 68.0).as_deref(), Some("tile"));
                        assert_eq!(ws.tiled_drag_handle_at(at(77.0, 68.0), window, |_| false), None);
                        assert_eq!(hit(ws, 105.0, 68.0), None);
                        assert_eq!(hit(ws, 77.0, 50.0), None);
                        for (_, action) in button_rects(bar(pane), TILED) {
                            let p = action.center();
                            assert!(ws.button_at(p).is_some());
                            assert_eq!(ws.tiled_drag_handle_at(p, window, |_| true), None);
                        }

                        // A reveal can stay up in the slack below the bar, but its handle should not.
                        ws.header_pointer(Some(at(77.0, 83.0)), cx);
                        assert!(ws.header_pointer(Some(at(77.0, 81.0)), cx));
                        assert!(!ws.header_pointer(Some(at(78.0, 80.0)), cx));
                        assert!(ws.header_pointer(Some(at(77.0, 83.0)), cx));

                        ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Left;
                        ws.sidebar.snap(0.0);
                        let lead = if matches!(window.window_decorations(), Decorations::Client { .. }) {
                            crate::toolbar::CONTROLS_W
                        } else {
                            0.0
                        };
                        assert_eq!(ws.sidebar_toggle_at(at(76.0 + lead, 68.0), window).as_deref(), Some("tile"));
                        assert_eq!(hit(ws, 76.0 + lead, 68.0), None);
                        assert_eq!(hit(ws, 109.0 + lead, 68.0).as_deref(), Some("tile"));

                        ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                        ws.settings.pane_headers = HeaderMode::Hidden;
                        ws.surface.header_shown.insert("tile".into(), Spring::new(0.0, Feel::Quick));
                        assert_eq!(hit(ws, 77.0, 68.0), None);
                        ws.settings.pane_headers = HeaderMode::Hover;
                        ws.surface.header_shown.get_mut("tile").unwrap().snap(0.5);
                        assert_eq!(hit(ws, 77.0, 55.0).as_deref(), Some("tile"));
                        assert_eq!(hit(ws, 77.0, 51.0), None);
                        assert_eq!(hit(ws, 77.0, 74.0), None);

                        let float = b(65.0, 40.0, 180.0, 90.0);
                        ws.surface.placement.floats.push(Float {
                            layer: "float".into(),
                            bounds: float,
                            wire_bounds: [0.0; 4],
                            blocks: vec!["a".into()],
                        });
                        ws.surface.painted.push(("a".into(), float));
                        assert_eq!(hit(ws, 77.0, 55.0), None);

                        ws.toolbar.header_buttons = [Some(b(60.0, 54.0, 32.0, 28.0)), Some(b(396.0, 54.0, 64.0, 28.0))];
                        assert_eq!(ws.header_action_band(bar(pane)), b(92.0, 54.0, 304.0, 28.0));
                        let lower = b(60.0, 162.0, 400.0, 28.0);
                        assert_eq!(ws.header_action_band(lower), lower);
                    })
                    .unwrap();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn handle_has_room_after_sidebar_toggle_and_controls_or_is_omitted() {
        let hb = bar(b(4.0, 0.0, 400.0, 50.0));
        let lead = crate::toolbar::CONTROLS_W;
        let toggle = b(4.0 + lead + 4.0, 2.0, 24.0, 24.0);
        let title = title_bar(hb, lead, Some(toggle));
        let buttons = button_rects(hb, TILED);
        let handle = drag_handle_rect(title, title_max(title, &buttons)).unwrap();
        assert_eq!(handle, b(hb.origin.x.as_f32() + lead + 39.0, 3.0, 24.0, 22.0));
        assert!(!handle.contains(&toggle.center()));
        assert!(handle.right() <= buttons[0].1.origin.x);

        let hb = bar(b(4.0, 0.0, 140.0, 50.0));
        let title = title_bar(hb, lead, Some(toggle));
        assert_eq!(drag_handle_rect(title, title_max(title, &button_rects(hb, TILED))), None);
    }

    #[::core::prelude::v1::test]
    fn narrow_cards_fit_all_six_buttons() {
        let hb = bar(b(0.0, 50.0, 80.0, 300.0));
        let rects = button_rects(hb, FLOATING);
        assert_eq!(rects.iter().map(|(b, _)| *b).collect::<Vec<_>>(), FLOATING);
        assert!(rects[0].1.origin.x >= hb.origin.x);
        assert_eq!(rects.last().unwrap().1.right(), hb.right() - px(BTN_INSET));
        assert!(rects.windows(2).all(|pair| pair[0].1.right() < pair[1].1.origin.x));
    }

    #[::core::prelude::v1::test]
    fn zoomed_buttons_follow_the_zoomed_block_not_keyboard_focus() {
        for field in ["zoomed_block_id", "tiled_zoomed_block_id"] {
            let w = serde_json::json!({(field): "a", "focused_block_id": "f"});
            let w = Some(RexWindow::of(&w));
            let zoomed = Allow::for_block(w, "a");
            let other = Allow::for_block(w, "f");
            assert_eq!(zoomed.tiled_buttons(), &[Zoom, Close]);
            assert_eq!(other.tiled_buttons(), &[SplitRight, SplitDown, FloatButton, Zoom, Close]);
            assert_eq!(Zoom.label(zoomed.zoomed), "Restore Pane");
            assert_eq!(Zoom.label(other.zoomed), "Zoom Pane");
        }
    }

    #[::core::prelude::v1::test]
    fn a_lone_pane_can_split_but_not_float_zoom_or_close() {
        let lone = Allow { panes: 1, zoomed: false };
        assert!(lone.enabled(HeaderBtn::SplitRight) && lone.enabled(HeaderBtn::SplitDown));
        assert!(!lone.enabled(HeaderBtn::Float) && !lone.enabled(HeaderBtn::Zoom) && !lone.enabled(HeaderBtn::Close));
        let two = Allow { panes: 2, zoomed: false };
        assert!(TILED.iter().all(|b| two.enabled(*b)));
        // A zoom can always be undone.
        assert!(Allow { panes: 1, zoomed: true }.enabled(HeaderBtn::Zoom));
    }

    #[::core::prelude::v1::test]
    fn floating_buttons_and_tooltips_use_the_configurable_shortcuts() {
        assert_eq!(FLOATING, &[SplitRight, SplitDown, Dock, Zoom, Minimize, Close]);
        let keys = crate::keybind::Keymap::default();
        assert_eq!(Dock.label(false), "Dock Pane");
        assert_eq!(Dock.hint(&keys).as_deref(), Some("Ctrl+Alt+⏎"));
        assert_eq!(FloatButton.hint(&keys), Dock.hint(&keys));
        assert_eq!(Minimize.label(false), "Minimize Floating Window");
        assert_eq!(Minimize.hint(&keys).as_deref(), Some("Ctrl+Shift+M"));
        assert_eq!(Zoom.hint(&keys).as_deref(), Some("Ctrl+Shift+⏎"));
    }

    #[::core::prelude::v1::test]
    fn hover_uses_the_whole_frontmost_surface_including_a_floats_split_gap() {
        let placement = Placement {
            panes: vec![
                ("tile".into(), b(0.0, 0.0, 800.0, 600.0)),
                ("a".into(), b(200.0, 100.0, 190.0, 300.0)),
                ("b".into(), b(400.0, 100.0, 190.0, 300.0)),
            ],
            floats: vec![Float {
                layer: "card".into(),
                bounds: b(200.0, 100.0, 390.0, 300.0),
                wire_bounds: [0.0; 4],
                blocks: vec!["a".into(), "b".into()],
            }],
            ..Placement::default()
        };
        let shelf = crate::float_shelf::FloatShelf::default();
        let hover = |x, y| {
            surface_at(&placement, &placement.panes, point(px(x), px(y)), &shelf, None)
                .map(|(surface, _)| surface.key())
        };
        assert_eq!(hover(50.0, 300.0), Some("tile"));
        assert_eq!(hover(310.0, 300.0), Some("card"));
        assert_eq!(hover(395.0, 300.0), Some("card"));
        assert_eq!(hover(900.0, 300.0), None);
    }
}
