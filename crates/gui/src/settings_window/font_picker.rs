use gpui_kit::{prelude::*, *};

use super::{SettingsWindow, model};
use crate::stage::FONT_FAMILY;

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
}
