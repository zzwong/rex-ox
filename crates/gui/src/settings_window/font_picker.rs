use std::rc::Rc;

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle, text_field_box},
    model::{self, FontFaceInfo},
};
use crate::{
    icons::{IconName, compact},
    settings::Settings,
    stage::{FONT_FAMILY, FONT_SIZE, Metrics, set_span},
    term::{Look, Span},
    theme::{Theme, color},
};

/// Which font the font picker is choosing: the terminal's own, or one of its
/// fallbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontPickerTarget {
    Terminal,
    Fallback,
}

/// The font picker's tabs: the monospaced families, or every installed family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontPickerTab {
    Monospaced,
    AllFonts,
}

const FONT_PREVIEW_ROWS: u16 = 4;

fn preview_metrics(cache: &mut Option<Rc<Metrics>>, ts: &TextSystem, settings: &Settings) -> Rc<Metrics> {
    let family = settings.font_family.as_deref().unwrap_or(FONT_FAMILY);
    let size = settings.font_size.unwrap_or(FONT_SIZE).clamp(10.0, 18.0);
    if cache.as_ref().is_some_and(|m| m.needs_measure(family, size, settings)) {
        *cache = None;
    }
    cache.get_or_insert_with(|| Rc::new(Metrics::measure(ts, family, size, settings))).clone()
}

fn preview_spans(terminal: &Theme) -> impl Iterator<Item = (u16, Span)> + use<> {
    const COMPLETE: &str = "Build complete!";
    [
        (0, 0, "~/rex ⎇ main $ make && make test", terminal.fg, false, false),
        (1, 0, "'run() -> bool' is deprecated", terminal.muted, false, false),
        (2, 0, COMPLETE, terminal.ok, true, false),
        (2, COMPLETE.chars().count() as u16 + 1, "(1.24 sec)", terminal.fg, false, true),
        (3, 0, "Normal", terminal.fg, false, false),
        (3, 7, "Bold", terminal.fg, true, false),
        (3, 12, "Italic", terminal.fg, false, true),
        (3, 19, "Bold italic", terminal.fg, true, true),
    ]
    .into_iter()
    .flat_map(|(row, mut col, text, fg, bold, italic)| {
        let look = Look { fg, bold, italic, faint: false, underline: false, strike: false };
        // Like a terminal row, leave blank cells unshaped without splitting ligatures.
        text.split(' ').filter_map(move |word| {
            let starts: Vec<_> = word.char_indices().map(|(i, _)| i as u32).collect();
            let cells = starts.len() as u16;
            let start = col;
            col += cells + 1;
            (cells != 0).then(|| (row, Span { col: start, cells, text: word.to_owned(), look, wide: false, starts }))
        })
    })
}

fn preview_cell_offset(metrics: &Metrics, col: u16, row: u16) -> Point<Pixels> {
    point(metrics.cell_w * f32::from(col), metrics.line_h * f32::from(row))
}

/// The face the Font style menu marks: the face chosen from this family, or,
/// with none chosen, the installed face the base text is drawn in.
pub(crate) fn current_face(settings: &Settings, faces: &[FontFaceInfo]) -> Option<FontFaceInfo> {
    let family = settings.font_family.as_deref().unwrap_or(FONT_FAMILY);
    if let Some(face) = &settings.font_face
        && face.family.eq_ignore_ascii_case(family)
        && let Some(found) = faces.iter().find(|found| found.style.eq_ignore_ascii_case(&face.style))
    {
        return Some(found.clone());
    }
    // The slant shows in the base text more than the weight does, so a face
    // with the right slant wins when no face is chosen.
    let (weight, italic) = crate::typeset::base(settings).drawn();
    faces.iter().min_by_key(|face| (face.italic != italic, face.weight.abs_diff(weight))).cloned()
}

impl SettingsWindow {
    pub fn add_fallback_font(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.fallback_font_input.read(cx).value().trim().to_owned();
        self.add_fallback_named(&name, window, cx);
    }

    /// Adds `name` to the fallbacks, once, and closes the picker.
    pub fn add_fallback_named(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        // Picking a fallback that is already listed still closes the picker.
        self.open_menu = None;
        if !self.data.font_fallbacks.iter().any(|f| f == name) {
            self.data.font_fallbacks.push(name.to_owned());
            if self.fallback_font_input.read(cx).value().as_ref() == name {
                self.fallback_font_input.update(cx, |s, cx| s.set_value("", window, cx));
            }
            self.save_and_notify(cx);
        } else {
            cx.notify();
        }
    }

    /// Sets the terminal's own font family and remembers whether its weight is
    /// a variable axis.
    pub fn choose_terminal_font(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.data.font_family = (name != FONT_FAMILY).then(|| name.to_owned());
        // A face belongs to the family it was chosen from.
        self.data.font_face = None;
        self.refresh_weight_axis(name, cx);
        self.refresh_font_faces(name, cx);
        self.open_menu = None;
        self.save_and_notify(cx);
    }

    /// Reads the chosen family's weight axis off the UI thread, once per
    /// family, so opening Settings or choosing a font never reads a font file
    /// on the frame.
    pub(super) fn refresh_weight_axis(&mut self, family: &str, cx: &mut Context<Self>) {
        if let Some(axis) = model::cached_weight_axis(family) {
            self.font_weight_axis = axis;
            return;
        }
        self.font_weight_axis = None;
        let family = family.to_owned();
        cx.spawn(async move |this, cx| {
            let read = family.clone();
            let axis = cx.background_executor().spawn(async move { model::variable_weight_axis(&read) }).await;
            model::remember_weight_axis(&family, axis);
            let _ = this.update(cx, |sw, cx| {
                let current = sw.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
                if current.eq_ignore_ascii_case(&family) {
                    sw.font_weight_axis = axis;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Reads the chosen family's installed faces off the UI thread, once per
    /// family, so the Font style menu never runs fontconfig on the frame.
    pub(super) fn refresh_font_faces(&mut self, family: &str, cx: &mut Context<Self>) {
        if let Some(faces) = model::cached_faces(family) {
            self.font_faces = faces;
            return;
        }
        self.font_faces = None;
        let family = family.to_owned();
        cx.spawn(async move |this, cx| {
            let read = family.clone();
            let faces = cx.background_executor().spawn(async move { model::fetch_faces(&read) }).await;
            let _ = this.update(cx, |sw, cx| {
                let current = sw.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
                if current.eq_ignore_ascii_case(&family) {
                    sw.font_faces = faces;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens the font picker on the terminal font or on a fallback, with its
    /// search field ready.
    pub fn open_font_picker(&mut self, target: FontPickerTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.font_picker_target = target;
        self.font_picker_tab = FontPickerTab::Monospaced;
        self.font_picker_scroll = gpui_kit::UniformListScrollHandle::new();
        self.font_search.clear();
        self.font_search_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.open_menu = Some(super::option_menu::OpenMenu::Other("font-picker"));
        self.host_menu = None;
        cx.notify();
    }

    /// The font picker: a search field, the monospaced and all-fonts tabs,
    /// and the installed families, with the same picker choosing fallbacks.
    pub(super) fn font_picker_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let monospaced = self.font_picker_tab == super::FontPickerTab::Monospaced;
        let names = super::model::picker_fonts(monospaced, &self.installed_fonts, &self.mono_fonts, &self.font_search);
        let current = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        let target = self.font_picker_target;
        let list: AnyElement = if names.is_empty() {
            div()
                .id("font-picker-list")
                .h(px(40.0))
                .px(px(8.0))
                .py(px(10.0))
                .text_size(px(12.0))
                .text_color(color(theme.muted))
                .child("No fonts match.")
                .into_any_element()
        } else {
            let rows = names.len();
            let height = (rows as f32 * 27.0).clamp(27.0, 220.0);
            let names = names.clone();
            let current = current.clone();
            let fallbacks = self.data.font_fallbacks.clone();
            let row_theme = theme.clone();
            let list = uniform_list(
                "font-picker-list",
                rows,
                cx.processor(move |_, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .map(|ix| {
                            let name = names[ix].clone();
                            let chosen = match target {
                                super::FontPickerTarget::Terminal => name.eq_ignore_ascii_case(&current),
                                super::FontPickerTarget::Fallback => {
                                    fallbacks.iter().any(|fallback| fallback.eq_ignore_ascii_case(&name))
                                }
                            };
                            let picked = name.clone();
                            let hover = kit::control_hover(&row_theme);
                            let id = SharedString::from(format!("font-pick-{name}"));
                            let row = div()
                                .id(id.clone())
                                .role(Role::MenuItemRadio)
                                .aria_label(name.clone())
                                .aria_toggled(if chosen { Toggled::True } else { Toggled::False })
                                .h(px(26.0))
                                .w_full()
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_size(px(12.5))
                                .text_color(color(row_theme.text))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .on_click(cx.listener(move |sw, _, window, cx| match target {
                                    super::FontPickerTarget::Terminal => sw.choose_terminal_font(&picked, cx),
                                    super::FontPickerTarget::Fallback => sw.add_fallback_named(&picked, window, cx),
                                }))
                                .child(div().w(px(16.0)).when(chosen, |d| d.child(compact(IconName::Check))))
                                .child(name);
                            #[cfg(all(test, debug_assertions))]
                            let row = row.debug_selector(move || id.to_string());
                            row.into_any_element()
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .h(px(height))
            .pr(super::scrollbars::TRACK_WIDTH)
            .track_scroll(&self.font_picker_scroll);
            div()
                .relative()
                .child(crate::kinetic::list(list, &self.font_picker_scroll))
                .child(super::scrollbars::vertical(&self.font_picker_scroll, theme))
                .into_any_element()
        };
        let tabs = kit::segmented(
            "font-picker-tab",
            "Font",
            &[("Monospaced", monospaced), ("All Fonts", !monospaced)],
            theme,
            None,
            cx.listener(|sw, &idx: &usize, _, cx| {
                sw.font_picker_tab =
                    if idx == 0 { super::FontPickerTab::Monospaced } else { super::FontPickerTab::AllFonts };
                cx.notify();
            }),
        );
        let target = self.font_picker_target;
        let (input, label) = match target {
            super::FontPickerTarget::Terminal => (&self.custom_font_input, "Use Font"),
            super::FontPickerTarget::Fallback => (&self.fallback_font_input, "Add Font"),
        };
        let apply = cx.listener(move |sw, _, window, cx| {
            let name = match target {
                super::FontPickerTarget::Terminal => sw.custom_font_input.read(cx).value().trim().to_owned(),
                super::FontPickerTarget::Fallback => sw.fallback_font_input.read(cx).value().trim().to_owned(),
            };
            match target {
                super::FontPickerTarget::Terminal => sw.choose_terminal_font(&name, cx),
                super::FontPickerTarget::Fallback => sw.add_fallback_named(&name, window, cx),
            }
        });
        crate::popover::card(theme, 1.0)
            .p(px(6.0))
            .w(px(320.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(text_field_box("font-search-box", "Font", 306.0, &self.font_search_input, theme))
            .child(tabs)
            .child(list)
            .child(div().h(px(1.0)).bg(kit::hairline(theme)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(text_field_box("font-custom-box", label, 226.0, input, theme))
                    .child(kit::button("font-custom-apply", label, ButtonStyle::Primary, true, theme, apply)),
            )
            .into_any_element()
    }

    /// The terminal sample, set as the terminal draws it.
    pub(super) fn font_preview(&self, terminal: &Theme, cx: &App) -> AnyElement {
        let metrics = preview_metrics(&mut self.font_preview_metrics.borrow_mut(), cx.text_system(), &self.data);
        let height = metrics.line_h * f32::from(FONT_PREVIEW_ROWS);
        let spans = preview_spans(terminal);
        // The sample clips to the card rather than sizing it to the longest line.
        let preview = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for (row, span) in spans {
                        let origin = bounds.origin + preview_cell_offset(&metrics, span.col, row);
                        let line = set_span(&span, &metrics, span.look.color(), window.text_system());
                        let _ = line.paint(origin, metrics.line_h, TextAlign::Left, None, window, cx);
                    }
                });
            },
        )
        .w_full()
        .min_w_0()
        .h(height);
        div()
            .px(px(14.0))
            .pb(px(12.0))
            .child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(color(terminal.bg))
                    .border_1()
                    .border_color(kit::hairline(terminal))
                    .child(preview),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
