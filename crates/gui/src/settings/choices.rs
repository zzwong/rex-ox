//! The fixed values each choice setting can take, with the key `settings.json` stores and the label the UI shows.

use std::time::Duration;

use super::EnumSetting;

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

str_enum! {
    pub enum SidebarSwipeMode {
        #[default]
        Swipe => ("swipe", "Swipe"),
        OptionSwipe => ("option_swipe", "Alt-swipe"),
        Off => ("off", "Off"),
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

str_enum! {
    pub enum QuickTerminalDisplay {
        #[default]
        Mouse => ("mouse", "Display containing mouse"),
        Primary => ("primary", "Primary display"),
    }
}

str_enum! {
    pub enum QuickTerminalPin {
        #[default]
        Off => ("off", "Off"),
        Top => ("top", "Top"),
        Bottom => ("bottom", "Bottom"),
        Left => ("left", "Left"),
        Right => ("right", "Right"),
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
    pub(super) fn from_legacy_key(s: &str) -> Option<Self> {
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
        Never => ("never", "Never"),
        Automatic => ("automatic", "Automatic"),
        Always => ("always", "Always"),
    }
}

impl ClosePolicy {
    pub(crate) fn checks_work(self) -> bool {
        self != Self::Never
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
    pub enum CursorShader {
        #[default]
        Warp => ("warp", "Warp"),
        Sweep => ("sweep", "Sweep"),
        Comet => ("comet", "Comet"),
        Blaze => ("blaze", "Blaze"),
        BlazeTapered => ("blaze_tapered", "Blaze (Tapered)"),
        BlazeNoTrail => ("blaze_no_trail", "Blaze (No Trail)"),
        Rainbow => ("rainbow", "Rainbow"),
        Gradient => ("gradient", "Gradient"),
        Frozen => ("frozen", "Frozen"),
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

str_enum! {
    pub enum TerminalAnchoring {
        #[default]
        Top => ("top", "Top"),
        Bottom => ("bottom", "Bottom"),
    }
}
