use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow, kit,
    model::{BlinkSpeed, CustomSchemes, HeaderMode, LinkHandling, TerminalCursorStyle},
};
use crate::{
    contextmenu::{ContextMenu, Entry, MenuKey},
    settings::{
        BoldBright, CharacterSpacingUnit, CursorShader, FontStyle, HighlightAnimation, MinimizedFloatCorner,
        PaneProgress, QuickTerminalDisplay, QuickTerminalPin, RenderBoldItalic, ShellIconTheme, SidebarSwipeMode,
        TabIconColor, TerminalAnchoring, TerminalFontWeight, ToolbarBehavior,
    },
    theme::Theme,
};

pub(super) enum OpenMenu {
    Other(&'static str),
    Options(Box<OptionMenu>),
}

pub(super) struct OptionMenu {
    id: &'static str,
    trigger: FocusHandle,
    focus: FocusHandle,
    rendered: Cell<bool>,
    choices: RefCell<Option<Choices>>,
}

type Pick = dyn Fn(&mut SettingsWindow, usize, &mut Window, &mut Context<SettingsWindow>);

struct Choices {
    menu: ContextMenu<usize>,
    scroll: ScrollHandle,
    pick: Rc<Pick>,
}

fn choice_menu(entries: Vec<Entry<usize>>) -> ContextMenu<usize> {
    let mut menu = ContextMenu::new(entries, None, Point::default());
    menu.selected =
        menu.entries.iter().position(|entry| matches!(entry, Entry::Item(item) if item.checked && item.enabled));
    if menu.selected.is_none() {
        menu.step(1);
    }
    menu
}

impl SettingsWindow {
    pub(super) fn menu_is_open(&self, id: &str) -> bool {
        match self.open_menu.as_ref() {
            Some(OpenMenu::Other(open)) => *open == id,
            Some(OpenMenu::Options(menu)) => menu.id == id,
            None => false,
        }
    }

    fn option_menu(&self) -> Option<&OptionMenu> {
        match self.open_menu.as_ref()? {
            OpenMenu::Options(menu) => Some(menu),
            OpenMenu::Other(_) => None,
        }
    }

    pub(super) fn toggle_option_menu(
        &mut self,
        id: &'static str,
        trigger: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu_is_open(id) {
            self.dismiss_open_menu(window, cx);
        } else {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            self.open_menu = Some(OpenMenu::Options(Box::new(OptionMenu {
                id,
                trigger,
                focus,
                rendered: Cell::new(false),
                choices: RefCell::new(None),
            })));
            self.host_menu = None;
            self.theme_menu = None;
        }
        cx.notify();
    }

    pub(super) fn dismiss_open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.open_menu.take() else { return false };
        if let OpenMenu::Options(menu) = menu
            && menu.focus.is_focused(window)
        {
            menu.trigger.focus(window, cx);
        }
        true
    }

    pub(super) fn begin_option_menu_frame(&self) {
        if let Some(menu) = self.option_menu() {
            menu.rendered.set(false);
        }
    }

    pub(super) fn dismiss_unrendered_option_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.option_menu().filter(|menu| !menu.rendered.get()) else { return };
        // The trigger may be gone too. Only move focus if the menu still owns it.
        if menu.focus.is_focused(window) {
            self.page_heading.focus(window, cx);
        }
        self.open_menu = None;
    }

    pub(super) fn render_option_menu(
        &self,
        id_prefix: &'static str,
        items: &[(&str, bool)],
        theme: &Theme,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let Some(menu) = self.option_menu() else { return div().into_any_element() };
        let entries = kit::popup_entries(items);
        let mut choices = menu.choices.borrow_mut();
        let pick: Rc<Pick> = Rc::new(pick);
        // Keep the cursor only while the displayed rows still have the same meaning.
        if let Some(choices) = choices.as_mut().filter(|choices| choices.menu.entries == entries) {
            choices.pick = pick;
        } else {
            let menu = choice_menu(entries);
            let scroll = ScrollHandle::new();
            if let Some(index) = menu.selected {
                scroll.scroll_to_item(index);
            }
            *choices = Some(Choices { menu, scroll, pick });
        }
        let choices = choices.as_ref().expect("rendered options");
        menu.rendered.set(true);
        let id = menu.id;
        kit::popup_menu(
            id_prefix,
            &choices.menu.entries,
            Some((&menu.focus, choices.menu.selected, &choices.scroll)),
            theme,
            cx.listener(move |sw, interaction, window, cx| {
                if !sw.menu_is_open(id) {
                    return;
                }
                match *interaction {
                    kit::PopupInteraction::Hover(index) => {
                        if sw.option_menu().and_then(|menu| {
                            menu.choices.borrow_mut().as_mut().map(|choices| choices.menu.hover(index))
                        }) == Some(true)
                        {
                            cx.notify();
                        }
                    }
                    kit::PopupInteraction::Pick(index) => sw.pick_option(index, window, cx),
                }
            }),
        )
    }

    fn pick_option(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let pick = self.option_menu().and_then(|menu| {
            let choices = menu.choices.borrow();
            let choices = choices.as_ref()?;
            choices.menu.pick(index).map(|index| (index, choices.pick.clone()))
        });
        if let Some((index, pick)) = pick {
            self.dismiss_open_menu(window, cx);
            pick(self, index, window, cx);
            cx.notify();
        }
    }

    pub(super) fn option_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(menu) = self.option_menu() else { return false };
        let key = event.keystroke.key.as_str();
        let plain = event.keystroke.modifiers == Modifiers::default();
        let result = if key == "tab" || !menu.focus.is_focused(window) {
            MenuKey::Pass
        } else if plain && matches!(key, "space" | "enter") && event.is_held {
            MenuKey::Handled
        } else if plain || key == "shift" {
            menu.choices.borrow_mut().as_mut().map_or(MenuKey::Pass, |choices| {
                let before = choices.menu.selected;
                let result = choices.menu.key(key);
                // Pointer scrolling must not snap back to the old highlight on redraw.
                if before != choices.menu.selected
                    && let Some(index) = choices.menu.selected
                {
                    choices.scroll.scroll_to_item(index);
                }
                result
            })
        } else {
            MenuKey::Pass
        };
        match result {
            MenuKey::Handled => cx.notify(),
            MenuKey::Pick(index) => self.pick_option(index, window, cx),
            MenuKey::Close | MenuKey::Pass => {
                self.dismiss_open_menu(window, cx);
                cx.notify();
            }
        }
        // Tab must continue from the restored trigger in the page's tab order.
        result != MenuKey::Pass
    }
}

pub fn enum_dropdown<T: Copy + PartialEq + EnumLabel + 'static>(
    owner: &SettingsWindow,
    id_prefix: &'static str,
    all: &'static [T],
    current: T,
    theme: &Theme,
    cx: &mut Context<SettingsWindow>,
    apply: fn(&mut SettingsWindow, T),
) -> AnyElement {
    let items: Vec<(&str, bool)> = all.iter().map(|v| (v.label_str(), *v == current)).collect();
    owner.render_option_menu(id_prefix, &items, theme, cx, move |sw, idx, _, cx| {
        if let Some(&chosen) = all.get(idx) {
            apply(sw, chosen);
            sw.save_and_notify(cx);
        }
    })
}

pub trait EnumLabel {
    fn label_str(self) -> &'static str;
}

macro_rules! impl_enum_label {
    ($($t:ty),+ $(,)?) => {
        $(
            impl EnumLabel for $t {
                fn label_str(self) -> &'static str {
                    self.label()
                }
            }
        )+
    };
}

impl_enum_label!(TerminalFontWeight, RenderBoldItalic, CharacterSpacingUnit, BoldBright);
impl_enum_label!(QuickTerminalDisplay, QuickTerminalPin);

impl_enum_label!(
    HeaderMode,
    TerminalCursorStyle,
    CursorShader,
    BlinkSpeed,
    LinkHandling,
    CustomSchemes,
    FontStyle,
    TerminalAnchoring,
    TabIconColor,
    ShellIconTheme,
    ToolbarBehavior,
    SidebarSwipeMode,
    HighlightAnimation,
    PaneProgress,
    MinimizedFloatCorner
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::{ActivityKind, Settings},
        settings_window::{model::Page, open_with},
    };

    #[::core::prelude::v1::test]
    fn quick_host_menu_scrolls_and_reveals_the_keyboard_choice() {
        use crate::settings::{ColorScheme, QuickTerminalHost};
        use crate::settings_window::{
            Section,
            scrollbar_tests::{open, sample, wheel},
            search,
        };
        use serde_json::json;
        crate::workspace::tests::with_test_clipboard_workspace(
            module_path!(),
            "quick_host_menu_scrolls_and_reveals_the_keyboard_choice",
            |_, app| {
                let mut view = open(app, Section::Interface, ColorScheme::Light, 600.0);
                let rows: Vec<_> = (1..=30)
                    .map(|id| {
                        json!({
                            "id":id.to_string(), "name":format!("Lab {id}"), "address":format!("/lab/{id}.sock")
                        })
                    })
                    .collect();
                view.update(|sw, window, cx| {
                    window.activate_window();
                    sw.data.remote_hosts = Settings::parse_json(&json!({"remote_hosts":rows})).remote_hosts;
                    sw.data.quick_terminal_host = QuickTerminalHost::configured(&sw.data.remote_hosts[29]);
                    let hit = search::results("Host", &sw.data.shortcuts, Some(Section::Interface)).remove(0);
                    sw.choose_search_result(&hit, window, cx);
                });
                for _ in 0..4 {
                    sample(app, &view);
                }
                view.update(|sw, window, cx| {
                    let trigger = sw.control_focus("if-quick-host-btn", cx);
                    sw.toggle_option_menu("if-quick-host", trigger, window, cx);
                });
                sample(app, &view);
                let scroll =
                    view.update(|sw, _, _| sw.option_menu().unwrap().choices.borrow().as_ref().unwrap().scroll.clone());
                assert!(scroll.max_offset().y > px(0.));
                let viewport = scroll.bounds();
                assert!(viewport.top() >= px(0.) && viewport.bottom() <= px(600.));
                let visible = |index| {
                    let row = scroll.bounds_for_item(index).unwrap();
                    assert!(
                        row.top() + scroll.offset().y >= viewport.top()
                            && row.bottom() + scroll.offset().y <= viewport.bottom()
                    );
                };
                visible(30);
                let bottom = scroll.offset().y;
                wheel(&mut view, viewport.center(), 4.);
                sample(app, &view);
                assert!(scroll.offset().y > bottom);
                for (key, index) in [("down", 0), ("up", 30)] {
                    view.update(|sw, window, cx| assert!(sw.option_menu_key(&test_key(key), window, cx)));
                    sample(app, &view);
                    visible(index);
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn hidden_dropdowns_close_and_leave_focus_on_the_page() {
        crate::workspace::tests::with_test_clipboard_workspace(
            module_path!(),
            "hidden_dropdowns_close_and_leave_focus_on_the_page",
            |_, app| {
                let cases = [
                    (Page::Panes, "panes-highlight-motion", "panes-highlight-motion-btn"),
                    (Page::NotificationEvent(ActivityKind::Working), "notif-event-sound", "notif-event-sound-btn"),
                ];
                for (page, menu_id, trigger_id) in cases {
                    let mut visible = Settings { highlight_active_pane: true, ..Settings::default() };
                    visible.working_rule.play_sound = true;
                    let mut hidden = visible.clone();
                    hidden.highlight_active_pane = false;
                    hidden.working_rule.play_sound = false;
                    let (settings, path) = app.update(|cx| {
                        let path = Settings::settings_path().unwrap();
                        let local = path.with_file_name("local.sock").to_str().unwrap().to_owned();
                        (
                            open_with(
                                page,
                                false,
                                visible.clone(),
                                None,
                                local.clone(),
                                Default::default(),
                                crate::diagnostics::local(&local, false, true),
                                None,
                                cx,
                            )
                            .unwrap(),
                            path,
                        )
                    });
                    let saved = std::fs::read(&path).ok();
                    let draw = |cx: &mut App| {
                        cx.update_window(settings.into(), |_, window, cx| {
                            let _ = window.draw(cx);
                        })
                        .unwrap();
                    };
                    app.update(draw);
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                let trigger = sw.control_focus(trigger_id, cx);
                                sw.toggle_option_menu(menu_id, trigger, window, cx);
                            })
                            .unwrap()
                    });
                    app.update(draw);
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                let menu = sw.option_menu().unwrap();
                                let checked = menu.choices.borrow().as_ref().unwrap().menu.selected;
                                assert!(sw.option_menu_key(&test_key("down"), window, cx));
                                assert_ne!(
                                    sw.option_menu().unwrap().choices.borrow().as_ref().unwrap().menu.selected,
                                    checked
                                );
                                sw.sync_from_workspace(hidden, window, cx);
                            })
                            .unwrap()
                    });
                    app.update(draw);
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                assert!(!sw.menu_is_open(menu_id), "hidden dropdown left a pending choice");
                                assert!(sw.page_heading.is_focused(window));
                                sw.sync_from_workspace(visible.clone(), window, cx);
                            })
                            .unwrap()
                    });
                    app.update(draw);
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                assert!(!sw.menu_is_open(menu_id));
                                assert!(sw.page_heading.is_focused(window));
                                sw.on_capture_key_down(&test_key("tab"), window, cx);
                                assert!(
                                    window.focused(cx).is_some_and(|focus| focus.tab_stop && focus != sw.page_heading)
                                );
                                assert_eq!(sw.data.highlight_animation, visible.highlight_animation);
                                assert_eq!(sw.data.working_rule.sound, visible.working_rule.sound);
                                assert_eq!(std::fs::read(&path).ok(), saved);
                                window.remove_window();
                            })
                            .unwrap()
                    });
                }
            },
        );
    }

    fn test_key(key: &'static str) -> KeyDownEvent {
        KeyDownEvent { keystroke: Keystroke::parse(key).unwrap(), is_held: false, prefer_character_input: false }
    }

    #[::core::prelude::v1::test]
    fn arrows_skip_disabled_choices_without_moving_the_saved_check() {
        let mut menu = choice_menu(vec![
            Entry::item("Block", 0).checked(true),
            Entry::item("Bar", 1).enabled(false),
            Entry::item("Underline", 2),
        ]);
        assert_eq!(menu.selected, Some(0));
        assert_eq!(menu.key("down"), MenuKey::Handled);
        assert_eq!(menu.selected, Some(2));
        assert!(matches!(&menu.entries[0], Entry::Item(item) if item.checked));
        assert!(!menu.hover(1));
        assert_eq!(menu.pick(1), None);
        assert_eq!(menu.key("space"), MenuKey::Pick(2));
        assert_eq!(menu.key("up"), MenuKey::Handled);
        assert_eq!(menu.selected, Some(0));
        assert_eq!(menu.key("escape"), MenuKey::Close);
    }

    #[::core::prelude::v1::test]
    fn opening_skips_a_disabled_saved_choice_and_handles_no_live_choices() {
        let disabled = Entry::item("Bar", 0).checked(true).enabled(false);
        let mut menu = choice_menu(vec![disabled.clone(), Entry::item("Block", 1)]);
        assert_eq!(menu.selected, Some(1));
        assert_eq!(menu.key("enter"), MenuKey::Pick(1));
        let mut menu = choice_menu(vec![disabled]);
        assert_eq!(menu.selected, None);
        assert_eq!(menu.key("enter"), MenuKey::Handled);
    }
}
