//! The Settings theme draft and its transient color picker.

use std::rc::Rc;

use gpui_kit::{
    component::{
        input::{InputEvent, InputState},
        slider::{Slider, SliderEvent, SliderState},
    },
    prelude::*,
    *,
};

use super::{
    SettingsWindow,
    detail_focus::TabReveal,
    kit::{self, text_field_box},
    make_input,
    model::{Modal, Section, format_ghostty_theme},
    theme_actions::ThemeSource,
};
use crate::{
    chrome::{frame_content_radii, frame_viewport},
    icons::{IconName, compact},
    theme::{IconKey, Theme, color},
    themes,
    workspace::set_editor_theme_preview,
};

const ANSI: [&str; 8] = ["Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"];
const CHANNELS: [(&str, u32); 3] = [("Red", 0xd95449), ("Green", 0x4f9b52), ("Blue", 0x4e86d8)];
/// Percent a stop of an icon part's slider moves it.
const ICON_STEP: u8 = 10;
/// The tiles the Icons section shows the draft's finish on: one of each kind.
const ICON_SAMPLES: [Section; 5] =
    [Section::General, Section::Themes, Section::Terminal, Section::Notifications, Section::RemoteHosts];
const CUBE_COLUMNS: u8 = 18;
const RAMP_START: u8 = 232;

#[derive(Clone, Copy)]
enum TerminalColor {
    Background,
    Text,
    Cursor,
    CursorText,
    Selection,
    SelectionText,
}

impl TerminalColor {
    const ALL: [Self; 6] =
        [Self::Background, Self::Text, Self::Cursor, Self::CursorText, Self::Selection, Self::SelectionText];

    fn rgb(self, t: &Theme) -> u32 {
        match self {
            Self::Background => t.bg,
            Self::Text => t.fg,
            Self::Cursor => t.cursor,
            Self::CursorText => t.cursor_text_for(t.bg),
            Self::Selection => themes::mix(t.bg, t.selection, t.selection_opacity()),
            Self::SelectionText => t.selection_text,
        }
    }
}

#[derive(Clone, Copy)]
enum Swatch {
    Terminal(TerminalColor),
    Ansi(u8),
    Extended(u8),
}

impl Swatch {
    fn label(self) -> SharedString {
        use TerminalColor::*;
        match self {
            Self::Terminal(Background) => "Background",
            Self::Terminal(Text) => "Text",
            Self::Terminal(Cursor) => "Cursor",
            Self::Terminal(CursorText) => "Cursor Text",
            Self::Terminal(Selection) => "Selection",
            Self::Terminal(SelectionText) => "Selected Text",
            Self::Ansi(i) => ANSI[usize::from(i) % ANSI.len()],
            Self::Extended(i) => return format!("Color {i}").into(),
        }
        .into()
    }
}

struct Draft {
    opening: Theme,
    edited: Theme,
    extended_base: [u32; 240],
    preview: bool,
}

impl Draft {
    fn new(theme: Theme) -> Self {
        let edited = Self::as_saved(&theme);
        let extended_base = Self::extended_base(&edited);
        Self { opening: edited.clone(), edited, extended_base, preview: true }
    }

    fn extended_base(theme: &Theme) -> [u32; 240] {
        theme.extended.base(&theme.ansi, theme.bg, theme.fg)
    }

    fn extended_colors(&self) -> [u32; 240] {
        let mut colors = self.extended_base;
        for (&index, &rgb) in &self.edited.extended.overrides {
            colors[usize::from(index - 16)] = rgb;
        }
        colors
    }

    fn rgb(&self, swatch: Swatch) -> u32 {
        match swatch {
            Swatch::Terminal(color) => color.rgb(&self.edited),
            Swatch::Ansi(i) => self.edited.ansi[usize::from(i)],
            Swatch::Extended(i) => self
                .edited
                .extended
                .overrides
                .get(&i)
                .copied()
                .unwrap_or_else(|| self.extended_base[usize::from(i - 16)]),
        }
    }

    fn as_saved(theme: &Theme) -> Theme {
        // Derive the preview from the same inputs as the saved Ghostty file.
        themes::parse(&theme.name, &format_ghostty_theme(theme))
    }

    fn set_color(&mut self, swatch: Swatch, rgb: u32) {
        use TerminalColor::*;
        let theme = &mut self.edited;
        if matches!(swatch, Swatch::Terminal(Selection | SelectionText)) && theme.selection_tinted {
            theme.selection = Selection.rgb(theme);
            theme.selection_tinted = false;
        }
        match swatch {
            Swatch::Terminal(Background) => theme.bg = rgb,
            Swatch::Terminal(Text) => theme.fg = rgb,
            Swatch::Terminal(Cursor) => theme.cursor = rgb,
            Swatch::Terminal(CursorText) => {
                theme.cursor_text_explicit = true;
                theme.cursor_text = rgb;
            }
            Swatch::Terminal(Selection) => theme.selection = rgb,
            Swatch::Terminal(SelectionText) => theme.selection_text = rgb,
            Swatch::Ansi(i) => theme.ansi[usize::from(i)] = rgb,
            Swatch::Extended(i) => {
                theme.extended.overrides.insert(i, rgb);
                return;
            }
        }
        self.edited = Self::as_saved(&self.edited);
        if self.edited.extended.regenerate && matches!(swatch, Swatch::Terminal(Background | Text) | Swatch::Ansi(_)) {
            self.extended_base = Self::extended_base(&self.edited);
        }
    }

    fn set_regenerate(&mut self, regenerate: bool) {
        if self.edited.extended.regenerate != regenerate {
            self.edited.extended.regenerate = regenerate;
            // Freezing stores the baseline, so Reset Overrides can still reveal it.
            self.edited.extended.frozen_base = (!regenerate).then(|| Box::new(self.extended_base));
            if regenerate {
                self.extended_base = Self::extended_base(&self.edited);
            }
        }
    }

    fn reset_extended_overrides(&mut self) {
        self.edited.extended.overrides.clear();
    }

    /// Sets a part of the icon finish, or with `None` leaves it to the
    /// icon style. False when it already had that value.
    fn set_icon(&mut self, key: IconKey, value: Option<u8>) -> bool {
        let changed = self.edited.icons.get(key) != value;
        self.edited.icons.set(key, value);
        changed
    }

    fn revert(&mut self) {
        self.edited = self.opening.clone();
        self.extended_base = Self::extended_base(&self.edited);
    }

    fn preview(&self) -> Option<&Theme> {
        self.preview.then_some(&self.edited)
    }
}

pub(super) struct ThemeEditor {
    draft: Draft,
    name: Entity<InputState>,
    source: ThemeSource,
    show_extended: bool,
    picker: Option<ColorPicker>,
    scroll: ScrollHandle,
    pub(super) tab_reveal: Option<Rc<TabReveal>>,
    _name_subscription: Subscription,
}

struct ColorPicker {
    swatch: Swatch,
    at: Point<Pixels>,
    hex: Entity<InputState>,
    sliders: [Entity<SliderState>; 3],
    _subscriptions: Vec<Subscription>,
}

impl ColorPicker {
    fn valid_hex(&self, cx: &App) -> bool {
        super::model::parse_hex_color(self.hex.read(cx).value().as_ref()).is_some()
    }
}

fn hex(rgb: u32) -> String {
    format!("#{rgb:06X}")
}

fn shift(channel: usize) -> usize {
    8 * (2 - channel)
}

fn channel_value(rgb: u32, channel: usize) -> f32 {
    (rgb >> shift(channel) & 0xff) as f32
}

fn theme_name(dark: bool) -> &'static str {
    if dark { "Untitled Dark Theme" } else { "Untitled Light Theme" }
}

fn shuffled_name(current: &str, dark: bool, taken: impl Fn(&str) -> bool) -> String {
    let names = if dark {
        ["Evening Grove", "Quiet Harbor", "Indigo Hour", "Winter Embers", "Night Orchard"]
    } else {
        ["Morning Grove", "Clear Harbor", "Golden Hour", "Spring Glass", "Daybreak Orchard"]
    };
    let start = names.iter().position(|&name| name == current.trim()).map_or(0, |i| i + 1);
    names
        .into_iter()
        .cycle()
        .skip(start)
        .take(names.len())
        .map(str::to_owned)
        .chain((2..).map(|i| format!("{} {i}", theme_name(dark))))
        .find(|name| name != current.trim() && !taken(name))
        .expect("the supply of numbered theme names exceeds the theme directory")
}

impl SettingsWindow {
    pub(super) fn open_new_theme(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut theme = Theme::for_appearance(dark);
        theme.name = theme_name(dark).to_owned();
        theme.selection = TerminalColor::Selection.rgb(&theme);
        theme.selection_text = theme.fg;
        theme.selection_tinted = false;
        theme.cursor_text = TerminalColor::CursorText.rgb(&theme);
        theme.cursor_text_explicit = true;
        self.open_theme_editor(theme, ThemeSource::New, window, cx);
    }

    pub(super) fn open_theme_editor(
        &mut self,
        theme: Theme,
        source: ThemeSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_modal(Modal::ThemeEditor, window, cx);
        let name = make_input("Theme name", &theme.name, window, cx);
        let sub = cx.subscribe_in(&name, window, |sw, field, ev, _, cx| match ev {
            InputEvent::Change => {
                let value = field.read(cx).value().to_string();
                if let Some(editor) = &mut sw.theme_editor {
                    editor.draft.edited.name = value;
                }
                sw.theme_error = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => sw.commit_theme_editor(cx),
            _ => {}
        });
        self.theme_editor = Some(ThemeEditor {
            draft: Draft::new(theme),
            name: name.clone(),
            source,
            show_extended: false,
            picker: None,
            scroll: ScrollHandle::new(),
            tab_reveal: None,
            _name_subscription: sub,
        });
        name.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.update_theme_preview(cx);
    }

    pub(super) fn editing_theme(&self) -> Option<&Theme> {
        self.theme_editor.as_ref()?.draft.preview()
    }

    /// The name of the draft whose changes an Escape or Cancel would discard.
    pub(super) fn unsaved_theme_name(&self) -> Option<&str> {
        let editor = self.theme_editor.as_ref()?;
        (editor.draft.edited != editor.draft.opening).then_some(editor.draft.edited.name.as_str())
    }

    pub(super) fn request_close_theme_editor(&mut self, cx: &mut Context<Self>) {
        if self.unsaved_theme_name().is_some() {
            self.discard_theme_confirm = true;
            cx.notify();
        } else {
            self.close_modal(cx);
        }
    }

    pub(super) fn discard_theme_editor(&mut self, cx: &mut Context<Self>) {
        self.discard_theme_confirm = false;
        self.close_modal(cx);
    }

    pub(super) fn keep_editing_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard_theme_confirm = false;
        self.focus_theme_editor_name(window, cx);
        cx.notify();
    }

    pub(super) fn displayed_theme(&self) -> &Theme {
        self.editing_theme().unwrap_or(&self.theme)
    }

    fn update_theme_preview(&self, cx: &mut Context<Self>) {
        let preview = self.editing_theme().cloned();
        set_editor_theme_preview(preview, cx);
        cx.notify();
    }

    pub(super) fn clear_theme_editor(&mut self, cx: &mut Context<Self>) {
        if self.theme_editor.take().is_some() {
            self.update_theme_preview(cx);
        }
    }

    pub(super) fn commit_theme_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.theme_editor else { return };
        if self.pending_theme_write.is_some() || editor.picker.as_ref().is_some_and(|picker| !picker.valid_hex(cx)) {
            return;
        }
        self.save_theme_draft(editor.draft.edited.clone(), editor.source.clone(), cx);
    }

    fn shuffle_theme_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else { return };
        let theme = &mut editor.draft.edited;
        let name = shuffled_name(&theme.name, theme.dark, super::theme_actions::theme_name_taken);
        theme.name.clone_from(&name);
        self.theme_error = None;
        editor.name.update(cx, |state, cx| {
            state.set_value(name, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        cx.notify();
    }

    fn revert_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else { return };
        let picker_was_open = editor.picker.take().is_some();
        editor.draft.revert();
        let name = editor.draft.edited.name.clone();
        editor.name.update(cx, |state, cx| {
            state.set_value(name, window, cx);
            if picker_was_open {
                state.focus(window, cx);
            }
        });
        self.theme_error = None;
        self.update_theme_preview(cx);
    }

    fn set_theme_icon(&mut self, key: IconKey, value: Option<u8>, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else { return };
        if !editor.draft.set_icon(key, value) {
            return;
        }
        self.theme_error = None;
        if editor.draft.preview {
            self.update_theme_preview(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn close_theme_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if self.theme_editor.as_mut().and_then(|editor| editor.picker.take()).is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn focus_theme_editor_name(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.theme_editor {
            editor.name.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn open_color_picker(&mut self, swatch: Swatch, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else { return };
        let current = editor.draft.rgb(swatch);
        let hex = make_input("#RRGGBB", &hex(current), window, cx);
        let sliders = std::array::from_fn(|i| {
            cx.new(|_| SliderState::new().max(255.0).step(1.0).default_value(channel_value(current, i)))
        });
        let mut subscriptions = vec![cx.subscribe_in(&hex, window, |sw, input, event, window, cx| {
            let value = super::model::parse_hex_color(input.read(cx).value().as_ref());
            match event {
                InputEvent::Change => {
                    if let Some(rgb) = value {
                        sw.update_picker_color(rgb, false, window, cx);
                    } else {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } if value.is_some() => {
                    sw.close_theme_picker(cx);
                    sw.modal_focus.focus(window, cx);
                }
                _ => {}
            }
        })];
        for (i, slider) in sliders.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(slider, window, move |sw, _, event, window, cx| {
                if let SliderEvent::Change(value) = event
                    && let Some(editor) = &sw.theme_editor
                    && let Some(picker) = &editor.picker
                {
                    let current = editor.draft.rgb(picker.swatch);
                    let bits = shift(i);
                    let rgb = (current & !(0xff << bits)) | (value.start() as u32) << bits;
                    sw.update_picker_color(rgb, true, window, cx);
                }
            }));
        }
        editor.picker = Some(ColorPicker { swatch, at, hex: hex.clone(), sliders, _subscriptions: subscriptions });
        hex.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        cx.notify();
    }

    fn update_picker_color(&mut self, rgb: u32, from_slider: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else { return };
        let Some(picker) = &editor.picker else { return };
        if from_slider {
            picker.hex.update(cx, |state, cx| state.set_value(hex(rgb), window, cx));
        } else {
            for (i, slider) in picker.sliders.iter().enumerate() {
                slider.update(cx, |state, cx| state.set_value(channel_value(rgb, i), window, cx));
            }
        }
        if editor.draft.rgb(picker.swatch) != rgb {
            editor.draft.set_color(picker.swatch, rgb);
            if editor.draft.preview {
                self.update_theme_preview(cx);
                return;
            }
        }
        cx.notify();
    }

    fn edit_extended(&mut self, edit: impl FnOnce(&mut Draft), window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.theme_editor else { return };
        if editor.picker.take().is_some() {
            self.modal_focus.focus(window, cx);
        }
        edit(&mut editor.draft);
        self.update_theme_preview(cx);
    }

    fn render_extended_palette(editor: &ThemeEditor, interface: &Theme, cx: &mut Context<Self>) -> Div {
        let palette = &editor.draft.edited.extended;
        let edit_regenerate = cx.listener(|sw, _: &ClickEvent, window, cx| {
            sw.edit_extended(|draft| draft.set_regenerate(!draft.edited.extended.regenerate), window, cx);
        });
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Extended Palette")
                    .child(kit::toggle_switch(
                        "theme-editor-extended",
                        "Extended Palette",
                        palette.enabled,
                        interface,
                        cx.listener(|sw, _, window, cx| {
                            sw.edit_extended(|draft| draft.edited.extended.enabled ^= true, window, cx);
                        }),
                    )),
            )
            .children(palette.enabled.then(|| {
                let divider = || div().h(px(1.0)).w_full().bg(kit::hairline(interface));
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .bg(kit::well_bg(interface))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(div().flex_1().min_w_0().child("Automatically regenerate palette").child(
                                div().text_size(px(11.0)).text_color(color(interface.muted)).child(
                                    "Changes to the base theme colors and the ANSI Standard palette update the extended palette.",
                                ),
                            ))
                            .child(kit::toggle_switch(
                                "theme-editor-regenerate",
                                "Automatically regenerate palette",
                                palette.regenerate,
                                interface,
                                edit_regenerate,
                            )),
                    )
                    .child(divider())
                    .child(
                        div()
                            .id("theme-editor-extended-disclosure")
                            .role(Role::Button)
                            .aria_label(if editor.show_extended { "Hide extended palette" } else { "Show extended palette" })
                            .aria_expanded(editor.show_extended)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(4.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .hover({
                                let bg = kit::control_hover(interface);
                                move |s| s.bg(bg)
                            })
                            .on_click(cx.listener(|sw, _, window, cx| {
                                if sw.close_theme_picker(cx) {
                                    sw.modal_focus.focus(window, cx);
                                }
                                if let Some(editor) = &mut sw.theme_editor {
                                    editor.show_extended = !editor.show_extended;
                                    cx.notify();
                                }
                            }))
                            .child(compact(if editor.show_extended { IconName::ChevronDown } else { IconName::ChevronRight }))
                            .child(if editor.show_extended { "Hide extended palette" } else { "Show extended palette" }),
                    )
                    .children(editor.show_extended.then(divider))
                    .children(editor.show_extended.then(|| Self::render_extended_swatches(&editor.draft, interface, cx)))
            }))
    }

    fn render_extended_swatches(draft: &Draft, interface: &Theme, cx: &mut Context<Self>) -> Div {
        let colors = draft.extended_colors();
        let tooltip_theme = Rc::new(interface.clone());
        let row = |indices: std::ops::RangeInclusive<u8>, height, cx: &mut Context<Self>| {
            div().flex().gap(px(4.0)).children(indices.map(|index| {
                let rgb = colors[usize::from(index - 16)];
                let theme = tooltip_theme.clone();
                div()
                    .id(("theme-editor-extended-swatch", usize::from(index)))
                    .role(Role::Button)
                    .aria_label(format!("{index}: {}", hex(rgb)))
                    .flex_1()
                    .min_w_0()
                    .h(px(height))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(kit::hairline(interface))
                    .bg(color(rgb))
                    .cursor_pointer()
                    .hover({
                        let accent = color(interface.accent);
                        move |s| s.border_color(accent)
                    })
                    .on_click(cx.listener(move |sw, event: &ClickEvent, window, cx| {
                        sw.open_color_picker(Swatch::Extended(index), event.position(), window, cx);
                    }))
                    .tooltip(move |window, cx| {
                        kit::text_tooltip(format!("{index}: {}", hex(rgb)).into(), &theme)(window, cx)
                    })
            }))
        };
        let cube = div().flex().flex_col().gap(px(4.0)).children(
            (16..RAMP_START)
                .step_by(usize::from(CUBE_COLUMNS))
                .map(|start| row(start..=start + CUBE_COLUMNS - 1, 22.0, cx)),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().font_weight(FontWeight::MEDIUM).child("Color Cube"))
            .child(cube)
            .child(div().mt(px(4.0)).font_weight(FontWeight::MEDIUM).child("Grayscale Ramp"))
            .child(row(RAMP_START..=255, 19.0, cx))
            .child(div().mt(px(6.0)).flex().child(kit::dialog_button(
                "theme-editor-reset-extended",
                "Reset Overrides",
                kit::ButtonStyle::Danger,
                !draft.edited.extended.overrides.is_empty(),
                interface,
                cx.listener(|sw, _, window, cx| sw.edit_extended(Draft::reset_extended_overrides, window, cx)),
            )))
    }

    pub(super) fn reveal_theme_reset_tab(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.theme_editor else { return };
        let target = if editor.picker.is_none() && !self.discard_theme_confirm && self.pending_theme_write.is_none() {
            IconKey::ALL
                .into_iter()
                .filter(|&key| editor.draft.edited.icons.get(key).is_some())
                .map(|key| self.control_focus(("theme-editor-icon-reset", key as usize), cx))
                .find(|handle| handle.is_focused(window))
        } else {
            None
        };
        if let Some(editor) = &mut self.theme_editor {
            editor.tab_reveal = target.map(TabReveal::new);
        }
        cx.notify();
    }

    pub(super) fn render_theme_editor(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.theme_editor.as_ref()?;
        // A draft can temporarily have no contrast. Keep the editing controls
        // in the saved interface colors so the user can still adjust it or cancel.
        let interface = &self.saved_interface_theme();
        let edited = &editor.draft.edited;
        let title = if edited.dark { "Dark Theme" } else { "Light Theme" };
        let header = div()
            .px(px(18.0))
            .py(px(14.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(compact(IconName::Palette))
            .child(text_field_box("theme-editor-name", "Name", 244.0, &editor.name, interface))
            .child(
                div()
                    .id("theme-editor-shuffle")
                    .role(Role::Button)
                    .aria_label("Shuffle theme name")
                    .size(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.0))
                    .bg(kit::control_bg(interface))
                    .cursor_pointer()
                    .on_click(cx.listener(|sw, _, window, cx| sw.shuffle_theme_name(window, cx)))
                    .tooltip(kit::text_tooltip("Shuffle theme name".into(), interface))
                    .child(compact(IconName::Sparkles))
                    .map(|button| self.secondary_element(button, cx)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(kit::control_bg(interface))
                    .text_size(px(11.5))
                    .text_color(color(interface.muted))
                    .child(title),
            );
        let preview =
            div().flex().items_center().justify_between().font_weight(FontWeight::MEDIUM).child("Colors").child(
                div().flex().items_center().gap(px(8.0)).child("Preview").child(kit::toggle_switch(
                    "theme-editor-preview",
                    "Preview",
                    editor.draft.preview,
                    interface,
                    cx.listener(|sw, _, _, cx| {
                        if let Some(editor) = &mut sw.theme_editor {
                            editor.draft.preview = !editor.draft.preview;
                            sw.update_theme_preview(cx);
                        }
                    }),
                )),
            );
        let group = |title: &'static str, start, swatches: &[Swatch], cx: &mut Context<Self>| {
            div().flex().flex_col().gap(px(4.0)).child(div().font_weight(FontWeight::MEDIUM).child(title)).child(
                div().flex().gap(px(7.0)).children(swatches.iter().copied().enumerate().map(|(i, swatch)| {
                    let rgb = editor.draft.rgb(swatch);
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(color(interface.muted))
                                .child(swatch.label()),
                        )
                        .child(
                            div()
                                .id(("theme-editor-swatch", start + i))
                                .role(Role::Button)
                                .aria_label(swatch.label())
                                .aria_description(hex(rgb))
                                .rounded(px(5.0))
                                .overflow_hidden()
                                .border_1()
                                .border_color(kit::hairline(interface))
                                .bg(kit::control_bg(interface))
                                .cursor_pointer()
                                .on_click(cx.listener(move |sw, event: &ClickEvent, window, cx| {
                                    sw.open_color_picker(swatch, event.position(), window, cx);
                                }))
                                .child(div().h(px(21.0)).bg(color(rgb)))
                                .child(div().text_center().text_size(px(10.5)).py(px(2.0)).child(hex(rgb))),
                        )
                })),
            )
        };
        if let Some(reveal) = &editor.tab_reveal {
            reveal.begin_frame();
        }
        let body = div()
            .id("theme-editor-scroll")
            .max_h((frame_viewport(window).height - px(122.0)).max(px(150.0)))
            .overflow_y_scroll()
            .track_scroll(&editor.scroll)
            .px(px(18.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(preview)
            .child(
                div()
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(kit::well_bg(interface))
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .child(group("Terminal", 0, &TerminalColor::ALL.map(Swatch::Terminal), cx))
                    .child(group("ANSI Standard", 6, &std::array::from_fn::<_, 8, _>(|i| Swatch::Ansi(i as u8)), cx))
                    .child(group(
                        "ANSI Bright",
                        14,
                        &std::array::from_fn::<_, 8, _>(|i| Swatch::Ansi(i as u8 + 8)),
                        cx,
                    )),
            )
            .child(Self::render_extended_palette(editor, interface, cx))
            .child(self.render_icon_parts(edited, interface, cx));
        let foil = kit::hairline(interface);
        let footer = div()
            .px(px(18.0))
            .py(px(12.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(kit::dialog_button(
                "theme-editor-revert",
                "Revert",
                kit::ButtonStyle::Neutral,
                edited != &editor.draft.opening,
                interface,
                cx.listener(|sw, _, window, cx| sw.revert_theme_editor(window, cx)),
            ))
            .child(div().flex_1().min_w_0().children(self.theme_error.as_ref().map(|err| error_text(err, interface))))
            .child(kit::dialog_button(
                "theme-editor-cancel",
                "Cancel",
                kit::ButtonStyle::Neutral,
                true,
                interface,
                cx.listener(|sw, _, _, cx| sw.request_close_theme_editor(cx)),
            ))
            .child(kit::dialog_button(
                "theme-editor-save",
                "Save & Apply",
                kit::ButtonStyle::Primary,
                editor.picker.as_ref().is_none_or(|picker| picker.valid_hex(cx)),
                interface,
                cx.listener(|sw, _, _, cx| sw.commit_theme_editor(cx)),
            ));
        Some(
            kit::modal_backdrop("theme-editor", frame_content_radii(window.window_decorations()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|sw, _, window, cx| {
                        // The backdrop only dismisses the colour picker; a
                        // stray click does not throw the draft away.
                        if sw.close_theme_picker(cx) {
                            sw.modal_focus.focus(window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .id("theme-editor-card")
                        .role(Role::Dialog)
                        .aria_label(title)
                        .track_focus(&self.modal_focus)
                        .w(px(620.0))
                        .max_w(relative(0.96))
                        .rounded(px(14.0))
                        .bg(kit::card_bg(interface))
                        .text_color(color(interface.text))
                        .border_1()
                        .border_color(foil)
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .child(header)
                        .child(div().w_full().h(px(1.0)).bg(foil))
                        .child(
                            div()
                                .relative()
                                .child(crate::kinetic::list(body, &editor.scroll))
                                .child(super::scrollbars::vertical(&editor.scroll, interface))
                                .children(self.reveal_theme_tab(editor.scroll.clone(), cx)),
                        )
                        .child(div().w_full().h(px(1.0)).bg(foil))
                        .child(footer)
                        .children(
                            editor
                                .picker
                                .as_ref()
                                .map(|picker| render_picker(picker, editor.draft.rgb(picker.swatch), interface, cx)),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl SettingsWindow {
    /// The draft's icon finish: its tiles on the draft's sidebar, and a
    /// slider for each part, which shows the icon style's value until moved.
    fn render_icon_parts(&self, edited: &Theme, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let style = self.data.icon_style;
        let finish = kit::IconFinish::new(style, edited);
        let samples = div()
            .id("theme-editor-icon-samples")
            .p(px(10.0))
            .rounded(px(8.0))
            .bg(kit::sidebar_bg(edited))
            .border_1()
            .border_color(kit::hairline(edited))
            .flex()
            .gap(px(10.0))
            .children(ICON_SAMPLES.map(|section| kit::section_tile(section, &finish)));
        let stops = usize::from(IconKey::MAX / ICON_STEP) + 1;
        let rows = IconKey::ALL.map(|key| {
            let set = edited.icons.get(key);
            let value = set.unwrap_or(kit::style_value(style, key));
            let stop = usize::from((value + ICON_STEP / 2) / ICON_STEP);
            let slot = || div().size(px(22.0)).flex_shrink_0();
            let reset = match set {
                None => slot().into_any_element(),
                Some(_) => {
                    let id = ("theme-editor-icon-reset", key as usize);
                    let focus = self.control_focus(id, cx);
                    let ring = self.theme_detail_focus(focus.clone()).keyboard_only();
                    ring.track(
                        slot()
                            .id(id)
                            .role(Role::Button)
                            .aria_label(format!("{}: Use {}'s value", key.label(), style.label()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(kit::control_hover(theme)))
                            .tooltip(kit::text_tooltip(format!("Use {}'s value", style.label()).into(), theme))
                            .on_click(cx.listener(move |sw, _, window, cx| {
                                if focus.is_focused(window) {
                                    sw.focus_theme_editor_name(window, cx);
                                }
                                sw.set_theme_icon(key, None, cx);
                            }))
                            .child(compact(IconName::RotateCcw)),
                    )
                    .into_any_element()
                }
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().truncate().text_size(px(12.0)).child(key.label()))
                .child(kit::slider(
                    key.file_key(),
                    key.label(),
                    stops,
                    stop,
                    "",
                    theme,
                    None,
                    cx.listener(move |sw, &stop: &usize, _, cx| {
                        let value = u8::try_from(stop).map_or(IconKey::MAX, |s| s.saturating_mul(ICON_STEP));
                        sw.set_theme_icon(key, Some(value.min(IconKey::MAX)), cx);
                    }),
                ))
                .child(
                    div()
                        .w(px(38.0))
                        .text_right()
                        .text_size(px(12.0))
                        .text_color(color(if set.is_some() { theme.text } else { theme.muted }))
                        .child(format!("{value}%")),
                )
                .child(reset)
        });
        div().flex().flex_col().gap(px(8.0)).child(div().font_weight(FontWeight::MEDIUM).child("Icons")).child(
            div()
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(kit::well_bg(theme))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(samples)
                .children(rows)
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.muted))
                        .child(format!("Parts you haven't set follow Interface > Icon style ({}).", style.label())),
                ),
        )
    }
}

fn render_picker(picker: &ColorPicker, rgb: u32, theme: &Theme, cx: &mut Context<SettingsWindow>) -> AnyElement {
    let valid = picker.valid_hex(cx);
    let mut panel = crate::popover::card(theme, 1.0)
        .id("theme-color-picker")
        .role(Role::Group)
        .aria_label(picker.swatch.label())
        .w(px(258.0))
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .text_color(color(theme.text))
        .child(div().font_weight(FontWeight::MEDIUM).child(picker.swatch.label()))
        .child(div().w_full().h(px(24.0)).rounded(px(4.0)).bg(color(rgb)))
        .child(div().flex().items_center().justify_between().child("Hex").child(text_field_box(
            "theme-color-hex",
            "Hex",
            146.0,
            &picker.hex,
            theme,
        )));
    for (i, (label, track)) in CHANNELS.into_iter().enumerate() {
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(11.5))
                .child(div().w(px(38.0)).child(label))
                .child(
                    div().flex_1().child(
                        Slider::new(&picker.sliders[i])
                            .accessibility_label(label)
                            .bg(color(track))
                            .text_color(color(theme.text)),
                    ),
                )
                .child(div().w(px(25.0)).text_right().child(channel_value(rgb, i).to_string())),
        );
    }
    kit::pointer_menu(
        picker.at,
        panel
            .children((!valid).then(|| error_text("Enter a #RRGGBB color.", theme)))
            .child(div().flex().justify_end().child(kit::dialog_button(
                "theme-color-done",
                "Done",
                kit::ButtonStyle::Primary,
                valid,
                theme,
                cx.listener(|sw, _, window, cx| {
                    sw.close_theme_picker(cx);
                    sw.modal_focus.focus(window, cx);
                }),
            )))
            .into_any_element(),
    )
}

pub(super) fn error_text(err: &str, theme: &Theme) -> Div {
    div().text_size(px(11.5)).text_color(kit::error_ink(theme)).child(err.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Draft, Swatch, TerminalColor, Theme, shuffled_name};

    #[::core::prelude::v1::test]
    fn theme_reset_tab_reveals_the_ring_in_only_the_modal_viewport() {
        use super::{IconKey, Section, SettingsWindow};
        use crate::{settings::Settings, settings_window::model::Page};
        use gpui_kit::{AppContext, Bounds, Focusable, Keystroke, WindowBounds, WindowOptions, point, px, size};

        crate::workspace::tests::with_test_clipboard_workspace(
            module_path!(),
            stringify!(theme_reset_tab_reveals_the_ring_in_only_the_modal_viewport),
            |_, app| {
                let settings = app.update(|cx| {
                    let socket = Settings::settings_path().unwrap().with_file_name("local.sock");
                    let local = format!("unix://{}", socket.display());
                    cx.open_window_sync(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                                None,
                                size(px(760.0), px(420.0)),
                                cx,
                            ))),
                            ..Default::default()
                        },
                        |window, cx| {
                            cx.new(|cx| {
                                SettingsWindow::new(
                                    Page::Section(Section::Themes),
                                    false,
                                    Settings::default(),
                                    None,
                                    local.clone(),
                                    Default::default(),
                                    crate::diagnostics::local(&local, false, true),
                                    None,
                                    window,
                                    cx,
                                )
                            })
                        },
                    )
                    .unwrap()
                });
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| {
                            window.activate_window();
                            sw.open_new_theme(false, window, cx);
                            sw.set_theme_icon(IconKey::Gradient, Some(80), cx);
                        })
                        .unwrap();
                });
                for direction in ["tab", "shift-tab"] {
                    let (target, pending, inner, outer, outer_before) = app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                let editor = sw.theme_editor.as_ref().unwrap();
                                editor.scroll.set_offset(point(px(0.0), px(0.0)));
                                editor.name.read(cx).focus_handle(cx).focus(window, cx);
                                cx.notify();
                            })
                            .unwrap();
                        cx.update_window(settings.into(), |_, window, cx| {
                            let _ = window.draw(cx);
                        })
                        .unwrap();
                        let target = settings
                            .update(cx, |sw, _, cx| {
                                sw.control_focus(("theme-editor-icon-reset", IconKey::Gradient as usize), cx)
                            })
                            .unwrap();
                        cx.update_window(settings.into(), |_, window, cx| {
                            let tab = Keystroke::parse(direction).unwrap();
                            for _ in 0..16 {
                                window.dispatch_keystroke(tab.clone(), cx);
                                if target.is_focused(window) {
                                    return;
                                }
                            }
                            panic!("reset is not in the modal Tab cycle");
                        })
                        .unwrap();
                        let (pending, inner, outer) = settings
                            .update(cx, |sw, _, _| {
                                let editor = sw.theme_editor.as_ref().unwrap();
                                let pending = editor.tab_reveal.clone().unwrap();
                                let inner = editor.scroll.clone();
                                let outer =
                                    sw.detail_scroll(super::super::ScrollId::Page(Page::Section(Section::Themes)));
                                (pending, inner, outer)
                            })
                            .unwrap();
                        let outer_before = outer.offset();
                        assert_eq!(inner.offset().y, px(0.0));
                        (target, pending, inner, outer, outer_before)
                    });
                    app.update(|cx| {
                        cx.update_window(settings.into(), |_, window, cx| {
                            let _ = window.draw(cx);
                        })
                        .unwrap();
                    });
                    app.update(|cx| {
                        let ring = pending.measured_bounds().expect("the focused reset reports its full ring");
                        let viewport = inner.bounds();
                        assert!(ring.bottom() > viewport.bottom(), "compact modal must clip the reset initially");
                        let expected = (viewport.bottom() - ring.bottom()).clamp(-inner.max_offset().y, px(0.0));
                        assert_eq!(inner.offset().y, expected, "{direction} uses the nearest offset");
                        assert!(ring.top() + expected >= viewport.top());
                        assert!(ring.bottom() + expected <= viewport.bottom());
                        assert_eq!(outer.offset(), outer_before);
                        settings
                            .update(cx, |sw, window, _| {
                                assert!(target.is_focused(window));
                                assert!(sw.theme_editor.as_ref().unwrap().tab_reveal.is_none());
                            })
                            .unwrap();
                    });
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn theme_icon_reset_buttons_are_keyboard_reachable_and_return_focus() {
        use super::{IconKey, Section};
        use crate::{settings::Settings, settings_window::model::Page};
        use gpui_kit::{AppContext, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};

        crate::workspace::tests::with_test_clipboard_workspace(
            module_path!(),
            stringify!(theme_icon_reset_buttons_are_keyboard_reachable_and_return_focus),
            |_, app| {
                let settings = app.update(|cx| {
                    let socket = Settings::settings_path().unwrap().with_file_name("local.sock");
                    let local = format!("unix://{}", socket.display());
                    super::super::open_with(
                        Page::Section(Section::Themes),
                        false,
                        Settings::default(),
                        None,
                        local.clone(),
                        Default::default(),
                        crate::diagnostics::local(&local, false, true),
                        None,
                        cx,
                    )
                    .unwrap()
                });
                let selected = [IconKey::Gradient, IconKey::Rim];
                let reset_id = |key: IconKey| ("theme-editor-icon-reset", key as usize);
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| {
                            window.activate_window();
                            sw.open_new_theme(false, window, cx);
                            sw.set_theme_icon(selected[0], Some(80), cx);
                            sw.set_theme_icon(selected[1], Some(90), cx);
                        })
                        .unwrap();
                });

                for (position, key) in ["enter", "space"].into_iter().enumerate() {
                    app.update(|cx| {
                        cx.update_window(settings.into(), |_, window, cx| {
                            let _ = window.draw(cx);
                        })
                        .unwrap();
                        let (name, controls) = settings
                            .update(cx, |sw, _, cx| {
                                let name = sw.theme_editor.as_ref().unwrap().name.read(cx).focus_handle(cx);
                                let controls = IconKey::ALL.map(|part| (part, sw.control_focus(reset_id(part), cx)));
                                (name, controls)
                            })
                            .unwrap();
                        cx.update_window(settings.into(), |_, window, cx| {
                            assert!(name.is_focused(window));
                            let mut visited = Vec::new();
                            let tab = Keystroke::parse("tab").unwrap();
                            for _ in 0..16 {
                                window.dispatch_keystroke(tab.clone(), cx);
                                if name.is_focused(window) {
                                    break;
                                }
                                for (part, handle) in &controls {
                                    if handle.is_focused(window) {
                                        visited.push(*part);
                                    }
                                }
                            }
                            assert!(name.is_focused(window), "dialog Tab cycle wraps to its name");
                            assert_eq!(visited, selected[position..]);
                            let (_, target) = controls.iter().find(|(part, _)| *part == selected[position]).unwrap();
                            for _ in 0..16 {
                                window.dispatch_keystroke(tab.clone(), cx);
                                if target.is_focused(window) {
                                    return;
                                }
                            }
                            panic!("enabled reset is not a Tab stop");
                        })
                        .unwrap();
                        cx.update_window(settings.into(), |_, window, cx| {
                            let _ = window.draw(cx);
                            let keystroke = Keystroke::parse(key).unwrap();
                            window.dispatch_event(
                                PlatformInput::KeyDown(KeyDownEvent {
                                    keystroke: keystroke.clone(),
                                    is_held: false,
                                    prefer_character_input: false,
                                }),
                                cx,
                            );
                            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
                        })
                        .unwrap();
                        settings
                            .update(cx, |sw, window, cx| {
                                let editor = sw.theme_editor.as_ref().unwrap();
                                assert!(editor.name.read(cx).focus_handle(cx).is_focused(window));
                                assert_eq!(editor.draft.edited.icons.get(selected[0]), None);
                                assert_eq!(editor.draft.edited.icons.get(selected[1]), (position == 0).then_some(90));
                            })
                            .unwrap();
                    });
                }
            },
        );
    }

    #[test]
    fn shuffle_skips_existing_names_and_the_name_already_in_the_field() {
        assert_eq!(shuffled_name("Evening Grove", true, |name| name == "Quiet Harbor"), "Indigo Hour");
        assert_eq!(shuffled_name("", false, |name| !name.ends_with(" 3")), "Untitled Light Theme 3");
    }

    #[test]
    fn preview_matches_a_name_only_save_and_retains_inheritance() {
        let mut draft = Draft::new(Theme::paper());
        draft.edited.name = "Paper Copy".to_owned();
        let saved = Draft::as_saved(&draft.edited);
        assert_eq!(draft.preview(), Some(&saved));
        assert!(saved.selection_tinted);
        assert!(!saved.cursor_text_explicit);

        draft.set_color(Swatch::Terminal(TerminalColor::CursorText), 0x123456);
        assert!(draft.edited.cursor_text_explicit);
        assert!(draft.edited.selection_tinted);
        draft.set_color(Swatch::Terminal(TerminalColor::SelectionText), 0x654321);
        assert!(!draft.edited.selection_tinted);
        assert_eq!(draft.preview(), Some(&Draft::as_saved(&draft.edited)));
    }

    #[test]
    fn a_background_edit_changes_the_drafts_appearance_while_editing() {
        let mut draft = Draft::new(Theme::kiln());
        assert!(draft.edited.dark);
        draft.set_color(Swatch::Terminal(TerminalColor::Background), 0xf5f5f5);
        assert!(!draft.edited.dark);
        draft.set_color(Swatch::Terminal(TerminalColor::Background), 0x101010);
        assert!(draft.edited.dark);
    }

    #[test]
    fn generated_swatches_follow_inputs_but_preview_keeps_cube_and_ramp_overrides() {
        let mut draft = Draft::new(Theme::kiln());
        assert!(draft.edited.extended.enabled);
        assert!(draft.edited.extended.regenerate);
        let opening = draft.extended_colors();
        draft.set_color(Swatch::Extended(16), 0x123456);
        draft.set_color(Swatch::Extended(255), 0x654321);
        draft.set_color(Swatch::Terminal(TerminalColor::Background), 0x404040);
        let after_bg = draft.extended_colors();
        assert_ne!(after_bg[1..239], opening[1..239]);
        draft.set_color(Swatch::Ansi(1), 0x00ff77);
        let after_ansi = draft.extended_colors();
        assert_ne!(after_ansi[1..239], after_bg[1..239]);
        assert_eq!(draft.rgb(Swatch::Extended(16)), 0x123456);
        assert_eq!(draft.rgb(Swatch::Extended(255)), 0x654321);
        assert_eq!(after_ansi, draft.preview().unwrap().extended_colors());
        assert_eq!(draft.preview(), Some(&Draft::as_saved(&draft.edited)));
    }

    #[test]
    fn freeze_persists_the_baseline_and_reset_only_clears_overrides() {
        let mut draft = Draft::new(Theme::kiln());
        let baseline = draft.extended_colors();
        draft.set_color(Swatch::Extended(16), 0x123456);
        draft.set_color(Swatch::Extended(255), 0x654321);
        let with_overrides = draft.extended_colors();
        draft.set_regenerate(false);
        draft.set_color(Swatch::Terminal(TerminalColor::Background), 0x505050);
        draft.set_color(Swatch::Ansi(1), 0x0011ff);
        assert_eq!(draft.preview(), Some(&Draft::as_saved(&draft.edited)));
        let mut reopened = Draft::new(Draft::as_saved(&draft.edited));
        assert!(!reopened.edited.extended.regenerate);
        assert_eq!(reopened.edited.extended.frozen_base.as_deref(), Some(&baseline));
        assert_eq!(reopened.extended_colors(), with_overrides);
        reopened.reset_extended_overrides();
        assert!(reopened.edited.extended.overrides.is_empty());
        assert_eq!(reopened.extended_colors(), baseline);
        assert_eq!(reopened.edited.ansi, draft.edited.ansi);
        assert_eq!(reopened.edited.bg, draft.edited.bg);
        assert_eq!(reopened.edited.fg, draft.edited.fg);
        assert_eq!(reopened.preview(), Some(&Draft::as_saved(&reopened.edited)));
        reopened.revert();
        assert_eq!(reopened.extended_colors(), with_overrides);
        assert_eq!(reopened.edited.extended.frozen_base.as_deref(), Some(&baseline));
    }

    #[test]
    fn regenerating_again_or_disabling_extended_colors_does_not_drop_overrides() {
        let mut draft = Draft::new(Theme::kiln());
        draft.set_color(Swatch::Extended(231), 0x123456);
        draft.set_regenerate(false);
        let frozen = draft.extended_colors();
        draft.set_color(Swatch::Terminal(TerminalColor::Text), 0xff00ff);
        assert_eq!(draft.extended_colors(), frozen);
        draft.edited.extended.enabled = false;
        assert_eq!(draft.preview(), Some(&Draft::as_saved(&draft.edited)));
        draft.set_regenerate(true);
        draft.edited.extended.enabled = true;
        assert!(draft.edited.extended.frozen_base.is_none());
        assert_eq!(draft.rgb(Swatch::Extended(231)), 0x123456);
        assert_ne!(draft.extended_colors(), frozen);
        assert_eq!(draft.preview(), Some(&Draft::as_saved(&draft.edited)));
    }

    #[test]
    fn revert_restores_opening_colors_and_extended_state_without_enabling_preview() {
        let mut draft = Draft::new(Theme::kiln());
        let opening = draft.edited.clone();
        assert!(opening.selection_tinted);
        assert!(!opening.cursor_text_explicit);
        draft.edited.name = "Changed".into();
        draft.set_color(Swatch::Ansi(14), 0x123456);
        assert_eq!(draft.preview().unwrap().ansi[14], 0x123456);
        draft.set_regenerate(false);
        draft.set_color(Swatch::Extended(232), 0x112233);
        draft.edited.extended.enabled = false;
        draft.preview = false;
        draft.revert();
        assert_eq!(draft.edited, opening);
        assert_eq!(draft.extended_colors(), opening.extended_colors());
        assert!(draft.preview().is_none());
        draft.preview = true;
        assert_eq!(draft.preview(), Some(&opening));
    }
}
