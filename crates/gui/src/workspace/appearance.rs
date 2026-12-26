use std::{collections::HashSet, time::Duration};

use gpui_kit::{prelude::*, *};
use rex_core::session;
use serde_json::{Value, json};

use super::{
    Msg, Workspace, WorkspaceRole,
    ordered_queue::{Ordered, OrderedTx},
};
use crate::{
    attachments::ShownLease,
    desktop_a11y::SystemContrast,
    settings::Settings,
    theme::{Theme, alpha, color},
};

#[derive(Default)]
pub(super) enum ThemeDelivery {
    #[default]
    Suspended,
    Unanswered,
    Checking {
        requested_again: bool,
    },
    Attached(HashSet<String>),
}

impl ThemeDelivery {
    pub(super) fn suspend(&mut self) {
        *self = Self::Suspended;
    }

    pub(super) fn attached(&mut self) {
        *self = Self::Attached(HashSet::new());
    }

    pub(super) fn recovered(&mut self, lease: ShownLease) -> bool {
        if !matches!(self, Self::Suspended) {
            return false;
        }
        match lease {
            ShownLease::Confirmed => self.attached(),
            ShownLease::Unanswered => *self = Self::Unanswered,
            ShownLease::NeedsAttach => return false,
        }
        true
    }

    fn needs_check(&mut self) -> bool {
        match self {
            Self::Unanswered => {
                *self = Self::Checking { requested_again: false };
                true
            }
            Self::Checking { requested_again } => {
                *requested_again = true;
                false
            }
            _ => false,
        }
    }

    pub(super) fn checked(&mut self, confirmed: bool) -> bool {
        let Self::Checking { requested_again } = *self else { return false };
        if confirmed {
            self.attached();
        } else {
            *self = Self::Unanswered;
        }
        confirmed || requested_again
    }

    pub(super) fn forget(&mut self, block: &str) {
        if let Self::Attached(queued) = self {
            queued.remove(block);
        }
    }

    pub(super) fn retain(&mut self, alive: &HashSet<&str>) {
        if let Self::Attached(queued) = self {
            queued.retain(|b| alive.contains(b.as_str()));
        }
    }

    fn invalidate(&mut self) {
        if let Self::Attached(queued) = self {
            queued.clear();
        }
    }

    fn enqueue<'a>(
        &mut self,
        tx: &OrderedTx,
        connection: u64,
        session: &str,
        blocks: impl Iterator<Item = &'a str>,
        args: &Value,
    ) {
        let Self::Attached(queued) = self else { return };
        for block in blocks {
            if queued.contains(block) {
                continue;
            }
            let payload = json!({"session_id": session, "block_id": block, "method": "set_theme", "args": args});
            if tx.send(Ordered::SetTheme { connection, payload }).is_ok() {
                queued.insert(block.to_owned());
            }
        }
    }
}

impl WorkspaceRole {
    pub(super) fn display_dark(self, settings: &Settings, system_dark: bool) -> bool {
        let scheme = if self == Self::Quick {
            settings.quick_terminal_style.unwrap_or(settings.color_scheme)
        } else {
            settings.color_scheme
        };
        scheme.as_appearance().unwrap_or(system_dark)
    }

    pub(super) fn display_theme_override(self, settings: &Settings, system_dark: bool) -> Option<Theme> {
        let dark = self.display_dark(settings, system_dark);
        // Only the display changes; server defaults and shared component colors stay general.
        (dark != settings.effective_dark(system_dark)).then(|| settings.themes().theme(dark))
    }
}

impl Workspace {
    fn display_dark(&self) -> bool {
        self.role.display_dark(&self.settings, self.system_dark)
    }

    pub(crate) fn pane_style(&self) -> crate::settings::PaneStyle {
        if self.is_quick_terminal() {
            self.settings.quick_terminal_pane_style.unwrap_or(self.settings.pane_style)
        } else {
            self.settings.pane_style
        }
    }

    pub(crate) fn window_opacity(&self) -> f32 {
        if self.is_quick_terminal() {
            self.settings.quick_terminal_opacity.unwrap_or(self.settings.opacity)
        } else {
            self.settings.opacity
        }
    }

    /// Gives programs the shared terminal defaults when they query colors.
    pub(super) fn send_theme(&mut self) {
        let Some(tx) = &self.ordered_tx else { return };
        let connection = self.accepted_epoch();
        if self.was_destroyed()
            || !self.current_control(connection)
            || !self.snapshot().supersedes(self.shown_id(), self.view_floor())
        {
            return;
        }
        if self.theme_delivery.needs_check() {
            let Some(gate) = self.attachments.clone() else { return };
            let (session, tx) = (self.shown_id().to_owned(), self.msg_tx.clone());
            self.rt.spawn(async move {
                let check = gate.confirm_shown(connection, session).await;
                let _ = tx.send(Msg::ThemeAttachmentChecked(check));
            });
            return;
        }
        // Owned copies: the snapshot borrows the whole root, and delivery mutates its own queue.
        let shown = self.shown_id().to_owned();
        let blocks: Vec<String> = session::blocks(self.snapshot().raw())
            .filter(|b| session::is_terminal(b))
            .filter_map(|b| b["block_id"].as_str())
            .filter(|b| !self.terminals.is_suppressed(b))
            .map(str::to_owned)
            .collect();
        self.theme_delivery.enqueue(
            tx,
            connection,
            &shown,
            blocks.iter().map(String::as_str),
            &self.saved_defaults.args,
        );
    }

    pub(crate) fn system_appearance_changed(&mut self, dark: bool, cx: &mut Context<Self>) {
        let old_display_dark = self.display_dark();
        self.system_dark = dark;
        if self.appearance.is_none() {
            let theme = self.settings.active_theme(dark);
            self.set_theme(theme, cx);
            self.refresh_theme_picker(cx);
        } else if old_display_dark != self.display_dark() {
            self.refresh_display_theme(cx);
            cx.notify();
        }
    }

    /// Takes in a theme file that was changed or removed outside the app.
    pub(crate) fn reread_theme(&mut self, cx: &mut Context<Self>) {
        let theme = self.settings.active_theme(self.system_dark);
        if theme != self.saved_theme {
            self.set_theme(theme, cx);
        } else if self.display_dark() != self.settings.effective_dark(self.system_dark) {
            self.refresh_display_theme(cx);
        }
    }

    pub(super) fn desktop_theme_changed(&mut self, cx: &mut Context<Self>) {
        let dark = self.settings.effective_dark(self.system_dark);
        let choices = self.settings.themes();
        if let Some(slot) = choices.followed(dark)
            && !self.saved_theme.same_colors(&slot.theme, self.settings.extended_palette_enabled(dark))
        {
            self.set_theme(slot.theme.clone(), cx);
        } else if self.display_dark() != dark {
            self.refresh_display_theme(cx);
        }
        self.refresh_theme_picker(cx);
    }

    pub(super) fn refresh_theme_picker(&mut self, cx: &mut Context<Self>) {
        if self.palette.as_ref().is_some_and(|p| p.mode == crate::palette::Mode::Themes) {
            let rows = crate::palette::themes(self);
            if let Some(p) = self.palette.as_mut() {
                p.replace_items(rows, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        let slot = self.settings.extended_palette_enabled(self.settings.effective_dark(self.system_dark));
        if theme != self.saved_theme || slot != self.saved_defaults.extended_slot_enabled {
            if self.saved_defaults.update(&theme, slot) {
                self.theme_delivery.invalidate();
                self.send_theme();
            }
            self.saved_theme = theme;
        }
        self.sync_window_theme(cx);
    }

    pub(crate) fn base_interface_theme(&self) -> Theme {
        self.theme.for_interface(self.settings.tint_with_theme, self.display_dark())
    }

    pub(crate) fn interface_theme(&self) -> Theme {
        self.theme.for_interface_with_contrast(self.settings.tint_with_theme, self.display_dark(), self.high_contrast)
    }

    /// Whether bold text in this window's terminals uses bright colors now.
    pub(super) fn bold_bright(&self) -> bool {
        self.settings.bold_bright.applies(self.display_dark())
    }

    pub(super) fn refresh_display_theme(&mut self, cx: &mut Context<Self>) {
        let bold_bright = self.bold_bright();
        let mut rebold = false;
        for (_, mut t) in self.terminals.present_each() {
            rebold |= t.set_bold_bright(bold_bright);
        }
        let local_theme = self.role.display_theme_override(&self.settings, self.system_dark);
        let theme = display_theme(
            local_theme.as_ref().unwrap_or(&self.saved_theme),
            self.picker_theme.as_ref(),
            EditorThemePreview::get(cx),
        );
        let slot = if local_theme.is_some() {
            self.settings.extended_palette_enabled(self.display_dark())
        } else {
            self.saved_defaults.extended_slot_enabled
        };
        if *theme == self.theme && slot == self.display_defaults.extended_slot_enabled {
            if rebold {
                self.refresh_parked_frames();
                cx.notify();
            }
            return;
        }
        self.theme = theme.clone();
        if self.display_defaults.update(&self.theme, slot) {
            for (_, mut t) in self.terminals.present_each() {
                t.set_display_theme(&self.display_defaults.args);
            }
            self.refresh_parked_frames();
        } else if rebold {
            self.refresh_parked_frames();
        }
        self.sync_presenter_theme(cx);
        cx.notify();
    }

    pub(super) fn sync_window_theme(&mut self, cx: &mut Context<Self>) {
        self.refresh_display_theme(cx);
        sync_component_theme(
            self.picker_theme.as_ref().unwrap_or(&self.saved_theme),
            self.settings.tint_with_theme,
            self.settings.effective_dark(self.system_dark),
            cx,
        );
        // The raw terminal theme can stay put when the interface changes.
        cx.notify();
    }

    fn picker_base<'a>(&'a self, choices: &'a crate::desktop_theme::Choices<'_>) -> &'a Theme {
        // A name-only edit does not repaint the window. Opening the picker
        // still needs the latest selection to avoid pinning the followed slot.
        let dark = self.settings.effective_dark(self.system_dark);
        choices.followed(dark).map_or(&self.saved_theme, |s| &s.theme)
    }

    pub(crate) fn saved_theme_name(&self) -> String {
        self.picker_base(&self.settings.themes()).name.clone()
    }

    /// The picker's override is local to this window, even while an editor draft covers it.
    pub(crate) fn preview_theme(&mut self, theme: Option<Theme>, cx: &mut Context<Self>) {
        if theme != self.picker_theme {
            self.picker_theme = theme;
            self.sync_window_theme(cx);
        }
    }

    pub(super) fn apply_named_theme(
        &mut self,
        asked: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), crate::remote::Refusal> {
        use crate::remote::{Code, Refusal};
        let entries = crate::themes::catalog();
        let name = crate::themes::resolve_name(asked, &entries).map_err(|why| Refusal::new(Code::Refused, why))?;
        self.commit_picker_theme(name, window, cx).map_err(|why| Refusal::new(Code::Internal, why))
    }

    pub(crate) fn commit_picker_theme(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let theme = crate::themes::load(name).ok_or_else(|| format!("Could not load theme {name}"))?;
        let Some(name) = picker_theme_change(self.picker_base(&self.settings.themes()), theme) else { return Ok(()) };
        // Another window may have saved an appearance change. Write the slot
        // for the appearance this window will adopt with the committed settings.
        let system_dark = is_dark(window.appearance());
        let saved = crate::settings::Settings::update_committed(|settings| {
            if settings.effective_dark(system_dark) {
                settings.theme_dark = Some(name);
            } else {
                settings.theme_light = Some(name);
            }
        });
        self.system_dark = system_dark;
        self.finish_settings_commit(saved, window, cx)
    }

    pub(super) fn commit_appearance(
        &mut self,
        requested: Option<crate::settings::ColorScheme>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        use crate::settings::{ColorScheme, Settings};
        let system_dark = is_dark(window.appearance());
        let scheme =
            requested.unwrap_or_else(|| ColorScheme::from_appearance(Some(!self.settings.effective_dark(system_dark))));
        let saved = Settings::update_committed(|settings| settings.color_scheme = scheme);
        self.system_dark = system_dark;
        self.finish_settings_commit(saved, window, cx)
    }
}

/// The Settings editor's draft is shared by the windows, not their settings.
pub(crate) struct EditorThemePreview(Option<Theme>);

impl Global for EditorThemePreview {}

impl EditorThemePreview {
    pub(crate) fn get(cx: &App) -> Option<&Theme> {
        cx.try_global::<Self>().and_then(|preview| preview.0.as_ref())
    }
}

/// Keep the generated payload across session updates and newly opened streams.
/// The display copy can follow a preview without changing the server's defaults.
pub(super) struct TerminalDefaults {
    extended_slot_enabled: bool,
    pub(super) args: Value,
}

impl TerminalDefaults {
    pub(super) fn new(theme: &Theme, slot: bool) -> Self {
        Self { extended_slot_enabled: slot, args: theme.terminal_args(slot) }
    }

    fn update(&mut self, theme: &Theme, slot: bool) -> bool {
        let next = Self::new(theme, slot);
        let changed = next.args != self.args;
        *self = next;
        changed
    }
}

fn picker_theme_change(saved: &Theme, picked: Theme) -> Option<String> {
    // Writing an unchanged theme would pin a slot that may be following Ghostty or the default.
    (picked != *saved).then_some(picked.name)
}

fn display_theme<'a>(saved: &'a Theme, picker: Option<&'a Theme>, editor: Option<&'a Theme>) -> &'a Theme {
    editor.or(picker).unwrap_or(saved)
}

/// Sets or clears the Settings editor's live preview without saving it.
pub(crate) fn set_editor_theme_preview(theme: Option<Theme>, cx: &mut App) {
    if theme.as_ref() == EditorThemePreview::get(cx) {
        return;
    }
    cx.set_global(EditorThemePreview(theme));
    refresh_component_theme(cx);
}

#[derive(PartialEq, Eq)]
struct ComponentThemeBase {
    theme: Theme,
    tint: bool,
    effective_dark: bool,
}

impl ComponentThemeBase {
    fn interface(&self, editor: Option<&Theme>, high_contrast: bool) -> Theme {
        editor.unwrap_or(&self.theme).for_interface_with_contrast(self.tint, self.effective_dark, high_contrast)
    }
}

impl Global for ComponentThemeBase {}

/// Keep the raw non-editor theme so clearing the draft restores the current
/// base, even if it or the appearance policy changed under the preview.
pub fn sync_component_theme(theme: &Theme, tint: bool, effective_dark: bool, cx: &mut App) {
    let base = ComponentThemeBase { theme: theme.clone(), tint, effective_dark };
    if cx.try_global::<ComponentThemeBase>() != Some(&base) {
        cx.set_global(base);
        refresh_component_theme(cx);
    }
}

pub(crate) fn refresh_component_theme(cx: &mut App) {
    if let Some(base) = cx.try_global::<ComponentThemeBase>() {
        let interface = base.interface(EditorThemePreview::get(cx), SystemContrast::enabled(cx));
        apply_component_theme(&interface, cx);
    }
}

fn apply_component_theme(theme: &Theme, cx: &mut App) {
    use gpui_kit::component::{Theme as ComponentTheme, ThemeMode};

    if !cx.has_global::<ComponentTheme>() {
        return;
    }
    let mode = if theme.dark { ThemeMode::Dark } else { ThemeMode::Light };
    if ComponentTheme::global(cx).mode != mode {
        ComponentTheme::change(mode, None, cx);
    }
    ComponentTheme::update(cx, |t| {
        t.cursor_blink = gpui_kit::component::input::CursorBlink::default().with_idle_timeout(Duration::from_secs(5));
        t.colors.foreground = color(theme.text);
        t.colors.muted_foreground = color(theme.muted);
        t.colors.caret = color(theme.accent);
        // Text fields select in the accent, as the rest of the chrome
        // highlights. A terminal theme's own selection color is often a
        // shade off its background (Heeler: #2b2c41 on #211f46) and
        // vanishes behind field text.
        t.colors.selection = alpha(theme.accent, if theme.high_contrast { 0.25 } else { 0.35 });
    });
}

pub fn is_dark(a: WindowAppearance) -> bool {
    matches!(a, WindowAppearance::Dark | WindowAppearance::VibrantDark)
}

#[cfg(test)]
mod tests;
