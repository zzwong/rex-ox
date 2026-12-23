//! The app's colors. Terminals get the same colors through `set_theme`, so
//! a program that asks for the background gets the one it's drawn on.

use std::{cell::RefCell, collections::BTreeMap};

use ghostty_vt::style::{Palette, RgbColor};
use gpui_kit::{Hsla, rgb};
use serde_json::{Value, json};

use crate::themes::contrast_ratio;

/// Ink and white for text painted on an accent or badge fill.
const INK: u32 = 0x211c16;
const WHITE: u32 = 0xffffff;

/// WCAG AA asks 4.5:1 of body text. The rest covers rounding where translucent fills meet.
const LEGIBLE: f32 = 4.6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtendedPalette {
    pub enabled: bool,
    pub regenerate: bool,
    pub overrides: BTreeMap<u8, u32>,
    pub frozen_base: Option<Box<[u32; 240]>>,
}

impl Default for ExtendedPalette {
    fn default() -> Self {
        Self { enabled: true, regenerate: false, overrides: BTreeMap::new(), frozen_base: None }
    }
}

impl ExtendedPalette {
    /// The extended baseline, before any authored overrides.
    pub fn base(&self, ansi: &[u32; 16], bg: u32, fg: u32) -> [u32; 240] {
        if !self.regenerate
            && let Some(frozen) = &self.frozen_base
        {
            return **frozen;
        }
        let mut palette = Palette::default();
        if self.regenerate {
            let rgb = |c: u32| {
                let [_, r, g, b] = c.to_be_bytes();
                RgbColor { r, g, b }
            };
            palette.0[..16].copy_from_slice(&ansi.map(rgb));
            palette = Palette::generate(Some(&palette), None, rgb(bg), rgb(fg), false);
        }
        std::array::from_fn(|i| {
            let RgbColor { r, g, b } = palette.0[i + 16];
            u32::from_be_bytes([0, r, g, b])
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    pub dark: bool,
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    /// When false, the block cursor uses the live terminal background for its text.
    pub cursor_text_explicit: bool,
    pub ansi: [u32; 16],
    pub extended: ExtendedPalette,
    /// The window behind the panes: gaps, sidebar, titlebar.
    pub chrome: u32,
    /// Raised surfaces on the chrome, such as a hovered row.
    pub raised: u32,
    pub text: u32,
    pub muted: u32,
    pub faint: u32,
    pub accent: u32,
    pub(crate) untinted: bool,
    pub(crate) high_contrast: bool,
    pub danger: u32,
    pub ok: u32,
    pub selection: u32,
    pub selection_text: u32,
    /// A translucent fill that leaves the terminal's glyph colors alone.
    pub selection_tinted: bool,
    /// The theme's own strengths for the Settings icons' finish.
    pub icons: IconKeys,
}

/// The parts of the icon finish a theme file can set, each as a percentage
/// of the Glass style's own value: 0 leaves the part out, 200 doubles it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKey {
    /// How far the tile's face moves in lightness, hue and saturation from
    /// top to bottom, with the glaze over its lower half.
    Gradient,
    /// The tile's edge, lit from above.
    Rim,
    /// How bright the reflection across the face is.
    Sheen,
    /// How far down the face the reflection reaches.
    SheenHeight,
    /// The halo behind the glyph and the shadow under it.
    Glow,
}

impl IconKey {
    pub const ALL: [Self; 5] = [Self::Gradient, Self::Rim, Self::Sheen, Self::SheenHeight, Self::Glow];
    pub const MAX: u8 = 200;

    /// The key in a theme file.
    pub const fn file_key(self) -> &'static str {
        match self {
            Self::Gradient => "rex-icon-gradient",
            Self::Rim => "rex-icon-rim",
            Self::Sheen => "rex-icon-sheen",
            Self::SheenHeight => "rex-icon-sheen-height",
            Self::Glow => "rex-icon-glow",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Gradient => "Gradient range",
            Self::Rim => "Rim strength",
            Self::Sheen => "Sheen strength",
            Self::SheenHeight => "Sheen height",
            Self::Glow => "Glyph glow",
        }
    }

    /// A whole percentage from 0 to [`Self::MAX`]; a larger one is held at
    /// the most, and anything else is no value.
    pub fn parse(value: &str) -> Option<u8> {
        let value = value.trim();
        let digits = value.strip_suffix('%').unwrap_or(value).trim_end();
        digits.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(|v| v.min(Self::MAX.into()).round() as u8)
    }
}

/// The icon finish a theme sets. A part it leaves out takes the icon
/// style's value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IconKeys([Option<u8>; IconKey::ALL.len()]);

impl IconKeys {
    pub fn get(&self, key: IconKey) -> Option<u8> {
        self.0[key as usize]
    }

    pub fn set(&mut self, key: IconKey, value: Option<u8>) {
        self.0[key as usize] = value.map(|v| v.min(IconKey::MAX));
    }
}

impl Theme {
    /// Warm charcoal with an ember accent.
    pub fn kiln() -> Self {
        Self {
            name: "Kiln".into(),
            dark: true,
            fg: 0xe9e1d3,
            bg: 0x17140f,
            cursor: 0xffb454,
            cursor_text: 0x17140f,
            cursor_text_explicit: false,
            ansi: [
                0x2a251e, 0xe8705f, 0xa8c97f, 0xf0c674, 0x7aa7d9, 0xc79bd6, 0x7cc7c0, 0xd9d0c1, 0x5c5448, 0xff8b78,
                0xbfe09a, 0xffd98a, 0x9cc3ef, 0xdcb3ea, 0x9be0d8, 0xf6efe3,
            ],
            extended: ExtendedPalette { regenerate: true, ..ExtendedPalette::default() },
            chrome: 0x0f0d0a,
            raised: 0x221e18,
            text: 0xe9e1d3,
            muted: 0x9a8f7e,
            faint: 0x5c5448,
            accent: 0xffb454,
            untinted: false,
            high_contrast: false,
            danger: 0xe8705f,
            ok: 0xa8c97f,
            selection: 0xffb454,
            selection_text: 0xe9e1d3,
            selection_tinted: true,
            icons: IconKeys::default(),
        }
    }

    /// Warm paper with ink and the same ember.
    pub fn paper() -> Self {
        Self {
            name: "Paper".into(),
            dark: false,
            fg: 0x2b2720,
            bg: 0xfaf6ee,
            cursor: 0xd9822b,
            cursor_text: 0xfaf6ee,
            cursor_text_explicit: false,
            ansi: [
                0x2b2720, 0xc0392b, 0x4f7a28, 0x9a6a00, 0x2f5f9e, 0x8a4f9e, 0x2a7f7a, 0xd9d0c1, 0x7a7062, 0xd9534a,
                0x5f9233, 0xb98100, 0x3d75bd, 0xa564bd, 0x339a93, 0xf6efe3,
            ],
            extended: ExtendedPalette { regenerate: true, ..ExtendedPalette::default() },
            chrome: 0xebe4d6,
            raised: 0xfefcf8,
            text: 0x2b2720,
            muted: 0x6f6658,
            faint: 0xb3a994,
            accent: 0xd9822b,
            untinted: false,
            high_contrast: false,
            danger: 0xc0392b,
            ok: 0x4f7a28,
            selection: 0xd9822b,
            selection_text: 0x2b2720,
            selection_tinted: true,
            icons: IconKeys::default(),
        }
    }

    pub fn for_appearance(dark: bool) -> Self {
        if dark { Self::kiln() } else { Self::paper() }
    }

    /// A paint-only copy for interface surfaces. Keep the raw theme for
    /// terminal defaults, previews, and theme files: `bg` and `dark` here
    /// describe UI wells and control appearance, not the terminal.
    pub fn for_interface(&self, tint: bool, effective_dark: bool) -> Self {
        self.for_interface_with_contrast(tint, effective_dark, false)
    }

    pub(crate) fn for_interface_with_contrast(&self, tint: bool, effective_dark: bool, high: bool) -> Self {
        let mut interface = self.clone();
        if high || !tint {
            let [chrome, bg, raised, text, muted, faint, accent, danger, ok] = if high && effective_dark {
                [0x101010, 0x181818, 0x202020, 0xffffff, 0xe0e0e0, 0xc6c6c6, 0x8cc8ff, 0xffaaaa, 0xa6e3ae]
            } else if high {
                [0xf8f8f8, 0xffffff, 0xffffff, 0x000000, 0x262626, 0x424242, 0x00469b, 0x920b13, 0x13542d]
            } else if effective_dark {
                [0x191919, 0x212121, 0x242424, 0xf1f1f1, 0xb4b4b4, 0x989898, 0x5b9cf5, 0xf18781, 0x8fc899]
            } else {
                [0xe9e9e9, 0xf0f0f0, 0xfafafa, 0x202020, 0x555555, 0x666666, 0x1f5fbf, 0xb3261e, 0x2b6b3b]
            };
            interface.dark = effective_dark;
            interface.chrome = chrome;
            interface.bg = bg;
            interface.raised = raised;
            interface.text = text;
            interface.muted = muted;
            interface.faint = faint;
            interface.accent = accent;
            interface.untinted = true;
            interface.danger = danger;
            interface.ok = ok;
        }
        interface.high_contrast = high;
        interface
    }

    pub(crate) fn interface_edge(&self, normal: Hsla) -> Hsla {
        if self.high_contrast { color(if self.dark { 0x909090 } else { 0x727272 }) } else { normal }
    }

    pub fn selection_opacity(&self) -> f32 {
        if self.selection_tinted { 0.30 } else { 1.0 }
    }

    pub fn cursor_text_for(&self, terminal_bg: u32) -> u32 {
        if self.cursor_text_explicit { self.cursor_text } else { terminal_bg }
    }

    /// Text drawn on a fill of `bg`, picking whichever of ink or white has the
    /// stronger WCAG contrast against it.
    pub fn on_color(bg: u32) -> Hsla {
        color(Self::ink_on(bg))
    }

    pub(crate) fn ink_on(bg: u32) -> u32 {
        if contrast_ratio(bg, INK) >= contrast_ratio(bg, WHITE) { INK } else { WHITE }
    }

    /// Text drawn on a fill of [`Self::accent`].
    pub fn on_accent(&self) -> Hsla {
        if self.untinted { color(if self.dark { 0x000000 } else { WHITE }) } else { Self::on_color(self.accent) }
    }

    /// `tone`, moved toward the theme's text (or black or white, where that is too faint) until it reads on `grounds`.
    pub fn legible<const N: usize>(&self, tone: u32, grounds: [u32; N]) -> u32 {
        self.legible_through(tone, (0, 0.0), grounds)
    }

    /// [`Self::legible`] for ink seen with another color mixed in, such as a veil. `grounds` are as seen.
    pub(crate) fn legible_through<const N: usize>(&self, tone: u32, over: (u32, f32), grounds: [u32; N]) -> u32 {
        /// More than the surfaces of two themes; animated or browsed themes start over.
        const KEPT: usize = 256;
        type Inks = BTreeMap<(u32, u32, u32, u32, Vec<u32>), u32>;
        thread_local! {
            static INKS: RefCell<Inks> = const { RefCell::new(BTreeMap::new()) };
        }
        let key = (tone, self.text, over.0, over.1.to_bits(), grounds.to_vec());
        INKS.with_borrow_mut(|inks| {
            if inks.len() >= KEPT && !inks.contains_key(&key) {
                inks.clear();
            }
            *inks.entry(key).or_insert_with(|| self.legible_step(tone, over, grounds))
        })
    }

    fn legible_step<const N: usize>(&self, tone: u32, (over, amount): (u32, f32), grounds: [u32; N]) -> u32 {
        const STEPS: u32 = 64;
        let weakest = |ink| {
            let seen = crate::contrast::mix(ink, over, amount);
            grounds.iter().map(|&bg| contrast_ratio(seen, bg)).fold(f32::INFINITY, f32::min)
        };
        let edge = if weakest(0x000000) >= weakest(WHITE) { 0x000000 } else { WHITE };
        [self.text, edge]
            .into_iter()
            .flat_map(|target| {
                (0..=STEPS).map(move |step| crate::contrast::mix(tone, target, step as f32 / STEPS as f32))
            })
            .find(|&ink| weakest(ink) >= LEGIBLE)
            .unwrap_or(edge)
    }

    /// Effective colors at indices 16–255, independent of the terminal gates.
    pub fn extended_colors(&self) -> [u32; 240] {
        let mut colors = self.extended.base(&self.ansi, self.bg, self.fg);
        for (&i, &c) in self.extended.overrides.range(16..) {
            colors[usize::from(i) - 16] = c;
        }
        colors
    }

    /// Follow compares what the slot can draw, including generated colors, independently
    /// of the source name or how a file expressed the same extended palette.
    pub(crate) fn same_colors(&self, other: &Self, extended_slot: bool) -> bool {
        if self == other {
            return true;
        }
        let mut normalized = other.clone();
        normalized.name.clone_from(&self.name);
        if self.extended != other.extended {
            if extended_slot
                && (self.extended.enabled != other.extended.enabled
                    || self.extended.enabled && self.extended_colors() != other.extended_colors())
            {
                return false;
            }
            normalized.extended.clone_from(&self.extended);
        }
        *self == normalized
    }

    /// The arguments of the terminal `set_theme` method.
    pub fn terminal_args(&self, extended_slot_enabled: bool) -> Value {
        let use_extended = extended_slot_enabled && self.extended.enabled;
        let mut palette = Vec::with_capacity(if use_extended { 256 } else { 16 });
        palette.extend(self.ansi.iter().enumerate().map(|(i, c)| format!("{i}={c:06x}")));
        if use_extended {
            palette.extend(self.extended_colors().into_iter().enumerate().map(|(i, c)| format!("{}={c:06x}", i + 16)));
        }
        json!({
            "foreground": format!("{:06x}", self.fg),
            "background": format!("{:06x}", self.bg),
            "cursor": format!("{:06x}", self.cursor),
            "palette": palette,
            "scheme": if self.dark { "dark" } else { "light" },
        })
    }
}

pub fn color(c: u32) -> Hsla {
    rgb(c).into()
}

pub fn alpha(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(c: Hsla) -> u32 {
        let c = c.to_rgb();
        let channel = |v: f32| (v * 255.0).round() as u32;
        (channel(c.r) << 16) | (channel(c.g) << 8) | channel(c.b)
    }

    #[test]
    fn icon_keys_take_whole_percentages_up_to_the_most() {
        assert_eq!(IconKey::parse("60"), Some(60));
        assert_eq!(IconKey::parse(" 45% "), Some(45));
        assert_eq!(IconKey::parse("12.6"), Some(13));
        assert_eq!(IconKey::parse("900"), Some(IconKey::MAX));
        for bad in ["", "-5", "much", "NaN", "inf"] {
            assert_eq!(IconKey::parse(bad), None, "{bad}");
        }
        let mut keys = IconKeys::default();
        keys.set(IconKey::Rim, Some(255));
        assert_eq!(keys.get(IconKey::Rim), Some(IconKey::MAX));
        assert_eq!(keys.get(IconKey::Glow), None);
    }

    #[test]
    fn neutral_interface_uses_resolved_appearance_without_recoloring_the_raw_theme() {
        for raw in [Theme::kiln(), Theme::paper()] {
            let terminal = raw.terminal_args(true);
            for (dark, expected) in [
                (true, [0x191919, 0x212121, 0x242424, 0xf1f1f1, 0xb4b4b4, 0x989898, 0x5b9cf5, 0xf18781, 0x8fc899]),
                (false, [0xe9e9e9, 0xf0f0f0, 0xfafafa, 0x202020, 0x555555, 0x666666, 0x1f5fbf, 0xb3261e, 0x2b6b3b]),
            ] {
                assert_eq!(raw.for_interface(true, dark), raw);
                let interface = raw.for_interface(false, dark);
                assert_eq!(interface.dark, dark);
                assert!(interface.untinted);
                assert_eq!(
                    [
                        interface.chrome,
                        interface.bg,
                        interface.raised,
                        interface.text,
                        interface.muted,
                        interface.faint,
                        interface.accent,
                        interface.danger,
                        interface.ok
                    ],
                    expected,
                );
                assert_eq!(interface.fg, raw.fg);
                assert_eq!(interface.cursor, raw.cursor);
                assert_eq!(interface.cursor_text, raw.cursor_text);
                assert_eq!(interface.cursor_text_explicit, raw.cursor_text_explicit);
                assert_eq!(interface.ansi, raw.ansi);
                assert_eq!(interface.extended, raw.extended);
                assert_eq!(interface.selection, raw.selection);
                assert_eq!(interface.selection_text, raw.selection_text);
                assert_eq!(interface.selection_tinted, raw.selection_tinted);
                assert_eq!(raw.terminal_args(true), terminal);
            }
        }
    }

    #[test]
    fn neutral_interface_ink_has_contrast_on_wells_and_controls() {
        for dark in [true, false] {
            let interface = Theme::kiln().for_interface(false, dark);
            for ground in [interface.chrome, interface.bg, interface.raised] {
                for ink in
                    [interface.text, interface.muted, interface.faint, interface.accent, interface.danger, interface.ok]
                {
                    assert!(contrast_ratio(ground, ink) >= 4.5, "#{ink:06x} on #{ground:06x}");
                }
            }
            let on_accent = hex(interface.on_accent());
            assert_eq!(on_accent, if dark { 0x000000 } else { WHITE });
            assert!(contrast_ratio(interface.accent, on_accent) >= 4.5);
        }
    }

    #[test]
    fn high_contrast_projection_follows_the_slot_for_pinned_and_default_themes() {
        use crate::settings::{ColorScheme, Settings};

        let settings =
            Settings { theme_light: Some("Kiln".into()), theme_dark: Some("Paper".into()), ..Settings::default() };
        for (dark, scheme, expected, edge) in [
            (
                true,
                ColorScheme::Dark,
                [0x101010, 0x181818, 0x202020, 0xffffff, 0xe0e0e0, 0xc6c6c6, 0x8cc8ff, 0xffaaaa, 0xa6e3ae],
                0x909090,
            ),
            (
                false,
                ColorScheme::Light,
                [0xf8f8f8, 0xffffff, 0xffffff, 0x000000, 0x262626, 0x424242, 0x00469b, 0x920b13, 0x13542d],
                0x727272,
            ),
        ] {
            let pinned = Settings { color_scheme: scheme, ..settings.clone() }.active_theme(!dark);
            assert_ne!(pinned.dark, dark);
            let normal_edge = alpha(0x654321, 0.17);
            for raw in [Theme::paper(), Theme::kiln(), pinned] {
                let args = raw.terminal_args(true);
                for tint in [false, true] {
                    let normal = raw.for_interface(tint, dark);
                    let high = raw.for_interface_with_contrast(tint, dark, true);
                    assert!(high.high_contrast && high.untinted);
                    assert_eq!(high.dark, dark);
                    assert_eq!(
                        [
                            high.chrome,
                            high.bg,
                            high.raised,
                            high.text,
                            high.muted,
                            high.faint,
                            high.accent,
                            high.danger,
                            high.ok
                        ],
                        expected
                    );
                    assert_eq!(high.interface_edge(normal_edge), color(edge));
                    assert_eq!(raw.for_interface_with_contrast(tint, dark, false), normal);
                    assert_eq!(normal.interface_edge(normal_edge), normal_edge);
                    assert_eq!(raw.terminal_args(true), args);
                    assert_eq!(high.ansi, raw.ansi);
                    assert_eq!(high.extended, raw.extended);
                    assert_eq!(high.cursor, raw.cursor);
                    assert_eq!(high.selection, raw.selection);
                }
            }
        }
    }

    #[test]
    fn high_contrast_tokens_are_legible_on_solid_grounds_and_control_fills() {
        use crate::themes::mix;

        for dark in [false, true] {
            let high = Theme::for_appearance(!dark).for_interface_with_contrast(true, dark, true);
            let edge = hex(high.interface_edge(alpha(high.faint, 0.1)));
            for ground in [high.chrome, high.bg, high.raised] {
                for ink in [high.text, high.muted, high.faint] {
                    assert!(contrast_ratio(ink, ground) >= 7.0, "#{ink:06x} on #{ground:06x}");
                }
                for surface in [ground, mix(ground, high.text, 0.09), mix(ground, high.accent, 0.25)] {
                    assert!(contrast_ratio(high.text, surface) >= 3.0);
                }
                for surface in [ground, mix(ground, high.text, 0.07)] {
                    assert!(contrast_ratio(edge, surface) >= 3.0);
                }
            }
            let ink = high.on_accent();
            assert_eq!(ink.a, 1.0);
            assert!(contrast_ratio(hex(ink), high.accent) >= 4.5);
        }
    }

    #[test]
    fn accent_and_danger_text_is_legible_in_every_built_in_theme() {
        use crate::themes::mix;

        let neutral = [false, true].map(|dark| Theme::kiln().for_interface(false, dark));
        for theme in crate::themes::built_in().into_iter().chain(neutral) {
            let shade = if theme.dark { 0xffffff } else { 0x000000 };
            for ground in [theme.chrome, theme.bg, theme.raised] {
                for tone in [theme.accent, theme.danger] {
                    let tints = [0.10, 0.12, 0.14, 0.16, 0.20, 0.24].map(|t| mix(ground, tone, t));
                    let shades = [0.05, 0.08, 0.13].map(|t| mix(ground, shade, t));
                    for bg in [ground].into_iter().chain(tints).chain(shades) {
                        let ink = theme.legible(tone, [bg]);
                        let ratio = contrast_ratio(ink, bg);
                        assert!(ratio >= 4.5, "{}: #{ink:06x} on #{bg:06x} is {ratio:.2}", theme.name);
                    }
                }
            }
        }
    }

    #[test]
    fn legible_changes_a_tone_only_as_far_as_it_must() {
        for dark in [false, true] {
            let high = Theme::kiln().for_interface_with_contrast(true, dark, true);
            for ground in [high.chrome, high.bg, high.raised] {
                assert_eq!(high.legible(high.accent, [ground]), high.accent);
                assert_eq!(high.legible(high.danger, [ground]), high.danger);
            }
        }
        let kiln = Theme::kiln();
        assert_eq!(kiln.legible(kiln.accent, [kiln.raised]), kiln.accent);

        let paper = Theme::paper();
        let ink = paper.legible(paper.accent, [paper.chrome]);
        let ratio = contrast_ratio(ink, paper.chrome);
        assert!((4.5..4.75).contains(&ratio), "{ratio}");
        assert_eq!(paper.legible(paper.accent, [paper.raised, paper.chrome]), ink);

        let mut faded = Theme::paper();
        faded.text = 0xc8c0b0;
        let ink = faded.legible(faded.accent, [faded.chrome]);
        assert!(contrast_ratio(ink, faded.chrome) >= 4.5, "faint text is no help");
    }

    #[test]
    fn terminal_args_gate_the_extended_palette_and_keep_ansi_first() {
        let mut theme = Theme::kiln();
        theme.extended.overrides.extend([(16, 0x123456), (255, 0xabcdef)]);
        let ansi_only = theme.terminal_args(false);
        let full = theme.terminal_args(true);
        assert_eq!(full["background"], "17140f");
        assert_eq!(full["scheme"], "dark");
        let palette = full["palette"].as_array().unwrap();
        assert_eq!(palette.len(), 256);
        assert_eq!(ansi_only["palette"].as_array().unwrap().as_slice(), &palette[..16]);
        for (i, c) in theme.ansi.iter().enumerate() {
            assert_eq!(palette[i], format!("{i}={c:06x}"));
        }
        for (i, entry) in palette.iter().enumerate() {
            assert!(entry.as_str().unwrap().starts_with(&format!("{i}=")));
        }
        assert_eq!(palette[1], "1=e8705f");
        assert_eq!(palette[16], "16=123456");
        assert_eq!(palette[255], "255=abcdef");
        theme.extended.enabled = false;
        assert_eq!(theme.terminal_args(true), ansi_only);
    }

    #[test]
    fn extended_baseline_follows_inputs_unless_frozen_and_never_includes_overrides() {
        for mut theme in [Theme::kiln(), Theme::paper()] {
            assert!(theme.extended.enabled && theme.extended.regenerate);
            let base = theme.extended_colors();
            let xterm = ExtendedPalette::default().base(&theme.ansi, theme.bg, theme.fg);
            assert_ne!(base, xterm);
            assert!(crate::themes::luminance(base[239]) > crate::themes::luminance(base[216]));
            theme.extended.overrides.insert(255, 0xabcdef);
            assert_eq!(theme.extended.base(&theme.ansi, theme.bg, theme.fg), base);
            theme.ansi[1] = 0xbb0000;
            assert_ne!(theme.extended.base(&theme.ansi, theme.bg, theme.fg), base);
            assert_eq!(theme.extended_colors()[239], 0xabcdef);

            theme.extended.frozen_base = Some(Box::new(base));
            theme.extended.regenerate = false;
            theme.bg = 0x505050;
            assert_eq!(theme.extended_colors()[..239], base[..239]);
            assert_eq!(theme.extended_colors()[239], 0xabcdef);
            theme.extended.overrides.clear();
            assert_eq!(theme.extended_colors(), base);
            assert_eq!(theme.ansi[1], 0xbb0000);
        }
    }

    #[test]
    fn built_in_themes_tint_selection_and_use_the_live_cursor_text_fallback() {
        for theme in [Theme::kiln(), Theme::paper()] {
            assert!(theme.selection_tinted);
            assert_eq!(theme.selection_opacity(), 0.30);
            assert_eq!(theme.cursor_text, theme.bg);
            assert_eq!(theme.cursor_text_for(0x123456), 0x123456);
        }
    }

    #[test]
    fn paper_lifts_raised_surfaces_above_the_background() {
        let t = Theme::paper();
        assert!(crate::themes::luminance(t.raised) > crate::themes::luminance(t.bg));
        assert!(crate::themes::luminance(t.bg) > crate::themes::luminance(t.chrome));
    }

    #[test]
    fn on_accent_uses_ink_on_bright_accents_and_white_on_deep_ones() {
        let mut bright = Theme::paper();
        bright.accent = 0xf0c674;
        assert_eq!(hex(bright.on_accent()), INK);
        assert!(
            contrast_ratio(bright.accent, INK) > contrast_ratio(bright.accent, WHITE),
            "bright accents read better with dark ink"
        );

        let mut deep = Theme::paper();
        deep.accent = 0x1e66f5;
        assert_eq!(hex(deep.on_accent()), WHITE);
        assert!(contrast_ratio(deep.accent, hex(deep.on_accent())) >= 4.5);
    }
}
