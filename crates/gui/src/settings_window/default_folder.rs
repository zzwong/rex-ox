//! The Default folder picker keeps a draft until the user applies it.

use std::{path::Path, time::Duration};

use gpui_kit::{
    component::input::{IndentInline, OutdentInline, Textarea},
    prelude::*,
    *,
};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
    model::Modal,
};
use crate::{
    a11y::Control,
    folder_io::FolderIo,
    glyphs::Glyph,
    settings::{expand_home_path, parse_new_session_default_folder},
    theme::Theme,
};

pub(super) const DEFAULT_FOLDER_BUTTON: &str = "term-default-folder";
pub(super) const DEFAULT_FOLDER_CAPTION: &str =
    "Applies to new sessions on This Computer. New tabs and splits start in the source pane's folder.";
const HOME: &str = "default-folder-home";
const CANCEL: &str = "default-folder-cancel";
const APPLY: &str = "default-folder-apply";
const MAX_FOLDERS: usize = 64;
const MAX_ENTRIES_TO_SCAN: usize = 4096;
static FOLDER_SCAN: FolderIo = FolderIo::new();

struct Folder {
    name: String,
    path: String,
}

#[derive(Default)]
pub(super) struct Listing {
    folders: Vec<Folder>,
    scroll: ScrollHandle,
    task: Option<Task<()>>,
}

fn list_folders(draft: &str, home: Option<&Path>) -> Vec<Folder> {
    let value = if draft.is_empty() { "~" } else { draft };
    let Some(dir) = expand_home_path(value, home) else { return Vec::new() };
    let display_path = |path: &Path| -> Option<String> {
        let text = if value.starts_with('~')
            && let Some(relative) = home.and_then(|home| path.strip_prefix(home).ok())
        {
            if relative.as_os_str().is_empty() {
                "~".to_owned()
            } else {
                Path::new("~").join(relative).into_os_string().into_string().ok()?
            }
        } else {
            path.to_str()?.to_owned()
        };
        (parse_new_session_default_folder(&text) == Ok(text.as_str())).then_some(text)
    };
    let parent = dir.parent().and_then(display_path).map(|path| Folder { name: "Parent folder".into(), path });
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES_TO_SCAN)
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if name.starts_with('.') {
                return None;
            }
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            Some((name.to_lowercase(), Folder { name, path: display_path(&path)? }))
        })
        .collect();
    entries.sort_unstable_by(|(a_key, a), (b_key, b)| (a_key, &a.name).cmp(&(b_key, &b.name)));
    parent.into_iter().chain(entries.into_iter().take(MAX_FOLDERS).map(|(_, folder)| folder)).collect()
}

fn folder_row(index: usize) -> ElementId {
    ("default-folder-row", index).into()
}

impl SettingsWindow {
    pub(super) fn open_default_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_modal(Modal::DefaultFolder, window, cx);
        self.edit_default_folder(&self.data.new_session_default_folder.clone(), window, cx);
    }

    fn edit_default_folder(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.default_folder_input.update(cx, |input, cx| {
            input.set_value(path, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.list_default_folders(window, cx);
    }

    pub(super) fn sync_default_folder_input(&mut self, previous: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::DefaultFolder)
            && previous != self.data.new_session_default_folder
            && self.default_folder_input.read(cx).value().as_ref() == previous
        {
            // Match the new saved value without moving focus or replacing a local edit.
            self.default_folder_input.update(cx, |input, cx| {
                input.set_value(&self.data.new_session_default_folder, window, cx);
            });
            self.list_default_folders(window, cx);
        }
    }

    pub(super) fn reveal_default_folder_row(&self, window: &Window, cx: &mut Context<Self>) {
        if let Some(index) = (0..self.default_folder_listing.folders.len())
            .find(|&index| self.control_focus(folder_row(index), cx).is_focused(window))
        {
            self.default_folder_listing.scroll.scroll_to_item(index);
            cx.notify();
        }
    }

    pub(super) fn apply_default_folder(&mut self, cx: &mut Context<Self>) {
        if self.modal != Some(Modal::DefaultFolder) {
            return;
        }
        let draft = self.default_folder_input.read(cx).value();
        let Ok(path) = parse_new_session_default_folder(draft.as_ref()) else { return };
        if path != self.data.new_session_default_folder {
            self.data.new_session_default_folder = path.to_owned();
            if !self.save_and_notify(cx) {
                return;
            }
        }
        self.close_modal(cx);
    }

    pub(super) fn list_default_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal != Some(Modal::DefaultFolder) {
            return;
        }
        self.default_folder_listing = Listing::default();
        cx.notify();
        let draft = self.default_folder_input.read(cx).value();
        let Ok(path) = parse_new_session_default_folder(draft.as_ref()) else { return };
        let path = path.to_owned();
        let executor = cx.background_executor().clone();
        // Don't hit the filesystem on each keystroke or apply a listing to a newer draft.
        self.default_folder_listing.task = Some(cx.spawn_in(window, async move |this, cx| {
            executor.timer(Duration::from_millis(150)).await;
            let folders = FOLDER_SCAN
                .read(move || {
                    let home = std::env::home_dir().filter(|home| home.is_absolute());
                    list_folders(&path, home.as_deref())
                })
                .await;
            let Some(folders) = folders else { return };
            let _ = this.update_in(cx, |sw, _, cx| {
                sw.default_folder_listing.folders = folders;
                cx.notify();
            });
        }));
    }

    pub(super) fn render_default_folder(
        &self,
        theme: &Theme,
        decorations: Decorations,
        cx: &Context<Self>,
    ) -> AnyElement {
        let draft = self.default_folder_input.read(cx).value();
        let error = parse_new_session_default_folder(draft.as_ref()).err();
        let folders = &self.default_folder_listing.folders;
        let next = self.control_focus(if folders.is_empty() { HOME.into() } else { folder_row(0) }, cx);
        let scroll = self.default_folder_listing.scroll.clone();
        let reveal_first = !folders.is_empty();
        let previous = self.control_focus(if error.is_none() { APPLY } else { CANCEL }, cx);
        let radius = px(7.0);
        let field = crate::text_field_chrome::field_frame(
            div()
                .id("default-folder-path")
                .w_full()
                // Tab's text actions run before the dialog's raw key handler.
                .capture_action(move |_: &IndentInline, window, cx| {
                    next.focus(window, cx);
                    if reveal_first {
                        scroll.scroll_to_item(0);
                        window.refresh();
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .capture_action(move |_: &OutdentInline, window, cx| {
                    previous.focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .child(
                    Textarea::new(&self.default_folder_input)
                        .bordered(false)
                        .rounded(radius)
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .h(px(32.0))
                        .aria_label("Folder path")
                        .accessibility_id("default-folder-input"),
                ),
            self.default_folder_input.clone(),
            radius,
            theme,
            theme.raised,
            true,
        );
        let track = |button: Control| {
            if !button.enabled() {
                return button;
            }
            let focus = self.control_focus(button.id().expect("dialog button id"), cx);
            button.map_element(|d| self.detail_focus(focus).track(d))
        };
        let listing = div()
            .id("default-folder-entries")
            .max_h(px(124.0))
            .overflow_y_scroll()
            .track_scroll(&self.default_folder_listing.scroll)
            .flex()
            .flex_col()
            .gap(px(3.0))
            .children(folders.iter().enumerate().map(|(index, folder)| {
                let path = folder.path.clone();
                let button = kit::icon_button(
                    folder_row(index),
                    crate::icons::IconName::Folder,
                    &folder.name,
                    ButtonStyle::Neutral,
                    true,
                    theme,
                    cx.listener(move |sw, _, window, cx| sw.edit_default_folder(&path, window, cx)),
                )
                .map_element(|d| d.justify_start().tab_stop(true).flex_shrink_0().whitespace_nowrap().text_ellipsis());
                track(button)
            }));
        let body = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(field)
            .child(crate::kinetic::list(listing, &self.default_folder_listing.scroll))
            .children(error.map(|err| div().text_size(px(11.5)).text_color(kit::error_ink(theme)).child(err)));
        let footer = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(track(kit::dialog_button(
                HOME,
                "Home",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, window, cx| sw.edit_default_folder("~", window, cx)),
            )))
            .child(track(kit::dialog_button(
                CANCEL,
                "Cancel",
                ButtonStyle::Neutral,
                true,
                theme,
                cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
            )))
            .child(track(kit::dialog_button(
                APPLY,
                "Apply",
                ButtonStyle::Primary,
                error.is_none(),
                theme,
                cx.listener(|sw, _, _, cx| sw.apply_default_folder(cx)),
            )));
        kit::modal_sheet(
            "default-folder-sheet",
            decorations,
            0x192718,
            Glyph::Terminal,
            "Default folder",
            Some("Choose a folder on This Computer or enter an absolute path. Use ~ for your home folder, or leave the field empty."),
            &self.modal_focus,
            body.into_any_element(),
            footer.into_any_element(),
            theme,
            &self.icons(theme),
            cx.listener(|sw, _, _, cx| sw.close_modal(cx)),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        settings::Settings,
        settings_window::{Section, open_window},
        workspace::tests::with_test_clipboard_workspace,
    };

    #[::core::prelude::v1::test]
    fn default_folder_picker_lists_folders_but_not_files() {
        let home = tempfile::tempdir().unwrap();
        let projects = home.path().join("Lab Projects");
        std::fs::create_dir(&projects).unwrap();
        std::fs::create_dir(projects.join("Lab Alpha")).unwrap();
        std::fs::write(projects.join("notes.txt"), "Fixture").unwrap();
        let rows = list_folders("~/Lab Projects", Some(home.path()));
        assert_eq!(rows.iter().map(|entry| entry.path.as_str()).collect::<Vec<_>>(), ["~", "~/Lab Projects/Lab Alpha"]);
    }

    #[::core::prelude::v1::test]
    fn default_folder_picker_skips_dot_folders_and_sorts_before_limiting() {
        let home = tempfile::tempdir().unwrap();
        for i in 0..MAX_FOLDERS {
            std::fs::create_dir(home.path().join(format!(".hidden-{i:02}"))).unwrap();
            std::fs::create_dir(home.path().join(format!("Lab {i:02}"))).unwrap();
        }
        std::fs::create_dir(home.path().join("alpha")).unwrap();

        let rows = list_folders("~", Some(home.path()));
        assert_eq!(rows.len(), MAX_FOLDERS + 1);
        assert_eq!(rows[0].name, "Parent folder");
        assert_eq!(rows[1].name, "alpha");
        for (i, folder) in rows[2..].iter().enumerate() {
            assert_eq!(folder.name, format!("Lab {i:02}"));
        }
    }

    #[::core::prelude::v1::test]
    fn default_folder_picker_validates_saves_and_restores_focus() {
        with_test_clipboard_workspace(
            module_path!(),
            "default_folder_picker_validates_saves_and_restores_focus",
            |_, app| {
                let settings = app.update(|cx| {
                    let socket = Settings::settings_path().unwrap().with_file_name("local.sock");
                    let endpoint = format!("unix://{}", socket.display());
                    open_window(
                        Section::Terminal,
                        Settings::default(),
                        None,
                        endpoint.clone(),
                        crate::diagnostics::local(&endpoint, false, true),
                        cx,
                    )
                    .unwrap()
                });
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| {
                            window.activate_window();
                            sw.control_focus(DEFAULT_FOLDER_BUTTON, cx).focus(window, cx);
                        })
                        .unwrap();
                });
                let press = |app: &mut TestApp, key: &'static str| {
                    app.update(|cx| {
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
                            let _ = window.draw(cx);
                        })
                        .unwrap();
                    });
                };
                let set_draft = |app: &mut TestApp, path: &str| {
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                assert_eq!(sw.modal, Some(Modal::DefaultFolder));
                                assert!(sw.default_folder_input.read(cx).focus_handle(cx).is_focused(window));
                                sw.default_folder_input.update(cx, |input, cx| input.set_value(path, window, cx));
                                cx.notify();
                            })
                            .unwrap();
                    });
                };
                let assert_closed = |app: &mut TestApp, expected: &str| {
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                assert!(sw.modal.is_none());
                                assert!(sw.control_focus(DEFAULT_FOLDER_BUTTON, cx).is_focused(window));
                                assert_eq!(sw.data.new_session_default_folder, expected);
                            })
                            .unwrap();
                    });
                    assert_eq!(Settings::load().new_session_default_folder, expected);
                };

                press(app, "enter");
                press(app, "tab");
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| {
                            let first =
                                if sw.default_folder_listing.folders.is_empty() { HOME.into() } else { folder_row(0) };
                            assert!(sw.control_focus(first, cx).is_focused(window));
                        })
                        .unwrap();
                });
                press(app, "shift-tab");
                set_draft(app, "relative/folder");
                press(app, "enter");
                assert!(Settings::load().new_session_default_folder.is_empty());
                let path = "/rex-lab/not-created";
                set_draft(app, path);
                press(app, "escape");
                assert_closed(app, "");

                press(app, "enter");
                set_draft(app, path);
                press(app, "enter");
                assert_closed(app, path);

                press(app, "enter");
                set_draft(app, "");
                press(app, "shift-tab");
                app.update(|cx| {
                    settings
                        .update(cx, |sw, window, cx| assert!(sw.control_focus(APPLY, cx).is_focused(window)))
                        .unwrap();
                });
                press(app, "enter");
                assert_closed(app, "");

                let sync = |app: &mut TestApp, saved: &str, expected_draft: &str| {
                    app.update(|cx| {
                        settings
                            .update(cx, |sw, window, cx| {
                                let next = Settings { new_session_default_folder: saved.into(), ..sw.data.clone() };
                                sw.sync_from_workspace(next, window, cx);
                                assert_eq!(sw.default_folder_input.read(cx).value().as_ref(), expected_draft);
                            })
                            .unwrap();
                    });
                };
                press(app, "enter");
                sync(app, "~/Lab Alpha", "~/Lab Alpha");
                set_draft(app, "~/Lab Beta");
                sync(app, "~/Lab Gamma", "~/Lab Beta");
            },
        );
    }
}
