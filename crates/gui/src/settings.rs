//! What the user chose in the app, kept in `~/.config/rex-gui/settings.json`.
//! Anything left out takes its default, so the file can stay short, while saves
//! merge cleanly with existing keys so neither window drops the other's settings.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{Map, Value};

use crate::{theme::Theme, themes};

/// Defines a small string-backed settings enum with `ALL`, `key()`, `label()`, and `parse()`.
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $var:ident => ($key:literal, $label:literal)
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        $vis enum $name {
            $(
                $(#[$vmeta])*
                $var,
            )*
        }

        #[allow(dead_code)]
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$var,)*];

            pub const fn key(self) -> &'static str {
                match self {
                    $(Self::$var => $key,)*
                }
            }

            pub const fn label(self) -> &'static str {
                match self {
                    $(Self::$var => $label,)*
                }
            }

            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.key() == s)
            }
        }

        impl EnumSetting for $name {
            fn values() -> &'static [Self] {
                Self::ALL
            }

            fn value_key(self) -> &'static str {
                self.key()
            }

            fn value_label(self) -> &'static str {
                self.label()
            }
        }
    };
}

/// A setting with a fixed set of values, which its action offers and takes
/// by the key `settings.json` stores.
pub trait EnumSetting: Copy + PartialEq + 'static {
    fn values() -> &'static [Self];
    fn value_key(self) -> &'static str;
    fn value_label(self) -> &'static str;
}

/// When a tiled pane shows its header bar of title and buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeaderMode {
    /// Always there, with the terminal sized below it.
    #[default]
    Always,
    /// Slides in over the pane's top edge while the pointer is near it.
    Hover,
    /// Only on request, over the pane's top edge.
    Hidden,
}

impl HeaderMode {
    pub const ALL: [Self; 3] = [Self::Always, Self::Hover, Self::Hidden];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Hover => "hover",
            Self::Hidden => "hidden",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Always => "Always show",
            Self::Hover => "Show on hover",
            Self::Hidden => "Hidden",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == s)
    }
}

impl EnumSetting for HeaderMode {
    fn values() -> &'static [Self] {
        &Self::ALL
    }

    fn value_key(self) -> &'static str {
        self.key()
    }

    fn value_label(self) -> &'static str {
        self.label()
    }
}

/// What a pane without focus gives up: its surface, the content drawn on
/// it, or both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fade {
    Off,
    /// The pane's background and cell colors step back; its text keeps its
    /// own colors.
    Surface,
    /// The text fades toward the surface; the surface keeps its color.
    Content,
    #[default]
    SurfaceContent,
}

impl Fade {
    pub const ALL: [Self; 4] = [Self::Off, Self::Surface, Self::Content, Self::SurfaceContent];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Surface => "surface",
            Self::Content => "content",
            Self::SurfaceContent => "surface_content",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Surface => "Surface",
            Self::Content => "Content",
            Self::SurfaceContent => "Surface & Content",
        }
    }

    pub(crate) fn opacities(self, amount: u8) -> (u8, u8) {
        let opacity = 100 - amount;
        match self {
            Self::Off => (100, 100),
            Self::Surface => (100, opacity),
            Self::Content => (opacity, 100),
            Self::SurfaceContent => (opacity, opacity),
        }
    }

    pub(crate) fn from_opacities(content: u8, surface: u8) -> Self {
        match (content < 100, surface < 100) {
            (false, false) => Self::Off,
            (false, true) => Self::Surface,
            (true, false) => Self::Content,
            (true, true) => Self::SurfaceContent,
        }
    }
}

/// The veils older files named: Low and Medium said how strong it was, not
/// what it covered, and both covered the surface and the content.
fn legacy_fade_amount(key: &str) -> Option<u8> {
    match key {
        "low" => Some(15),
        "medium" => Some(30),
        _ => None,
    }
}

impl EnumSetting for Fade {
    fn values() -> &'static [Self] {
        &Self::ALL
    }

    fn value_key(self) -> &'static str {
        self.key()
    }

    fn value_label(self) -> &'static str {
        self.label()
    }
}

// Where the session and its tabs show: in one row above or below the panes,
// as the Rex app has them, or in a sidebar on the left or right. In the Mac
// app's order, which Toggle Toolbar Layout steps through.
str_enum! {
    pub enum ToolbarLayout {
        #[default]
        Above => ("above", "Above"),
        Below => ("below", "Below"),
        Left => ("left", "Left Side"),
        Right => ("right", "Right Side"),
    }
}

impl ToolbarLayout {
    /// The sessions and tabs are in a sidebar, under a title row, rather
    /// than in a toolbar row of their own.
    pub const fn has_sidebar(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    pub const fn is_below(self) -> bool {
        matches!(self, Self::Below)
    }

    pub const fn is_right(self) -> bool {
        matches!(self, Self::Right)
    }

    /// The other orientation: tabs in a sidebar for a toolbar row, and a
    /// toolbar row for a sidebar, each on the side the Mac switches to.
    pub const fn flipped(self) -> Self {
        if self.has_sidebar() { Self::Above } else { Self::Left }
    }
}

const DEFAULT_SIDEBAR_WIDTH: f32 = 232.0;

str_enum! {
    pub enum SidebarSwipeMode {
        #[default]
        Swipe => ("swipe", "Swipe"),
        OptionSwipe => ("option_swipe", "Alt-swipe"),
        Off => ("off", "Off"),
    }
}

pub(crate) fn clamp_sidebar_width(width: f32) -> f32 {
    width.clamp(180.0, 420.0)
}

impl Settings {
    /// The width the sidebar draws at, in a window `viewport` wide. Keeping
    /// the width is its saved pixel width; without it the sidebar keeps the
    /// share of the window it had when the setting changed, so it grows and
    /// shrinks with the window, still between the width limits. Neither
    /// changes the saved width.
    pub fn sidebar_width_at(&self, viewport: f32, share: Option<f32>) -> f32 {
        let width = match share {
            Some(share) if !self.preserve_sidebar_width && viewport > 0.0 => share * viewport,
            _ => self.sidebar_width,
        };
        clamp_sidebar_width(width)
    }
}

str_enum! {
    pub enum SidebarTextSize {
        #[default]
        System => ("system", "System"),
        Small => ("small", "12 pt"),
        Medium => ("medium", "13 pt"),
        Fourteen => ("14", "14 pt"),
        Large => ("large", "15 pt"),
    }
}

impl SidebarTextSize {
    pub(crate) const BASE_PX: f32 = 13.0;
    pub(crate) const STOPS: [Self; 3] = [Self::System, Self::Fourteen, Self::Large];

    /// Legacy explicit sizes keep their label but share the left end of the slider.
    pub(crate) fn stop(self) -> usize {
        Self::STOPS.iter().position(|&size| size == self).unwrap_or(0)
    }

    pub(crate) fn stepped(self, by: i64) -> Self {
        let stop = (self.stop() as i64).saturating_add(by).clamp(0, (Self::STOPS.len() - 1) as i64);
        Self::STOPS[stop as usize]
    }

    pub(crate) const fn logical_px(self, system_px: f32) -> f32 {
        match self {
            Self::System => system_px,
            Self::Small => 12.0,
            Self::Medium => Self::BASE_PX,
            Self::Fourteen => 14.0,
            Self::Large => 15.0,
        }
    }

    /// A numeric binding always picks an explicit size, even at 13 pt.
    pub(crate) fn nearest(points: f64) -> Self {
        match points.clamp(12.0, 15.0) {
            p if p <= 12.5 => Self::Small,
            p if p <= 13.5 => Self::Medium,
            p if p <= 14.5 => Self::Fourteen,
            _ => Self::Large,
        }
    }
}

str_enum! {
    pub enum ColorScheme {
        #[default]
        Auto => ("auto", "Auto"),
        Light => ("light", "Light"),
        Dark => ("dark", "Dark"),
    }
}

impl ColorScheme {
    pub const fn as_appearance(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Light => Some(false),
            Self::Dark => Some(true),
        }
    }

    pub const fn from_appearance(appearance: Option<bool>) -> Self {
        match appearance {
            None => Self::Auto,
            Some(false) => Self::Light,
            Some(true) => Self::Dark,
        }
    }
}

// Whether the Above layout's toolbar takes its own row, folds to a strip
// that shows it on hover, or stays out of the way until it is asked for.
str_enum! {
    pub enum ToolbarBehavior {
        #[default]
        AlwaysShow => ("always", "Always show"),
        ShowOnHover => ("hover", "Show on hover"),
        Hidden => ("hidden", "Hidden"),
    }
}

str_enum! {
    pub enum PaneStyle {
        #[default]
        Comfortable => ("comfortable", "Comfortable"),
        Compact => ("compact", "Compact"),
    }
}

/// The color of the edge around the focused pane: one of the swatches the
/// Mac's page offers, the terminal's text color that older files chose from
/// a popup, or any other color a file names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HighlightColor {
    /// The theme's accent, which stands in for the Mac's blue.
    #[default]
    Accent,
    Red,
    LightBlue,
    Green,
    Amber,
    Cyan,
    Purple,
    White,
    /// The terminal's text color, offered by a popup before the swatches.
    TerminalText,
    /// A color no swatch names, kept so a saved choice survives.
    Custom(u32),
}

impl HighlightColor {
    /// The swatches in the Mac's order: its blue is the theme's accent, then
    /// the ANSI colors nearest the rest, and a white after a divider.
    pub const SWATCHES: [Self; 8] =
        [Self::Accent, Self::Red, Self::LightBlue, Self::Green, Self::Amber, Self::Cyan, Self::Purple, Self::White];
    /// Every named value: the swatches, then the popup's Terminal text.
    pub const ALL: [Self; 9] = [
        Self::Accent,
        Self::Red,
        Self::LightBlue,
        Self::Green,
        Self::Amber,
        Self::Cyan,
        Self::Purple,
        Self::White,
        Self::TerminalText,
    ];

    /// What `settings.json` stores: the swatch's name, or `#rrggbb`.
    pub fn key(self) -> String {
        match self {
            Self::Accent => "accent".to_owned(),
            Self::Red => "red".to_owned(),
            Self::LightBlue => "light_blue".to_owned(),
            Self::Green => "green".to_owned(),
            Self::Amber => "amber".to_owned(),
            Self::Cyan => "cyan".to_owned(),
            Self::Purple => "purple".to_owned(),
            Self::White => "white".to_owned(),
            Self::TerminalText => "terminal_text".to_owned(),
            Self::Custom(rgb) => format!("#{rgb:06x}"),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Accent => "Accent",
            Self::Red => "Red",
            Self::LightBlue => "Light Blue",
            Self::Green => "Green",
            Self::Amber => "Amber",
            Self::Cyan => "Cyan",
            Self::Purple => "Purple",
            Self::White => "White",
            Self::TerminalText => "Terminal text",
            Self::Custom(_) => "Custom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let named = match s {
            "accent" => Self::Accent,
            "red" => Self::Red,
            "light_blue" => Self::LightBlue,
            "green" => Self::Green,
            "amber" => Self::Amber,
            "cyan" => Self::Cyan,
            "purple" => Self::Purple,
            "white" => Self::White,
            "terminal_text" => Self::TerminalText,
            hex => {
                let digits = hex.strip_prefix('#').unwrap_or(hex);
                if digits.len() != 6 {
                    return None;
                }
                return u32::from_str_radix(digits, 16).ok().map(Self::Custom);
            }
        };
        Some(named)
    }
}

// How the active pane's highlight reaches a newly focused pane. The
// Animation style still decides whether anything moves at all.
str_enum! {
    pub enum HighlightAnimation {
        #[default]
        Fade => ("fade", "Fade"),
        Off => ("off", "Off"),
    }
}

impl HighlightAnimation {
    // Action spellings are declared separately from the settings file format.
    fn from_legacy_key(s: &str) -> Option<Self> {
        match s {
            "move" => Some(Self::Fade),
            _ => None,
        }
    }
}

// When a pane draws a bar along its top for its program's work: never, only
// while the program gives a percentage, or also as a sweep while it gives none.
str_enum! {
    pub enum PaneProgress {
        #[default]
        Off => ("off", "Off"),
        Percentage => ("percentage", "Progress only"),
        Always => ("always", "Always"),
    }
}

str_enum! {
    pub enum MinimizedFloatCorner {
        TopLeft => ("top_left", "Top Left"),
        TopRight => ("top_right", "Top Right"),
        BottomLeft => ("bottom_left", "Bottom Left"),
        #[default]
        BottomRight => ("bottom_right", "Bottom Right"),
    }
}

str_enum! {
    pub enum PanePaddingColor {
        Off => ("off", "Off"),
        #[default]
        Automatic => ("automatic", "Automatic"),
        Always => ("always", "Always"),
    }
}

/// The steps, in percent, of the active pane highlight's opacity.
pub const HIGHLIGHT_OPACITY: std::ops::RangeInclusive<u8> = 10..=100;
/// Percent one step of the highlight opacity slider moves.
pub const HIGHLIGHT_OPACITY_STEP: u8 = 10;
/// Pixels between a pane's edges and its text, each way.
pub const PADDING: std::ops::RangeInclusive<u8> = 0..=48;
/// Pixels one step of the padding stepper moves.
pub const PADDING_STEP: u8 = 2;
/// The terminal's line height adjustment, in percent of the natural height.
pub const LINE_HEIGHT_PCT: std::ops::RangeInclusive<i16> = -25..=100;
/// Percent one step of the line height stepper moves.
pub const LINE_HEIGHT_STEP: i16 = 5;
/// Extra space between terminal characters, in percent of the advance.
pub const CHARACTER_SPACING_PCT: std::ops::RangeInclusive<i16> = -50..=100;
/// Extra space between terminal characters, in pixels of the advance.
pub const CHARACTER_SPACING_PX: std::ops::RangeInclusive<i16> = -5..=20;
/// The OpenType weight class terminal text is set in.
pub const FONT_WEIGHTS: std::ops::RangeInclusive<u16> = 100..=900;
/// The range accepted by the legacy fade amount action and settings key.
pub const PANE_FADE_AMOUNT: std::ops::RangeInclusive<u8> = 5..=60;
pub const DEFAULT_PANE_FADE_AMOUNT: u8 = 30;
pub const INACTIVE_OPACITY_MAX: u8 = 100;
pub const INACTIVE_OPACITY_STEP: u8 = 5;
const DEFAULT_INACTIVE_OPACITY: u8 = INACTIVE_OPACITY_MAX - DEFAULT_PANE_FADE_AMOUNT;
/// The cursor's custom blink interval, in milliseconds.
pub const BLINK_INTERVAL: std::ops::RangeInclusive<u16> = 100..=2000;
/// Milliseconds one step of the blink interval stepper moves.
pub const BLINK_STEP: u16 = 50;
/// Percent one step of the sound volume slider moves.
pub const SOUND_VOLUME_STEP: u8 = 10;
const DEFAULT_HIGHLIGHT_OPACITY: u8 = 100;

fn inactive_opacities(v: &Map<String, Value>) -> (u8, u8) {
    let key = v.get("pane_fade").and_then(Value::as_str).unwrap_or_default();
    let mode = Fade::ALL.into_iter().find(|fade| fade.key() == key).unwrap_or_default();
    let amount = v.get("pane_fade_amount").and_then(Value::as_u64).map_or_else(
        || legacy_fade_amount(key).unwrap_or(DEFAULT_PANE_FADE_AMOUNT),
        |n| n.clamp(u64::from(*PANE_FADE_AMOUNT.start()), u64::from(*PANE_FADE_AMOUNT.end())) as u8,
    );
    let (content, surface) = mode.opacities(amount);
    let opacity = |key: &str, fallback| {
        v.get(key).and_then(Value::as_u64).map_or(fallback, |n| n.min(u64::from(INACTIVE_OPACITY_MAX)) as u8)
    };
    (opacity("inactive_content_opacity", content), opacity("inactive_surface_opacity", surface))
}

str_enum! {
    pub enum AnimationStyle {
        #[default]
        Snappy => ("snappy", "Snappy"),
        Natural => ("natural", "Natural"),
        Off => ("off", "Off"),
    }
}

// How the Settings icon tiles are finished: as lit glass, as one flat
// colour, or with no colour and the glyph in the text colour.
str_enum! {
    pub enum IconStyle {
        #[default]
        Glass => ("glass", "Glass"),
        Flat => ("flat", "Flat"),
        Monochrome => ("monochrome", "Monochrome"),
    }
}

str_enum! {
    pub enum ClosePolicy {
        #[default]
        Existing => ("existing", "Existing safeguards"),
        Extended => ("extended", "Longer undo"),
        Busy => ("busy", "Ask if busy"),
        Always => ("always", "Always ask"),
    }
}

impl ClosePolicy {
    pub(crate) fn checks_work(self) -> bool {
        matches!(self, Self::Always | Self::Busy)
    }
}

str_enum! {
    pub enum LastTabClosing {
        #[default]
        CloseSession => ("close_session", "Close session"),
        KeepSession => ("keep_session", "Keep session"),
    }
}

str_enum! {
    pub enum TabIconColor {
        #[default]
        Always => ("always", "Always"),
        ActivePanes => ("active_panes", "For active panes"),
        ActiveOnly => ("active_tabs", "For active tabs"),
        Never => ("never", "Never"),
    }
}

str_enum! {
    pub enum ShellIconTheme {
        #[default]
        Default => ("default", "Default"),
        Theme => ("theme", "Use theme"),
        Accent => ("accent", "Use theme accent"),
    }
}

str_enum! {
    pub enum FontStyle {
        #[default]
        Regular => ("regular", "Regular"),
        Italic => ("italic", "Italic"),
        Bold => ("bold", "Bold"),
        BoldItalic => ("bold-italic", "Bold Italic"),
    }
}

/// A face the terminal font installs, by the style name fontconfig gives it,
/// remembered with the family it belongs to: the same name can mean another
/// weight in another family, and a family change drops the choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFace {
    /// The family the face was chosen from.
    pub family: String,
    /// The style name, such as "Light" or "Book".
    pub style: String,
}

// The stroke weight terminal text is set in. The family's installed face
// nearest the weight draws it.
str_enum! {
    pub enum TerminalFontWeight {
        Thin => ("thin", "Thin"),
        ExtraLight => ("extra_light", "Extra Light"),
        Light => ("light", "Light"),
        #[default]
        Regular => ("regular", "Regular"),
        Medium => ("medium", "Medium"),
        SemiBold => ("semibold", "Semibold"),
        Bold => ("bold", "Bold"),
        ExtraBold => ("extra_bold", "Extra Bold"),
        Black => ("black", "Black"),
    }
}

impl TerminalFontWeight {
    /// The OpenType weight class, 100 to 900.
    pub const fn number(self) -> u16 {
        match self {
            Self::Thin => 100,
            Self::ExtraLight => 200,
            Self::Light => 300,
            Self::Regular => 400,
            Self::Medium => 500,
            Self::SemiBold => 600,
            Self::Bold => 700,
            Self::ExtraBold => 800,
            Self::Black => 900,
        }
    }

    /// The weight a name or number names. Files and remote calls written
    /// before weight was a number use the key, such as `bold` or
    /// `extra_light`; the label, such as `Bold` or `Extra Light`, reads too.
    pub fn parse_any(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Ok(number) = text.parse::<u16>() {
            return Self::ALL.iter().copied().find(|weight| weight.number() == number);
        }
        let key = text.to_ascii_lowercase().replace([' ', '-'], "_");
        let key = match key.as_str() {
            "extralight" => "extra_light",
            "semibold" | "semi_bold" => "semibold",
            "extrabold" => "extra_bold",
            _ => key.as_str(),
        };
        Self::parse(key)
    }
}

const FONT_WEIGHT_SETTING: &str = "client.setting.terminal.typography.weight";

/// The old numeric-weight shortcut key a saved numeric one replaces, such as
/// `…weight=700` for `…weight=bold`.
fn legacy_weight_shortcut(id: &str) -> Option<String> {
    let number = id.strip_prefix(FONT_WEIGHT_SETTING)?.strip_prefix('=')?.parse::<u16>().ok()?;
    let weight = TerminalFontWeight::ALL.iter().copied().find(|weight| weight.number() == number)?;
    Some(format!("{FONT_WEIGHT_SETTING}={}", weight.key()))
}

// Whether Character spacing is a share of the character's advance or whole
// pixels added to it.
str_enum! {
    pub enum CharacterSpacingUnit {
        #[default]
        Percent => ("percent", "%"),
        Pixels => ("px", "px"),
    }
}

// Which of the bold and italic attributes a program sets are drawn in the
// font's bold and italic faces; the rest are drawn upright and regular.
str_enum! {
    pub enum RenderBoldItalic {
        #[default]
        Both => ("both", "Both"),
        BoldOnly => ("bold", "Bold only"),
        ItalicOnly => ("italic", "Italic only"),
        Neither => ("neither", "Neither"),
    }
}

impl RenderBoldItalic {
    pub const fn bold(self) -> bool {
        matches!(self, Self::Both | Self::BoldOnly)
    }

    pub const fn italic(self) -> bool {
        matches!(self, Self::Both | Self::ItalicOnly)
    }
}

// When bold text in one of the eight standard ANSI colors is drawn in the
// matching bright color.
str_enum! {
    pub enum BoldBright {
        #[default]
        Off => ("off", "Off"),
        Always => ("always", "Always"),
        LightThemes => ("light_themes", "For light themes"),
        DarkThemes => ("dark_themes", "For dark themes"),
    }
}

impl BoldBright {
    /// `dark` is the effective interface appearance, which picks the theme slot.
    pub const fn applies(self, dark: bool) -> bool {
        match self {
            Self::Off => false,
            Self::Always => true,
            Self::LightThemes => !dark,
            Self::DarkThemes => dark,
        }
    }
}

str_enum! {
    pub enum TerminalCursorStyle {
        #[default]
        Block => ("block", "Block"),
        Bar => ("bar", "Bar"),
        Underline => ("underline", "Underline"),
    }
}

str_enum! {
    pub enum BlinkSpeed {
        Off => ("off", "Off"),
        Slow => ("slow", "Slow"),
        #[default]
        Normal => ("normal", "Normal"),
        Fast => ("fast", "Fast"),
        Custom => ("custom", "Custom"),
    }
}

impl BlinkSpeed {
    /// Half-period between visible and hidden cursor phases (`None` keeps
    /// the cursor steady). Custom takes `custom_ms`, the blink interval.
    pub const fn half_period(self, custom_ms: u16) -> Option<Duration> {
        match self {
            Self::Off => None,
            Self::Slow => Some(Duration::from_millis(750)),
            Self::Normal => Some(Duration::from_millis(530)),
            Self::Fast => Some(Duration::from_millis(300)),
            Self::Custom => Some(Duration::from_millis(custom_ms as u64)),
        }
    }
}

str_enum! {
    pub enum SelectionColorSource {
        #[default]
        Theme => ("theme", "Theme"),
        CellForeground => ("cell_foreground", "Cell Foreground"),
        CellBackground => ("cell_background", "Cell Background"),
    }
}

str_enum! {
    pub enum LinkHandling {
        #[default]
        CtrlClick => ("ctrl_click", "Ctrl+Click"),
        Click => ("click", "Click"),
        Off => ("off", "Off"),
    }
}

// Whether a link to an app (any scheme but web, mail and file) opens on a
// click. Any program in a terminal can print one, so the default asks.
str_enum! {
    pub enum CustomSchemes {
        #[default]
        AskFirst => ("ask_first", "Ask First"),
        AlwaysOpen => ("always_open", "Always Open"),
        NeverOpen => ("never_open", "Never Open"),
    }
}

str_enum! {
    pub enum NotificationPosition {
        TopLeft => ("top_left", "Top left"),
        TopCenter => ("top_center", "Top center"),
        TopRight => ("top_right", "Top right"),
        BottomLeft => ("bottom_left", "Bottom left"),
        BottomCenter => ("bottom_center", "Bottom center"),
        #[default]
        BottomRight => ("bottom_right", "Bottom right"),
    }
}

// The sound a status plays. The Mac's names come first, and each maps onto a
// freedesktop sound-theme event `canberra-gtk-play` plays (see
// `notify::sound_spec`). Default, Subtle, Chime and Glass are names earlier
// versions offered: a saved one still plays, and the popup leaves them out.
str_enum! {
    pub enum SoundChoice {
        #[default]
        Attention => ("attention", "Attention"),
        Warning => ("warning", "Warning"),
        Error => ("error", "Error"),
        Success => ("success", "Success"),
        Ready => ("ready", "Ready"),
        Tap => ("tap", "Tap"),
        Default => ("default", "Default"),
        Subtle => ("subtle", "Subtle"),
        Chime => ("chime", "Chime"),
        Glass => ("glass", "Glass"),
    }
}

impl SoundChoice {
    /// What the Sound popup offers: the Mac's names that a sound theme has an
    /// event for. Loading has no event for progress, so it stays out.
    pub const OFFERED: &'static [Self] =
        &[Self::Attention, Self::Warning, Self::Error, Self::Success, Self::Ready, Self::Tap];
}

str_enum! {
    pub enum HostIcon {
        #[default]
        Globe => ("globe", "Globe"),
        Server => ("server", "Server"),
        Laptop => ("laptop", "Laptop"),
        Cloud => ("cloud", "Cloud"),
        Terminal => ("terminal", "Terminal"),
    }
}

impl HostIcon {
    pub const fn icon(self) -> crate::icons::IconName {
        use crate::icons::IconName;
        match self {
            Self::Globe => IconName::Globe,
            Self::Server => IconName::Server,
            Self::Laptop => IconName::Laptop,
            Self::Cloud => IconName::Cloud,
            Self::Terminal => IconName::Terminal,
        }
    }

    /// The solid drawing a host's tile in Settings shows. Everywhere else,
    /// such as the session switcher, a host keeps its Lucide outline.
    pub const fn glyph(self) -> crate::glyphs::Glyph {
        use crate::glyphs::Glyph;
        match self {
            Self::Globe => Glyph::Globe,
            Self::Server => Glyph::Server,
            Self::Laptop => Glyph::Laptop,
            Self::Cloud => Glyph::Cloud,
            Self::Terminal => Glyph::Terminal,
        }
    }
}

str_enum! {
    pub enum TerminalAnchoring {
        #[default]
        Top => ("top", "Top"),
        Bottom => ("bottom", "Bottom"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Working,
    Blocked,
    Error,
    Done,
}

impl ActivityKind {
    pub const ALL: [Self; 4] = [Self::Working, Self::Blocked, Self::Error, Self::Done];

    const fn key(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Error => "error",
            Self::Done => "done",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Blocked => "Blocked",
            Self::Error => "Error",
            Self::Done => "Done",
        }
    }

    pub const fn accent_color(self) -> u32 {
        match self {
            Self::Working => 0x1d7dfa,
            Self::Blocked => 0xf59e0b,
            Self::Error => 0xe8483c,
            Self::Done => 0x34c759,
        }
    }

    pub const fn glyph(self) -> &'static str {
        match self {
            Self::Working => "•••",
            Self::Blocked => "!",
            Self::Error => "▲",
            Self::Done => "✓",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivityRule {
    /// Masks this status without changing its saved channel choices.
    pub enabled: bool,
    pub tabs: bool,
    pub notifications: bool,
    pub dock_badge: bool,
    pub play_sound: bool,
    pub sound: SoundChoice,
}

impl ActivityRule {
    pub fn default_for(kind: ActivityKind) -> Self {
        match kind {
            // The Mac's Working page starts with no sound, so its Sound row is hidden.
            ActivityKind::Working => Self {
                enabled: true,
                tabs: true,
                notifications: false,
                dock_badge: false,
                play_sound: false,
                sound: SoundChoice::Attention,
            },
            ActivityKind::Blocked => Self {
                enabled: true,
                tabs: true,
                notifications: true,
                dock_badge: true,
                play_sound: true,
                sound: SoundChoice::Attention,
            },
            ActivityKind::Error => Self {
                enabled: true,
                tabs: true,
                notifications: true,
                dock_badge: true,
                play_sound: true,
                sound: SoundChoice::Error,
            },
            ActivityKind::Done => Self {
                enabled: true,
                tabs: true,
                notifications: true,
                dock_badge: true,
                play_sound: true,
                sound: SoundChoice::Success,
            },
        }
    }

    /// What the status row lists as on, independent of global channel settings.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.enabled && self.tabs {
            parts.push("Tabs");
        }
        if self.enabled && self.notifications {
            parts.push("Notifications");
        }
        if self.enabled && self.dock_badge {
            parts.push("Dock Badge");
        }
        if self.enabled && self.play_sound {
            parts.push("Sound");
        }
        if parts.is_empty() { "Off".to_owned() } else { parts.join(", ") }
    }

    fn parse(v: &Value, kind: ActivityKind) -> Self {
        let def = Self::default_for(kind);
        let saved_sound = v["sound"].as_str();
        Self {
            enabled: v["enabled"].as_bool().unwrap_or(def.enabled),
            tabs: v["tabs"].as_bool().unwrap_or(def.tabs),
            notifications: v["notifications"].as_bool().unwrap_or(def.notifications),
            dock_badge: v["dock_badge"].as_bool().unwrap_or(def.dock_badge),
            // A file from before the Play sound switch silenced a status by
            // choosing the None sound, which is no longer a choice.
            play_sound: v["play_sound"].as_bool().unwrap_or(match saved_sound {
                Some("none") => false,
                Some(_) => true,
                None => def.play_sound,
            }),
            sound: saved_sound.and_then(SoundChoice::parse).unwrap_or(def.sound),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteHost {
    pub id: String,
    pub name: String,
    pub address: String,
    pub icon: HostIcon,
    pub paused: bool,
    pub home_key: Option<String>,
    pub allow_script_questions: bool,
    pub(crate) script_questions_identity: Option<String>,
}

mod persistence;
pub(crate) mod remote_control;

pub(crate) use persistence::lock_sibling;

// An older Settings writer preserves unknown fields, but replaces the
// download choice with a plain boolean on every off/on cycle.
const PAIRED_DOWNLOAD: &str = "download-and-install";

const SCRIPT_QUESTIONS_VERSION: &str = "script_questions_version";
const LEGACY_ALLOW_SCRIPT_QUESTIONS: &str = "allow_script_questions";
const SCRIPT_QUESTIONS_ENDPOINT: &str = "script_questions_endpoint";
const LOCAL_ALLOW_SCRIPT_QUESTIONS: &str = "local_allow_script_questions";
const SCRIPT_QUESTIONS_IDENTITY: &str = "script_questions_identity";

impl RemoteHost {
    fn from_json(value: &Value) -> Option<Self> {
        let address = value["address"].as_str()?;
        let allowed = value[SCRIPT_QUESTIONS_ENDPOINT]
            .as_str()
            .is_some_and(|saved| rex_core::server::permission_endpoint(address).as_deref() == Some(saved));
        Some(Self {
            id: value["id"].as_str()?.to_owned(),
            name: value["name"].as_str()?.to_owned(),
            address: address.to_owned(),
            icon: value["icon"].as_str().and_then(HostIcon::parse).unwrap_or_default(),
            paused: value["paused"].as_bool().unwrap_or(false),
            home_key: value["home_key"].as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned),
            allow_script_questions: allowed,
            script_questions_identity: value[SCRIPT_QUESTIONS_IDENTITY].as_str().map(str::to_owned),
        })
    }

    pub(crate) fn unique_question_host<'a>(rows: &'a [Self], raw_address: &str) -> Option<&'a Self> {
        use rex_core::server::permission_endpoint;
        let endpoint = permission_endpoint(raw_address)?;
        let mut matches = rows.iter().filter(|h| permission_endpoint(&h.address).as_ref() == Some(&endpoint));
        let host = matches.next()?;
        if matches.next().is_some()
            || host.id.trim().is_empty()
            || rows.iter().any(|h| !std::ptr::eq(h, host) && h.id == host.id)
        {
            return None;
        }
        Some(host)
    }
}

pub(crate) fn same_question_address(a: &str, b: &str) -> bool {
    use rex_core::server::permission_endpoint;
    a == b || permission_endpoint(a).is_some_and(|endpoint| permission_endpoint(b).as_ref() == Some(&endpoint))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutEntry {
    /// The key in the settings file, unique among rows: the action's
    /// shortcut ID, or that ID and the value its argument takes, as
    /// `client.tab.goto=1`.
    pub id: String,
    pub group: &'static str,
    /// Every key that runs the action while the user hasn't changed them.
    pub default_keys: &'static [&'static str],
    /// The keys the user chose. `None` until they record one, then every key
    /// the action has, so an action can carry several. `Some` of nothing
    /// leaves it with none: the user cleared all of them.
    pub custom_keys: Option<Vec<String>>,
}

impl ShortcutEntry {
    /// The row's name: the palette row the ID binds. One name for one action,
    /// so a user who finds an action in the palette finds it here under the
    /// same words, and no list of names can drift from the registry.
    pub fn label(&self) -> &str {
        crate::commands::by_shortcut(&self.id).map_or(self.id.as_str(), |e| crate::commands::without_ellipsis(&e.title))
    }

    /// Every key that runs the action now, in the order they were recorded.
    pub fn effective_keys(&self) -> Vec<&str> {
        match &self.custom_keys {
            Some(keys) => keys.iter().map(String::as_str).collect(),
            None => self.default_keys.to_vec(),
        }
    }

    /// The first key, which the page's button and the palette's hint show.
    pub fn first_key(&self) -> Option<&str> {
        self.effective_keys().into_iter().next()
    }

    /// The keys the action's defaults give it, as the settings file spells
    /// them.
    pub fn defaults(&self) -> Vec<String> {
        self.default_keys.iter().map(|k| (*k).to_owned()).collect()
    }
}

/// The keys a saved shortcut entry holds: one key as a string, the form
/// older builds wrote, or a list for an action with several.
fn read_shortcut_keys(value: &Value) -> Option<Vec<String>> {
    let keys = |keys: &[Value]| -> Vec<String> {
        keys.iter().filter_map(Value::as_str).filter(|k| !k.is_empty()).map(str::to_owned).collect()
    };
    match value {
        // An older build cleared a key by saving an empty string.
        Value::String(key) => Some(keys(&[Value::String(key.clone())])),
        Value::Array(keys_in) => Some(keys(keys_in)),
        _ => None,
    }
}

/// Settings > Shortcuts' groups and rows, in the Mac app's order: a group's
/// heading, then each row's shortcut ID and its default keys, if it has any.
/// The names come from the registry without palette punctuation.
/// An action that needs an argument has no default and the page shows the
/// Mac's note in place of a key. Rows only this client has sit where the
/// Mac's nearest row is.
type Spec = (&'static str, &'static [(&'static str, &'static [&'static str])]);

const SPECS: &[Spec] = &[
    ("Window", &[("app.window_new", &[]), ("app.window_close", &[]), ("app.fullscreen", &["F11"]), ("app.close", &[])]),
    (
        "App",
        &[
            ("app.leader", &["Ctrl+Shift+Space"]),
            ("app.palette", &["Ctrl+Shift+P"]),
            (crate::commands::QUICK_TERMINAL_ACTION, &[]),
            ("app.settings", &["Ctrl+Shift+,"]),
            ("client.diagnostics", &["Ctrl+Shift+Alt+D"]),
            ("client.onboarding", &[]),
            ("client.version.copy", &[]),
            ("client.debug.copy", &[]),
            ("client.pair_device", &[]),
            ("client.notice.dismiss", &["Ctrl+Alt+Shift+."]),
            ("client.shortcuts.edit", &[]),
            ("client.agents.setup", &[]),
            ("client.server.restart", &[]),
            ("client.about", &[]),
            (crate::commands::INSTALL_AND_RELAUNCH, &[]),
            (crate::commands::RELAUNCH_WHEN_IDLE, &[]),
            ("client.help", &[]),
            ("app.quit", &["Ctrl+Shift+Q"]),
        ],
    ),
    (
        "Session",
        &[
            ("session.new", &["Ctrl+Shift+N"]),
            ("session.new_on_host", &["Ctrl+Alt+Shift+N"]),
            ("app.sessions", &["Ctrl+Shift+K"]),
            ("session.select", &[]),
            ("session.next", &[]),
            ("session.previous", &[]),
            ("session.rename", &[]),
            ("session.close", &[]),
            ("session.undo_close", &["Ctrl+Alt+Shift+T", "Super+Shift+T"]),
            ("session.refresh", &["Ctrl+Shift+R"]),
            ("session.collapse", &[]),
            ("session.expand", &[]),
            ("session.collapse_others", &[]),
            ("session.move.up", &[]),
            ("session.move.down", &[]),
        ],
    ),
    (
        "Host",
        &[
            ("client.host.switch", &[]),
            ("client.host.add", &[]),
            ("client.host.remove", &[]),
            ("client.host.disconnect", &[]),
            ("client.host.connect", &[]),
            ("client.host.forward_port", &[]),
        ],
    ),
    (
        "Tab",
        &[
            ("tab.new", &["Ctrl+Shift+T"]),
            ("tab.close", &[]),
            ("client.tab.close_others", &[]),
            ("tab.rename", &[]),
            ("tab.next", &["Ctrl+PgDn", "Ctrl+Shift+]"]),
            ("tab.prev", &["Ctrl+PgUp", "Ctrl+Shift+["]),
            ("client.tab.goto", &[]),
            // Go to Tab shows a place, so its values are its argument's.
            ("client.tab.goto=1", &["Ctrl+Shift+1"]),
            ("client.tab.goto=2", &["Ctrl+Shift+2"]),
            ("client.tab.goto=3", &["Ctrl+Shift+3"]),
            ("client.tab.goto=4", &["Ctrl+Shift+4"]),
            ("client.tab.goto=5", &["Ctrl+Shift+5"]),
            ("client.tab.goto=6", &["Ctrl+Shift+6"]),
            ("client.tab.goto=7", &["Ctrl+Shift+7"]),
            ("client.tab.goto=8", &["Ctrl+Shift+8"]),
            ("client.tab.goto=9", &["Ctrl+Shift+9"]),
            ("client.tab.move", &[]),
            ("client.tab.move.backward", &[]),
            ("client.tab.move.forward", &[]),
            ("client.tab.move_to_new_window", &[]),
            ("client.tab.move_to_previous_session", &[]),
            ("client.tab.move_to_next_session", &[]),
            ("client.tab.float", &[]),
            ("client.tab.mute", &[]),
            ("tab.unread", &["Ctrl+Alt+Shift+U"]),
            ("client.tab.move_into_current", &[]),
            (crate::commands::SHOW_TAB_WINDOW_ACTION, &[]),
            (crate::commands::RESTORE_TAB_WINDOW_ACTION, &[]),
        ],
    ),
    (
        "Pane",
        &[
            ("pane.split", &[]),
            ("pane.split_left", &[]),
            ("pane.split_right", &["Ctrl+Shift+D"]),
            ("pane.split_up", &[]),
            ("pane.split_down", &["Ctrl+Shift+E"]),
            ("pane.split_auto", &[]),
            ("pane.focus", &[]),
            ("pane.focus_left", &["Ctrl+Shift+Left"]),
            ("pane.focus_right", &["Ctrl+Shift+Right"]),
            ("pane.focus_up", &["Ctrl+Shift+Up"]),
            ("pane.focus_down", &["Ctrl+Shift+Down"]),
            ("pane.focus_next", &["Ctrl+Alt+]"]),
            ("pane.focus_previous", &["Ctrl+Alt+["]),
            ("app.navigate_back", &["Ctrl+Shift+'"]),
            ("app.navigate_forward", &[]),
            ("pane.move", &[]),
            ("pane.move.left", &[]),
            ("pane.move.right", &[]),
            ("pane.move.up", &[]),
            ("pane.move.down", &[]),
            ("pane.resize", &[]),
            ("pane.float", &["Ctrl+Alt+Enter"]),
            ("pane.new_floating", &[]),
            ("pane.minimize_floating", &["Ctrl+Shift+M"]),
            ("pane.minimize_all_floating", &[]),
            (crate::commands::SHOW_PANE_WINDOW_ACTION, &[]),
            ("pane.zoom", &["Ctrl+Shift+Enter"]),
            ("pane.close", &["Ctrl+Shift+W"]),
            ("pane.close_others", &[]),
            ("pane.balance", &[]),
            ("pane.move_to_new_tab", &[]),
            ("pane.move_to_tab", &[]),
            ("session.go_to_directory", &["Ctrl+Shift+G"]),
            ("app.anything", &["Ctrl+Shift+O"]),
            ("pane.view_activity", &[]),
            ("pane.insert_path", &["Ctrl+Shift+I"]),
            ("pane.insert_file", &[]),
            ("pane.upload", &[]),
            ("pane.download", &[]),
            ("pane.copy_id", &[]),
            ("pane.show_program_resume", &[]),
            ("pane.rename", &[]),
            ("view.paste", &["Ctrl+Shift+V"]),
            ("view.copy", &["Ctrl+Shift+C"]),
            ("view.select_all", &["Ctrl+Shift+A"]),
            ("view.copy_mode", &[]),
            ("pane.prompt_prev", &["Ctrl+Shift+PgUp"]),
            ("pane.prompt_next", &["Ctrl+Shift+PgDn"]),
            ("client.scroll.page_up", &[]),
            ("client.scroll.page_down", &[]),
            ("client.scroll.top", &[]),
            ("client.scroll.bottom", &[]),
            ("pane.clear_terminal", &[]),
            ("pane.reset_terminal", &[]),
        ],
    ),
    ("Keys", &[("client.mode.enter", &[]), ("client.mode.exit", &[]), ("client.mode.exit_all", &[])]),
    ("Find", &[("find.open", &["Ctrl+Shift+F"]), ("find.next", &[]), ("find.previous", &[])]),
    (
        "View",
        &[
            ("view.zoom_in", &["Ctrl+=", "Ctrl+Shift+="]),
            ("view.zoom_out", &["Ctrl+-"]),
            ("view.zoom_reset", &["Ctrl+0"]),
            ("app.sidebar", &["Ctrl+Shift+B"]),
            ("app.activity", &["Ctrl+Shift+."]),
            ("client.sidebar.activity.by_session", &[]),
            ("client.sidebar.activity.by_priority", &[]),
            ("client.sidebar.filter.focus", &[]),
            ("client.toolbar.tabs.focus", &[]),
            ("view.toolbar_layout", &["Ctrl+Shift+S"]),
            ("client.toolbar.reveal", &[]),
            ("client.pane_header.reveal", &[]),
            ("app.themes", &[]),
            ("client.theme.migrate_ghostty", &[]),
            ("client.theme.import", &[]),
            ("client.appearance.switch_mode", &[]),
            ("view.more_opaque", &[]),
            ("view.more_translucent", &[]),
            ("client.config.copy_path", &[]),
            ("client.config.reload", &[]),
        ],
    ),
];

pub fn default_shortcuts() -> Vec<ShortcutEntry> {
    let rows = SPECS.iter().flat_map(|(group, rows)| {
        rows.iter().map(move |&(id, default_keys)| ShortcutEntry {
            id: id.to_owned(),
            group,
            default_keys,
            custom_keys: None,
        })
    });
    rows.chain(setting_shortcuts()).collect()
}

/// One row per setting action that can run without a value, under the
/// Mac's Settings group: a switch flips, and other actions open an editor.
///
/// A choice among values this build knows also lists one row per value
/// beneath it, so a key can set one value without opening anything.
fn setting_shortcuts() -> Vec<ShortcutEntry> {
    let mut out = Vec::new();
    for decl in crate::setting_actions::DECLS {
        if !decl.requires_text_argument() {
            out.push(ShortcutEntry {
                id: decl.name.to_owned(),
                group: "Settings",
                default_keys: &[],
                custom_keys: None,
            });
        }
        for value in decl.bindable_values() {
            out.push(ShortcutEntry {
                id: format!("{}={value}", decl.name),
                group: "Settings",
                default_keys: &[],
                custom_keys: None,
            });
        }
    }
    out
}

pub const DEFAULT_ORIGIN: &str = "https://rex.superlogical.com";
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=64.0;
/// Points one step of the terminal font size stepper moves.
pub const FONT_SIZE_STEP: f32 = 1.0;
pub const OPACITY: std::ops::RangeInclusive<f32> = 0.3..=1.0;
/// The maximum value of the tab icon count setting.
pub const TAB_ICON_LIMIT: u8 = 5;
const VERTICAL_TAB_ICON_LIMIT: u8 = 3;

pub(crate) const SERVER_DEFAULT_FOLDER_LABEL: &str = "Server default";

/// Normalize the saved text without expanding `~` or checking the filesystem.
pub(crate) fn parse_new_session_default_folder(input: &str) -> Result<&str, &'static str> {
    if input.contains('\0') {
        return Err("The default folder cannot contain a NUL character.");
    }
    if input.contains(['\r', '\n']) {
        return Err("Enter the default folder on one line.");
    }
    let folder = input.trim();
    if folder.is_empty() || folder.starts_with('/') || folder == "~" || folder.starts_with("~/") {
        Ok(folder)
    } else {
        Err("Enter an absolute path, ~, or a path starting with ~/.")
    }
}

pub(crate) fn expand_home_path(value: &str, home: Option<&Path>) -> Option<PathBuf> {
    if value == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(suffix) = value.strip_prefix("~/") {
        // Path::join replaces the base if the suffix starts with a slash.
        return home.map(|home| home.join(suffix.trim_start_matches('/')));
    }
    let path = Path::new(value);
    path.is_absolute().then(|| path.to_path_buf())
}

/// Exact set of `Settings` fields wired live in the running main window and
/// editable from the Settings window. Any newly enabled control must be wired
/// into the app and added here.
#[cfg(test)]
pub const LIVE_SETTINGS_FIELDS: &[&str] = &[
    "active_pane_glow",
    "agents_name_sessions",
    "animate_blocked_tabs",
    "animation_style",
    "autobalance_splits",
    "blink_interval_ms",
    "blink_speed",
    "blocked_rule",
    "bold_bright",
    "bold_weight",
    "character_spacing_pct",
    "character_spacing_px",
    "character_spacing_unit",
    "check_for_updates_automatically",
    "client_label",
    "close_policy",
    "color_scheme",
    "confirm_multiline_paste",
    "copy_animation",
    "copy_on_select",
    "cursor_style",
    "cursor_trail",
    "custom_schemes",
    "cycle_visible_sessions",
    "developer_mode",
    "dock_badge",
    "done_rule",
    "download_updates_automatically",
    "error_rule",
    "extended_palette_dark",
    "extended_palette_light",
    "fade_inactive_windows",
    "focus_follows_mouse",
    "font_face",
    "font_fallbacks",
    "font_family",
    "font_size",
    "font_style",
    "font_weight",
    "force_cursor_style",
    "force_theme_palette",
    "highlight_active_pane",
    "highlight_animation",
    "highlight_color",
    "highlight_opacity",
    "icon_style",
    "improve_text_contrast",
    "inactive_content_opacity",
    "inactive_surface_opacity",
    "include_idle_processes",
    "install_updates_automatically",
    "last_tab_closing",
    "ligatures",
    "line_height_pct",
    "link_handling",
    "local_allow_script_questions",
    "minimized_float_corner",
    "new_quick_switcher",
    "new_session_default_folder",
    "notification_position",
    "opacity",
    "padding_x",
    "padding_y",
    "pane_headers",
    "pane_padding_color",
    "pane_padding_program_background",
    "pane_progress",
    "pane_shadows",
    "pane_style",
    "play_sounds",
    "prefer_generated",
    "preserve_sidebar_width",
    "quick_terminal_close_on_blur",
    "quick_terminal_host",
    "recent_paths",
    "remote_control",
    "remote_hosts",
    "render_bold_italic",
    "reopen_last_session",
    "right_click_menu",
    "rounded_selection",
    "selection_background",
    "selection_foreground",
    "shell_icon_theme",
    "shortcuts",
    "show_activity_in_tabs",
    "show_back_forward_buttons",
    "show_each_process_in_tabs",
    "show_key_hints",
    "show_system_notifications",
    "show_tab_icons",
    "show_tab_numbers",
    "sidebar_swipe",
    "sidebar_text_size",
    "smooth_scrolling",
    "smooth_terminal_resizing",
    "sound_volume",
    "ssh_agent_socket",
    "startup_command",
    "tab_icon_color",
    "tabs_fill_space",
    "tailscale_device_approval_notifications",
    "tailscale_failure_notifications",
    "tailscale_sign_in_notifications",
    "terminal_anchoring",
    "terminal_notifications",
    "theme_dark",
    "theme_light",
    "tint_with_theme",
    "toolbar_behavior",
    "toolbar_layout",
    "trackpad_gestures",
    "vim_list_motions",
    "working_rule",
];

/// `Settings` fields the app keeps for itself rather than offering as a
/// control, such as whether the walkthrough has run. The app must read them;
/// the Settings window never edits them.
#[cfg(test)]
pub const STATE_FIELDS: &[&str] = &["onboarded", "plain_http_notices", "sidebar_width"];

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickTerminalHost {
    Local,
    Remote { id: String, origin: Option<String> },
    // Keep a malformed choice distinct from an intentional local selection.
    Invalid,
}

impl QuickTerminalHost {
    pub fn fingerprint(value: &str) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for byte in Sha256::digest(value) {
            write!(hex, "{byte:02x}").unwrap();
        }
        hex
    }

    pub fn configured(host: &RemoteHost) -> Self {
        // Home servers assign IDs independently. Don't copy a home endpoint into the preference.
        let origin = host.home_key.as_deref().map(Self::fingerprint);
        Self::Remote { id: host.id.clone(), origin }
    }

    pub fn remote<'a>(&self, settings: &'a Settings) -> Option<&'a RemoteHost> {
        let Self::Remote { id, .. } = self else { return None };
        let index = settings.remote_host_index(id)?;
        let host = &settings.remote_hosts[index];
        if id.trim().is_empty()
            || settings.remote_hosts[index + 1..].iter().any(|h| h.id == *id)
            || *self != Self::configured(host)
        {
            return None;
        }
        Some(host)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme_dark: Option<String>,
    pub theme_light: Option<String>,
    pub extended_palette_dark: bool,
    pub extended_palette_light: bool,
    pub font_family: Option<String>,
    /// Font families to try when `font_family` lacks a glyph.
    pub font_fallbacks: Vec<String>,
    pub font_size: Option<f32>,
    /// A smear behind the cursor as it jumps.
    pub cursor_trail: bool,
    /// How much of the window is drawn, so a compositor that blurs behind
    /// translucent windows shows the desktop through it.
    pub opacity: f32,
    pub toolbar_layout: ToolbarLayout,
    pub pane_headers: HeaderMode,
    pub inactive_content_opacity: u8,
    pub inactive_surface_opacity: u8,
    /// An edge drawn around the focused pane while a tab has several.
    pub highlight_active_pane: bool,
    pub highlight_color: HighlightColor,
    /// The edge's strength, in percent.
    pub highlight_opacity: u8,
    pub highlight_animation: HighlightAnimation,
    /// A glow of the highlight's color on the chrome around the focused pane.
    pub active_pane_glow: bool,
    /// Tiled panes drop a shadow onto the chrome. Floating panes always do.
    pub pane_shadows: bool,
    pub pane_progress: PaneProgress,
    /// The pane the pointer moves into takes focus, without a click.
    pub focus_follows_mouse: bool,
    /// A tab's splits even out when a pane opens or closes, keeping dividers
    /// moved by hand.
    pub autobalance_splits: bool,
    /// Where minimized floating windows wait in each tab.
    pub minimized_float_corner: MinimizedFloatCorner,
    /// Pixels left and right of the terminal text, then above and below it.
    pub padding_x: u8,
    pub padding_y: u8,
    pub pane_padding_color: PanePaddingColor,
    pub pane_padding_program_background: bool,
    /// Panes dim while the window is in the background.
    pub fade_inactive_windows: bool,
    /// The cursor's half-period when Blink speed is Custom.
    pub blink_interval_ms: u16,
    pub selection_foreground: SelectionColorSource,
    pub selection_background: SelectionColorSource,
    pub rounded_selection: bool,
    /// A copy shines across what it copied.
    pub copy_animation: bool,
    /// Insert Path and Go to Directory list the paths chosen lately first.
    pub recent_paths: bool,
    /// Prefer the current program and directory over a shell-set terminal title.
    pub prefer_generated: bool,
    /// A blocked tab alternates between its title and the program's message.
    pub animate_blocked_tabs: bool,

    // General
    pub check_for_updates_automatically: bool,
    /// None follows the default recorded by this copy's installer.
    pub download_updates_automatically: Option<bool>,
    pub install_updates_automatically: bool,

    // Server
    pub client_label: String,
    pub remote_control: bool,
    pub(crate) remote_control_grants: remote_control::Grants,
    /// The SSH agent socket ssh asks for keys for ssh:// hosts. Empty means
    /// the agent in SSH_AUTH_SOCK.
    pub ssh_agent_socket: String,

    // Interface (+ Tabs & Panes subpages)
    pub color_scheme: ColorScheme,
    pub tint_with_theme: bool,
    pub toolbar_behavior: ToolbarBehavior,
    pub pane_style: PaneStyle,
    pub quick_terminal_host: QuickTerminalHost,
    pub quick_terminal_close_on_blur: bool,
    pub animation_style: AnimationStyle,
    pub icon_style: IconStyle,
    pub tabs_fill_space: bool,
    pub show_tab_numbers: bool,
    pub show_tab_icons: u8,
    pub tab_icon_color: TabIconColor,
    pub shell_icon_theme: ShellIconTheme,
    pub last_tab_closing: LastTabClosing,
    pub close_policy: ClosePolicy,
    pub sidebar_swipe: SidebarSwipeMode,
    pub sidebar_text_size: SidebarTextSize,
    /// The open sidebar's width in logical pixels, set by dragging its edge.
    pub sidebar_width: f32,
    /// The sidebar keeps its pixel width when the window is resized. Off, it
    /// keeps its share of the window instead.
    pub preserve_sidebar_width: bool,
    /// Back and Forward arrows for Navigate Back and Forward, in the toolbar
    /// or the sidebar's title row.
    pub show_back_forward_buttons: bool,
    pub trackpad_gestures: bool,
    /// Ctrl+J and Ctrl+K move the highlight in the palette's lists, Change
    /// Session and Activity, rather than reaching the search field.
    pub cycle_visible_sessions: bool,
    pub vim_list_motions: bool,
    /// A launch that names no server and no session opens the host and
    /// session last on screen.
    pub reopen_last_session: bool,

    // Terminal (+ Advanced Font subpage)
    /// Editable executable and arguments for new local terminals; empty uses the default shell.
    pub startup_command: String,
    /// Working directory for new local sessions; empty uses the server's default folder.
    pub new_session_default_folder: String,
    pub font_style: FontStyle,
    /// An installed face of `font_family`, which draws the terminal when it
    /// is still installed. Without one, Font style and Font weight decide.
    pub font_face: Option<FontFace>,
    /// The OpenType weight class, 100 to 900.
    pub font_weight: u16,
    /// A program’s bold attribute can select a weight independently of the base face.
    pub bold_weight: Option<u16>,
    pub line_height_pct: i16,
    pub character_spacing_pct: i16,
    pub character_spacing_px: i16,
    /// Which of the two character-spacing values the terminal draws with.
    pub character_spacing_unit: CharacterSpacingUnit,
    /// Characters like `->` join into the font's single symbols.
    pub ligatures: bool,
    pub render_bold_italic: RenderBoldItalic,
    pub improve_text_contrast: bool,
    pub force_theme_palette: bool,
    pub bold_bright: BoldBright,
    pub cursor_style: TerminalCursorStyle,
    pub blink_speed: BlinkSpeed,
    pub force_cursor_style: bool,
    pub show_key_hints: bool,
    pub smooth_scrolling: bool,
    /// Draw a pane reflowed at its new size on the frame it changes size,
    /// before the server's resize arrives.
    pub smooth_terminal_resizing: bool,
    pub copy_on_select: bool,
    pub confirm_multiline_paste: bool,
    /// A right click over a program that uses the mouse opens the pane's
    /// menu, and Shift+right-click goes to the program instead.
    pub right_click_menu: bool,
    pub link_handling: LinkHandling,
    pub custom_schemes: CustomSchemes,

    // Shortcuts
    pub shortcuts: Vec<ShortcutEntry>,
    /// Another install can use these keys. Check for conflicts without
    /// making the bindings editable or including them in the save delta.
    pub(crate) unavailable_shortcuts: Vec<ShortcutEntry>,

    // Integrations
    pub agents_name_sessions: bool,

    // Notifications
    pub notification_position: NotificationPosition,
    pub show_activity_in_tabs: bool,
    pub show_system_notifications: bool,
    pub dock_badge: bool,
    pub play_sounds: bool,
    pub sound_volume: u8,
    pub include_idle_processes: bool,
    pub show_each_process_in_tabs: bool,
    pub terminal_notifications: bool,
    pub tailscale_sign_in_notifications: bool,
    pub tailscale_device_approval_notifications: bool,
    pub tailscale_failure_notifications: bool,
    pub working_rule: ActivityRule,
    pub blocked_rule: ActivityRule,
    pub error_rule: ActivityRule,
    pub done_rule: ActivityRule,

    // Hosts
    pub local_allow_script_questions: bool,
    pub remote_hosts: Vec<RemoteHost>,

    // Developer
    pub developer_mode: bool,
    pub web_origins: Vec<String>,
    pub terminal_anchoring: TerminalAnchoring,
    pub new_quick_switcher: bool,
    /// Whether the first-run walkthrough has been finished or skipped.
    pub onboarded: bool,
    /// Canonical endpoints recorded for plain HTTP and WebSocket notices.
    pub plain_http_notices: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let (shortcuts, unavailable_shortcuts) =
            default_shortcuts().into_iter().partition(|entry| crate::commands::shortcut_available(&entry.id));
        Self {
            theme_dark: None,
            theme_light: None,
            extended_palette_dark: true,
            extended_palette_light: true,
            font_family: None,
            font_fallbacks: Vec::new(),
            font_size: None,
            cursor_trail: false,
            opacity: 1.0,
            toolbar_layout: ToolbarLayout::Above,
            pane_headers: HeaderMode::default(),
            inactive_content_opacity: DEFAULT_INACTIVE_OPACITY,
            inactive_surface_opacity: DEFAULT_INACTIVE_OPACITY,
            highlight_active_pane: false,
            highlight_color: HighlightColor::default(),
            highlight_opacity: DEFAULT_HIGHLIGHT_OPACITY,
            highlight_animation: HighlightAnimation::default(),
            active_pane_glow: false,
            pane_shadows: false,
            pane_progress: PaneProgress::default(),
            focus_follows_mouse: false,
            autobalance_splits: true,
            minimized_float_corner: MinimizedFloatCorner::default(),
            padding_x: 10,
            padding_y: 6,
            pane_padding_color: PanePaddingColor::default(),
            pane_padding_program_background: true,
            fade_inactive_windows: true,
            blink_interval_ms: 530,
            selection_foreground: SelectionColorSource::default(),
            selection_background: SelectionColorSource::default(),
            rounded_selection: true,
            copy_animation: true,
            recent_paths: true,
            prefer_generated: true,
            animate_blocked_tabs: true,

            check_for_updates_automatically: true,
            download_updates_automatically: None,
            install_updates_automatically: false,

            client_label: String::new(),
            ssh_agent_socket: String::new(),
            remote_control: false,
            remote_control_grants: Default::default(),

            color_scheme: ColorScheme::default(),
            tint_with_theme: true,
            toolbar_behavior: ToolbarBehavior::default(),
            pane_style: PaneStyle::default(),
            quick_terminal_host: QuickTerminalHost::Local,
            quick_terminal_close_on_blur: true,
            animation_style: AnimationStyle::default(),
            icon_style: IconStyle::default(),
            tabs_fill_space: false,
            show_tab_numbers: false,
            show_tab_icons: 3,
            tab_icon_color: TabIconColor::default(),
            shell_icon_theme: ShellIconTheme::default(),
            last_tab_closing: LastTabClosing::default(),
            close_policy: ClosePolicy::default(),
            sidebar_swipe: SidebarSwipeMode::default(),
            sidebar_text_size: SidebarTextSize::default(),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            preserve_sidebar_width: true,
            show_back_forward_buttons: false,
            trackpad_gestures: true,
            cycle_visible_sessions: false,
            vim_list_motions: false,
            reopen_last_session: true,

            startup_command: String::new(),
            new_session_default_folder: String::new(),
            font_style: FontStyle::default(),
            font_face: None,
            font_weight: TerminalFontWeight::Regular.number(),
            bold_weight: None,
            line_height_pct: 0,
            character_spacing_pct: 0,
            character_spacing_px: 0,
            character_spacing_unit: CharacterSpacingUnit::default(),
            ligatures: true,
            render_bold_italic: RenderBoldItalic::default(),
            improve_text_contrast: true,
            force_theme_palette: false,
            bold_bright: BoldBright::default(),
            cursor_style: TerminalCursorStyle::default(),
            blink_speed: BlinkSpeed::default(),
            force_cursor_style: false,
            show_key_hints: true,
            smooth_scrolling: false,
            smooth_terminal_resizing: true,
            copy_on_select: false,
            confirm_multiline_paste: true,
            right_click_menu: true,
            link_handling: LinkHandling::default(),
            custom_schemes: CustomSchemes::default(),

            shortcuts,
            unavailable_shortcuts,

            agents_name_sessions: false,

            notification_position: NotificationPosition::default(),
            show_activity_in_tabs: true,
            show_system_notifications: true,
            dock_badge: true,
            play_sounds: true,
            sound_volume: 80,
            include_idle_processes: true,
            show_each_process_in_tabs: true,
            terminal_notifications: true,
            tailscale_sign_in_notifications: true,
            tailscale_device_approval_notifications: true,
            tailscale_failure_notifications: true,
            working_rule: ActivityRule::default_for(ActivityKind::Working),
            blocked_rule: ActivityRule::default_for(ActivityKind::Blocked),
            error_rule: ActivityRule::default_for(ActivityKind::Error),
            done_rule: ActivityRule::default_for(ActivityKind::Done),

            local_allow_script_questions: true,
            remote_hosts: Vec::new(),

            developer_mode: false,
            web_origins: Vec::new(),
            terminal_anchoring: TerminalAnchoring::default(),
            new_quick_switcher: false,
            onboarded: false,
            plain_http_notices: Vec::new(),
        }
    }
}

impl Settings {
    /// Returns a saved row only when a raw address and the row ID both identify one host.
    pub fn script_question_host(&self, raw_address: &str) -> Option<&RemoteHost> {
        RemoteHost::unique_question_host(&self.remote_hosts, raw_address)
    }

    #[cfg(test)]
    pub fn parse(text: &str) -> Self {
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        Self::parse_json(&v)
    }

    pub fn parse_json(v: &Value) -> Self {
        let mut s = Self::default();
        let text = |k: &str| v[k].as_str().filter(|x| !x.is_empty()).map(str::to_owned);
        let str_list = |k: &str| -> Vec<String> {
            v[k].as_array()
                .map(|a| a.iter().filter_map(Value::as_str).filter(|x| !x.is_empty()).map(str::to_owned).collect())
                .unwrap_or_default()
        };

        s.theme_dark = text("theme_dark");
        s.theme_light = text("theme_light");
        s.extended_palette_dark = v["extended_palette_dark"].as_bool().unwrap_or(s.extended_palette_dark);
        s.extended_palette_light = v["extended_palette_light"].as_bool().unwrap_or(s.extended_palette_light);
        s.font_family = text("font_family");
        s.font_fallbacks = str_list("font_fallbacks");
        s.font_size = v["font_size"].as_f64().map(|n| (n as f32).clamp(*FONT_SIZES.start(), *FONT_SIZES.end()));
        s.cursor_trail = v["cursor_trail"].as_bool().unwrap_or(s.cursor_trail);
        s.opacity = v["opacity"].as_f64().map_or(s.opacity, |o| (o as f32).clamp(*OPACITY.start(), *OPACITY.end()));
        s.toolbar_layout = v["toolbar_layout"].as_str().and_then(ToolbarLayout::parse).unwrap_or_default();
        s.pane_headers = v["pane_headers"].as_str().and_then(HeaderMode::parse).unwrap_or_default();
        if let Some(map) = v.as_object() {
            (s.inactive_content_opacity, s.inactive_surface_opacity) = inactive_opacities(map);
        }
        s.highlight_active_pane = v["highlight_active_pane"].as_bool().unwrap_or(s.highlight_active_pane);
        s.highlight_color = v["highlight_color"].as_str().and_then(HighlightColor::parse).unwrap_or_default();
        s.highlight_opacity = v["highlight_opacity"].as_u64().map_or(s.highlight_opacity, |n| {
            (n.min(100) as u8).clamp(*HIGHLIGHT_OPACITY.start(), *HIGHLIGHT_OPACITY.end())
        });
        s.highlight_animation = v["highlight_animation"]
            .as_str()
            .and_then(|key| HighlightAnimation::parse(key).or_else(|| HighlightAnimation::from_legacy_key(key)))
            .unwrap_or_default();
        s.active_pane_glow = v["active_pane_glow"].as_bool().unwrap_or(s.active_pane_glow);
        s.pane_shadows = v["pane_shadows"].as_bool().unwrap_or(s.pane_shadows);
        s.pane_progress = v["pane_progress"].as_str().and_then(PaneProgress::parse).unwrap_or_default();
        s.focus_follows_mouse = v["focus_follows_mouse"].as_bool().unwrap_or(s.focus_follows_mouse);
        s.autobalance_splits = v["autobalance_splits"].as_bool().unwrap_or(s.autobalance_splits);
        s.minimized_float_corner =
            v["minimized_float_corner"].as_str().and_then(MinimizedFloatCorner::parse).unwrap_or_default();
        let padding = |k: &str, def: u8| v[k].as_u64().map_or(def, |n| n.min(u64::from(*PADDING.end())) as u8);
        s.padding_x = padding("padding_x", s.padding_x);
        s.padding_y = padding("padding_y", s.padding_y);
        s.pane_padding_color = v["pane_padding_color"].as_str().and_then(PanePaddingColor::parse).unwrap_or_default();
        s.pane_padding_program_background =
            v["pane_padding_program_background"].as_bool().unwrap_or(s.pane_padding_program_background);
        s.fade_inactive_windows = v["fade_inactive_windows"].as_bool().unwrap_or(s.fade_inactive_windows);
        s.blink_interval_ms = v["blink_interval_ms"].as_u64().map_or(s.blink_interval_ms, |n| {
            n.clamp(u64::from(*BLINK_INTERVAL.start()), u64::from(*BLINK_INTERVAL.end())) as u16
        });
        s.selection_foreground =
            v["selection_foreground"].as_str().and_then(SelectionColorSource::parse).unwrap_or_default();
        s.selection_background =
            v["selection_background"].as_str().and_then(SelectionColorSource::parse).unwrap_or_default();
        s.rounded_selection = v["rounded_selection"].as_bool().unwrap_or(s.rounded_selection);
        s.copy_animation = v["copy_animation"].as_bool().unwrap_or(s.copy_animation);
        s.recent_paths = v["recent_paths"].as_bool().unwrap_or(s.recent_paths);
        s.prefer_generated = v["prefer_generated"].as_bool().unwrap_or(s.prefer_generated);
        s.animate_blocked_tabs = v["animate_blocked_tabs"].as_bool().unwrap_or(s.animate_blocked_tabs);

        if let Some(value) = v.get("check_for_updates_automatically") {
            s.check_for_updates_automatically = value.as_bool() == Some(true);
        }
        let downloads = v.get("download_updates_automatically");
        let consent = v["install_updates_automatically"].as_bool() == Some(true);
        let paired = consent && downloads.is_some_and(|value| value == PAIRED_DOWNLOAD);
        s.download_updates_automatically = downloads.map(|value| paired || value.as_bool() == Some(true));
        s.install_updates_automatically = (downloads.is_none() && consent) || paired;

        s.client_label = text("client_label").unwrap_or_default();
        s.ssh_agent_socket = text("ssh_agent_socket").unwrap_or_default();
        s.remote_control = v["remote_control"].as_bool().unwrap_or(s.remote_control);
        s.remote_control_grants = remote_control::Grants::parse(v);

        s.color_scheme = v["color_scheme"].as_str().and_then(ColorScheme::parse).unwrap_or_default();
        s.tint_with_theme = v["tint_with_theme"].as_bool().unwrap_or(s.tint_with_theme);
        s.toolbar_behavior = v["toolbar_behavior"].as_str().and_then(ToolbarBehavior::parse).unwrap_or_default();
        s.pane_style = v["pane_style"].as_str().and_then(PaneStyle::parse).unwrap_or_default();
        if let Some(host) = v.get("quick_terminal_host") {
            s.quick_terminal_host = serde_json::from_value(host.clone()).unwrap_or(QuickTerminalHost::Invalid);
        }
        s.quick_terminal_close_on_blur =
            v["quick_terminal_close_on_blur"].as_bool().unwrap_or(s.quick_terminal_close_on_blur);
        s.animation_style = v["animation_style"].as_str().and_then(AnimationStyle::parse).unwrap_or_default();
        s.icon_style = v["icon_style"].as_str().and_then(IconStyle::parse).unwrap_or_default();
        s.tabs_fill_space = v["tabs_fill_space"].as_bool().unwrap_or(s.tabs_fill_space);
        s.show_tab_numbers = v["show_tab_numbers"].as_bool().unwrap_or(s.show_tab_numbers);
        s.show_tab_icons =
            v["show_tab_icons"].as_u64().map_or(s.show_tab_icons, |n| n.min(u64::from(TAB_ICON_LIMIT)) as u8);
        s.tab_icon_color = v["tab_icon_color"].as_str().and_then(TabIconColor::parse).unwrap_or_default();
        s.shell_icon_theme = v["shell_icon_theme"].as_str().and_then(ShellIconTheme::parse).unwrap_or_default();
        s.last_tab_closing = v["last_tab_closing"].as_str().and_then(LastTabClosing::parse).unwrap_or_default();
        s.close_policy = v["close_policy"].as_str().and_then(ClosePolicy::parse).unwrap_or_default();
        s.sidebar_swipe = v["sidebar_swipe"].as_str().and_then(SidebarSwipeMode::parse).unwrap_or_default();
        s.sidebar_text_size = v["sidebar_text_size"].as_str().and_then(SidebarTextSize::parse).unwrap_or_default();
        s.sidebar_width = v["sidebar_width"].as_f64().map_or(s.sidebar_width, |w| clamp_sidebar_width(w as f32));
        s.preserve_sidebar_width = v["preserve_sidebar_width"].as_bool().unwrap_or(s.preserve_sidebar_width);
        s.show_back_forward_buttons = v["show_back_forward_buttons"].as_bool().unwrap_or(s.show_back_forward_buttons);
        s.trackpad_gestures = v["trackpad_gestures"].as_bool().unwrap_or(s.trackpad_gestures);
        s.cycle_visible_sessions = v["cycle_visible_sessions"].as_bool().unwrap_or(s.cycle_visible_sessions);
        s.vim_list_motions = v["vim_list_motions"].as_bool().unwrap_or(s.vim_list_motions);
        s.reopen_last_session = v["reopen_last_session"].as_bool().unwrap_or(s.reopen_last_session);

        if let Some(value) = v.get("startup_command") {
            match value.as_str() {
                Some(command) => match crate::shell_command::parse_startup_command(command) {
                    Ok(_) => s.startup_command = command.trim().to_owned(),
                    Err(err) => eprintln!("rex-gui: ignoring startup_command in Settings: {err}"),
                },
                None => eprintln!("rex-gui: ignoring startup_command in Settings: expected text"),
            }
        }
        if let Some(value) = v.get("new_session_default_folder") {
            match value.as_str().ok_or("expected text").and_then(parse_new_session_default_folder) {
                Ok(folder) => s.new_session_default_folder = folder.to_owned(),
                Err(err) => eprintln!("rex-gui: ignoring new_session_default_folder in Settings: {err}"),
            }
        }
        s.font_style = v["font_style"].as_str().and_then(FontStyle::parse).unwrap_or_default();
        s.font_face = v["font_face"].as_object().and_then(|face| {
            Some(FontFace {
                family: face.get("family")?.as_str().filter(|name| !name.is_empty())?.to_owned(),
                style: face.get("style")?.as_str().filter(|name| !name.is_empty())?.to_owned(),
            })
        });
        s.line_height_pct = v["line_height_pct"].as_i64().map_or(s.line_height_pct, |n| {
            n.clamp(i64::from(*LINE_HEIGHT_PCT.start()), i64::from(*LINE_HEIGHT_PCT.end())) as i16
        });
        s.character_spacing_pct = v["character_spacing_pct"].as_i64().map_or(s.character_spacing_pct, |n| {
            n.clamp(i64::from(*CHARACTER_SPACING_PCT.start()), i64::from(*CHARACTER_SPACING_PCT.end())) as i16
        });
        s.character_spacing_px = v["character_spacing_px"].as_i64().map_or(s.character_spacing_px, |n| {
            n.clamp(i64::from(*CHARACTER_SPACING_PX.start()), i64::from(*CHARACTER_SPACING_PX.end())) as i16
        });
        s.character_spacing_unit =
            v["character_spacing_unit"].as_str().and_then(CharacterSpacingUnit::parse).unwrap_or_default();
        // Files written before the weight was a number name it instead, as
        // the Mac's palette does.
        s.font_weight = v["font_weight"].as_u64().map_or_else(
            || v["font_weight"].as_str().and_then(TerminalFontWeight::parse_any).map_or(400, |w| w.number()),
            |n| n.clamp(u64::from(*FONT_WEIGHTS.start()), u64::from(*FONT_WEIGHTS.end())) as u16,
        );
        s.bold_weight =
            v["bold_weight"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| FONT_WEIGHTS.contains(n));
        s.ligatures = v["ligatures"].as_bool().unwrap_or(s.ligatures);
        s.render_bold_italic = v["render_bold_italic"].as_str().and_then(RenderBoldItalic::parse).unwrap_or_default();
        s.improve_text_contrast = v["improve_text_contrast"].as_bool().unwrap_or(s.improve_text_contrast);
        s.force_theme_palette = v["force_theme_palette"].as_bool().unwrap_or(s.force_theme_palette);
        s.bold_bright = v["bold_bright"].as_str().and_then(BoldBright::parse).unwrap_or_default();
        s.cursor_style = v["cursor_style"].as_str().and_then(TerminalCursorStyle::parse).unwrap_or_default();
        s.blink_speed = v["blink_speed"].as_str().and_then(BlinkSpeed::parse).unwrap_or_default();
        s.force_cursor_style = v["force_cursor_style"].as_bool().unwrap_or(s.force_cursor_style);
        s.show_key_hints = v["show_key_hints"].as_bool().unwrap_or(s.show_key_hints);
        s.smooth_scrolling = v["smooth_scrolling"].as_bool().unwrap_or(s.smooth_scrolling);
        s.smooth_terminal_resizing = v["smooth_terminal_resizing"].as_bool().unwrap_or(s.smooth_terminal_resizing);
        s.copy_on_select = v["copy_on_select"].as_bool().unwrap_or(s.copy_on_select);
        s.confirm_multiline_paste = v["confirm_multiline_paste"].as_bool().unwrap_or(s.confirm_multiline_paste);
        s.right_click_menu = v["right_click_menu"].as_bool().unwrap_or(s.right_click_menu);
        s.link_handling = v["link_handling"].as_str().and_then(LinkHandling::parse).unwrap_or_default();
        s.custom_schemes = v["custom_schemes"].as_str().and_then(CustomSchemes::parse).unwrap_or_default();

        if let Some(map) = v["shortcuts"].as_object() {
            for entry in s.shortcuts.iter_mut().chain(&mut s.unavailable_shortcuts) {
                // A saved named weight keeps its key under the number that
                // replaced its choice.
                let saved = map.get(&entry.id).or_else(|| {
                    let legacy = legacy_weight_shortcut(&entry.id)?;
                    map.get(&legacy)
                });
                entry.custom_keys = saved.and_then(read_shortcut_keys);
            }
        }

        s.agents_name_sessions = v["agents_name_sessions"].as_bool().unwrap_or(s.agents_name_sessions);

        s.notification_position =
            v["notification_position"].as_str().and_then(NotificationPosition::parse).unwrap_or_default();
        s.show_activity_in_tabs = v["show_activity_in_tabs"].as_bool().unwrap_or(s.show_activity_in_tabs);
        s.show_system_notifications = v["show_system_notifications"].as_bool().unwrap_or(s.show_system_notifications);
        s.dock_badge = v["dock_badge"].as_bool().unwrap_or(s.dock_badge);
        s.play_sounds = v["play_sounds"].as_bool().unwrap_or(s.play_sounds);
        s.sound_volume = v["sound_volume"].as_u64().map_or(s.sound_volume, |n| n.min(200) as u8);
        s.include_idle_processes = v["include_idle_processes"].as_bool().unwrap_or(s.include_idle_processes);
        s.show_each_process_in_tabs = v["show_each_process_in_tabs"].as_bool().unwrap_or(s.show_each_process_in_tabs);
        s.terminal_notifications = v["terminal_notifications"].as_bool().unwrap_or(s.terminal_notifications);
        s.tailscale_sign_in_notifications =
            v["tailscale_sign_in_notifications"].as_bool().unwrap_or(s.tailscale_sign_in_notifications);
        s.tailscale_device_approval_notifications =
            v["tailscale_device_approval_notifications"].as_bool().unwrap_or(s.tailscale_device_approval_notifications);
        s.tailscale_failure_notifications =
            v["tailscale_failure_notifications"].as_bool().unwrap_or(s.tailscale_failure_notifications);
        let rule = |kind: ActivityKind| ActivityRule::parse(&v["activity_rules"][kind.key()], kind);
        s.working_rule = rule(ActivityKind::Working);
        s.blocked_rule = rule(ActivityKind::Blocked);
        s.error_rule = rule(ActivityKind::Error);
        s.done_rule = rule(ActivityKind::Done);

        s.local_allow_script_questions = v[LOCAL_ALLOW_SCRIPT_QUESTIONS].as_bool().unwrap_or(true);
        if let Some(arr) = v["remote_hosts"].as_array() {
            let mut hosts: Vec<_> = arr.iter().filter_map(RemoteHost::from_json).collect();
            let versioned = v[SCRIPT_QUESTIONS_VERSION].as_u64() == Some(1) && hosts.len() == arr.len();
            let allowed: Vec<_> = hosts
                .iter()
                .map(|h| {
                    versioned
                        && h.allow_script_questions
                        && RemoteHost::unique_question_host(&hosts, &h.address).is_some()
                })
                .collect();
            for (host, allowed) in hosts.iter_mut().zip(allowed) {
                host.allow_script_questions = allowed;
            }
            s.remote_hosts = hosts;
        }

        s.developer_mode = v["developer_mode"].as_bool().unwrap_or(s.developer_mode);
        s.web_origins = str_list("web_origins");
        s.terminal_anchoring = v["terminal_anchoring"].as_str().and_then(TerminalAnchoring::parse).unwrap_or_default();
        s.new_quick_switcher = v["new_quick_switcher"].as_bool().unwrap_or(s.new_quick_switcher);
        s.onboarded = v["onboarded"].as_bool().unwrap_or(s.onboarded);
        s.plain_http_notices = str_list("plain_http_notices");
        s
    }

    pub(crate) fn tab_icon_count(&self) -> u8 {
        if self.toolbar_layout.has_sidebar() {
            self.show_tab_icons.min(VERTICAL_TAB_ICON_LIMIT)
        } else {
            self.show_tab_icons
        }
    }

    pub(crate) fn sidebar_target_width(&self, open: bool) -> f32 {
        if open && self.toolbar_layout.has_sidebar() { self.sidebar_width } else { 0.0 }
    }

    /// Store a validated choice explicitly. An unset slot inherits Ghostty's theme.
    pub fn set_named_theme(&mut self, dark: bool, name: &str) {
        let slot = if dark { &mut self.theme_dark } else { &mut self.theme_light };
        *slot = Some(name.to_owned());
    }

    /// The themes to use: the ones chosen here, then Ghostty's, then the
    /// app's own.
    pub(crate) fn explicit_theme(&self, dark: bool) -> Option<&str> {
        if dark { &self.theme_dark } else { &self.theme_light }.as_deref()
    }

    pub fn themes(&self) -> crate::desktop_theme::Choices<'_> {
        crate::desktop_theme::Choices::new(self)
    }

    pub(crate) fn changes_only_tint_from(&self, previous: &Self) -> bool {
        if self.tint_with_theme == previous.tint_with_theme {
            return false;
        }
        let mut previous = previous.clone();
        previous.tint_with_theme = self.tint_with_theme;
        *self == previous
    }

    pub fn effective_dark(&self, system_dark: bool) -> bool {
        self.color_scheme.as_appearance().unwrap_or(system_dark)
    }

    pub fn active_theme(&self, system_dark: bool) -> Theme {
        self.themes().theme(self.effective_dark(system_dark))
    }

    /// `dark` is the effective interface appearance, not the theme's background.
    pub fn extended_palette_enabled(&self, dark: bool) -> bool {
        if dark { self.extended_palette_dark } else { self.extended_palette_light }
    }

    pub fn activity_rule(&self, kind: ActivityKind) -> &ActivityRule {
        match kind {
            ActivityKind::Working => &self.working_rule,
            ActivityKind::Blocked => &self.blocked_rule,
            ActivityKind::Error => &self.error_rule,
            ActivityKind::Done => &self.done_rule,
        }
    }

    /// What the window calls the server it shows: the matching remote host's
    /// display name (checked before local-socket detection so private sockets
    /// can act as configured hosts), None for an unlisted local socket, or a
    /// label from the address.
    pub fn host_name(&self, server: &str) -> Option<String> {
        use crate::host_picker::redacted_endpoint_label;

        if let Some(host) = self.remote_hosts.iter().find(|h| rex_core::server::same_server(&h.address, server)) {
            return Some(
                redacted_endpoint_label(server)
                    .or_else(|| redacted_endpoint_label(&host.address))
                    .unwrap_or_else(|| host.name.clone()),
            );
        }
        if rex_core::server::is_local(server) {
            return None;
        }
        if let Some(label) = redacted_endpoint_label(server) {
            return Some(label);
        }
        let mut name = server.trim();
        for scheme in ["https://", "http://", "wss://", "ws://"] {
            if let Some(rest) = name.strip_prefix(scheme) {
                name = rest;
                break;
            }
        }
        let authority = name.strip_suffix('/').unwrap_or(name);
        let host = authority.rsplit_once('@').map_or(authority, |(_, after)| after);
        Some(host.to_owned())
    }

    pub fn is_host_paused(&self, server: &str) -> bool {
        self.remote_hosts.iter().any(|h| h.paused && rex_core::server::same_server(&h.address, server))
    }

    pub fn set_host_paused(&mut self, server: &str, paused: bool) -> bool {
        let mut changed = false;
        for h in &mut self.remote_hosts {
            if rex_core::server::same_server(&h.address, server) && h.paused != paused {
                h.paused = paused;
                changed = true;
            }
        }
        changed
    }

    pub fn move_remote_host(&mut self, index: usize, delta: isize) -> Option<usize> {
        if index >= self.remote_hosts.len() {
            return None;
        }
        let target = index.checked_add_signed(delta)?;
        self.move_remote_host_to(index, target)
    }

    /// Moves the host at `index` to `target`, as a drag or the menu's moves
    /// ask. Returns where it landed, or `None` when it stays put.
    pub fn move_remote_host_to(&mut self, index: usize, target: usize) -> Option<usize> {
        if index >= self.remote_hosts.len() || target >= self.remote_hosts.len() || target == index {
            return None;
        }
        let host = self.remote_hosts.remove(index);
        self.remote_hosts.insert(target, host);
        Some(target)
    }

    /// Where the host `id` is in the list now. Background syncs add, remove
    /// and relink rows while a form or dialog is open, so a position taken
    /// earlier can name another host.
    pub fn remote_host_index(&self, id: &str) -> Option<usize> {
        self.remote_hosts.iter().position(|h| h.id == id)
    }

    /// Changes the host `id` into a host kept only on this device, if it's
    /// still in the list.
    pub fn edit_remote_host_locally(&mut self, id: &str, name: String, address: String, icon: HostIcon) -> bool {
        let Some(host) = self.remote_hosts.iter_mut().find(|h| h.id == id) else { return false };
        host.name = name;
        if !same_question_address(&host.address, &address) {
            host.allow_script_questions = false;
        }
        host.address = address;
        host.icon = icon;
        host.home_key = None;
        true
    }
}

#[cfg(test)]
mod tests;
