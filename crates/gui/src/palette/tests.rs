//! Palette regressions exercise filtering, rendering decisions, and Workspace actions.
//! The directory tests also use this module's browser fixtures.

use std::time::Duration;

use rex_core::server::permission_endpoint;

use super::{
    model::{grouped, list_lines, rank_items, step_selection},
    *,
};
use crate::{
    commands::commands,
    dirs::{PathKind, RecentPath},
    fuzzy, switcher,
    workspace::PathBrowserConnection,
};

impl Workspace {
    pub(crate) fn assert_quick_palette(&mut self) {
        for mode in [Mode::Sessions, Mode::Anything, Mode::MoveToTab("left".into()), Mode::AddHost] {
            assert!(self.page(&mode, None).is_none());
        }
        let (items, _, _) = self.page(&Mode::Commands, None).unwrap();
        assert!(items.iter().any(|row| row.action == Action::Run(Command::SplitRight)));
        for row in items {
            assert!(matches!(&row.action, Action::Run(cmd) if self.allows_quick_command(cmd)), "{}", row.title);
            assert!(!matches!(row.title.as_str(), "New Tab" | "Move Pane to New Tab" | "Change Session…"));
        }
    }
}

#[::core::prelude::v1::test]
fn close_other_commands_open_no_question_step_in_the_palette() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "close_other_commands_open_no_question_step_in_the_palette",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.list_for(&Command::CloseOtherTabs).is_none());
                    assert!(ws.list_for(&Command::CloseOtherPanes).is_none());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_queued_tab_layout_row_keeps_its_named_orientation() {
    use crate::settings::ToolbarLayout::{Left, Right};

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_queued_tab_layout_row_keeps_its_named_orientation",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    let p = ws.palette.as_mut().unwrap();
                    p.selected =
                        p.shown.iter().position(|(i, _)| p.items[*i].title == "Switch to Vertical Tabs").unwrap();
                    ws.palette_accept(window, cx);
                    let saved = Settings::update_committed(|s| s.toolbar_layout = Right).unwrap();
                    ws.apply_settings_from_window(saved, window, cx);
                    ws.run_pending(window, cx);
                    assert_eq!(ws.settings.toolbar_layout, Left);
                    assert_eq!(Settings::read_committed().unwrap().toolbar_layout, Left);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn plain_search_finds_command_with_ellipsis() {
    let items = commands(&crate::keybind::Keymap::default(), &Settings::default());
    let shown = rank_items("Find", &items, items.len());
    assert_eq!(items[shown[0].0].title, "Find…");
}

#[::core::prelude::v1::test]
fn anything_refresh_during_cancelled_composition_keeps_the_enter_target() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "anything_refresh_during_cancelled_composition_keeps_the_enter_target",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let view = |first| {
                        json!({"windows":[
                            {"window_id":"a", "label": first},
                            {"window_id":"b", "label":"Build B"}
                        ]})
                    };
                    ws.on_view(view("Build A"));
                    let target = Action::Go(ws.shown_id().to_owned(), crate::anything::Aim::Tab("b".into()));
                    ws.open_palette(Mode::Anything, window, cx);
                    let p = ws.palette.as_mut().unwrap();
                    p.input.update(cx, |i, cx| i.set_value("buil", window, cx));
                    p.refilter(cx);
                    assert_eq!(p.shown.len(), 2);
                    p.move_selection(1);
                    assert_eq!(p.chosen(), Some(target.clone()));
                    p.input.update(cx, |i, cx| i.replace_and_mark_text_in_range(None, "d", None, window, cx));
                    assert_eq!(p.query(cx), "build");
                    ws.on_view(view("Build C"));
                    ws.palette.as_mut().unwrap().stale = true;
                    ws.refresh_anything_items(cx);
                    let p = ws.palette.as_mut().unwrap();
                    assert_eq!(p.item_at(0).unwrap().title, "Build C");
                    assert_eq!(p.chosen(), Some(target.clone()));
                    p.input.update(cx, |i, cx| {
                        i.replace_and_mark_text_in_range(None, "", None, window, cx);
                        i.unmark_text(window, cx);
                    });
                    assert_eq!(p.query(cx), "buil");
                    ws.palette_enter(false, window, cx);
                    assert!(matches!(ws.pending_action.take(), Some(PendingAction::Run(action)) if action == target));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn font_style_refresh_keeps_builtin_aliases_but_not_other_faces() {
    use crate::setting_actions::FONT_STYLE_ACTION;
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "font_style_refresh_keeps_builtin_aliases_but_not_other_faces",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let row = |title, value| {
                        Item::new(title, Action::Run(Command::Setting(FONT_STYLE_ACTION, Some(json!(value)))))
                    };
                    ws.open_palette(Mode::Setting(FONT_STYLE_ACTION), window, cx);
                    let p = ws.palette.as_mut().unwrap();
                    let fallback = row("Regular", "regular");
                    p.replace_items(vec![fallback.clone()], cx);
                    assert!(p.select_action(&fallback.action));
                    let regular = row("Regular", "Regular");
                    let light = row("Light", "Light");
                    p.replace_items(vec![light.clone(), regular.clone()], cx);
                    assert_eq!(p.chosen(), Some(regular.action));
                    assert!(p.select_action(&light.action));
                    p.replace_items(vec![row("Medium", "Medium")], cx);
                    assert_eq!(p.chosen(), None);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_stale_transfer_row_cannot_accept_another_action() {
    use crate::workspace::file_transfer::{Choice, Direction, Page};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_stale_transfer_row_cannot_accept_another_action",
        |workspace, cx| {
            workspace
                .update(cx, |_ws, window, cx| {
                    let mode = Mode::Transfer(Page::Running { id: 1, direction: Direction::Upload, finishing: false });
                    let abandon = Item::new("Abandon", Action::Transfer(Choice::AbandonChooser));
                    let mut p =
                        Palette::new(mode, vec![abandon], usize::MAX, "".into(), size(px(900.), px(700.)), window, cx);
                    let rendered = RenderedRow::new(&p, "".into(), 0, &p.items[0]);
                    assert!(p.matches_rendered_row(&rendered, cx));
                    p.items[0].action = Action::Transfer(Choice::Start);
                    assert!(!p.matches_rendered_row(&rendered, cx));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn a_stale_command_row_cannot_accept_paste_at_the_same_filtered_position() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "a_stale_command_row_cannot_accept_paste_at_the_same_filtered_position",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    let p = ws.palette.as_mut().unwrap();
                    p.input.update(cx, |input, cx| input.set_value("Copy from Pane", window, cx));
                    p.refilter(cx);
                    assert_eq!(p.item_at(0).unwrap().action, Action::Run(Command::Copy));
                    let copy = RenderedRow::new(p, p.input.read(cx).value(), 0, p.item_at(0).unwrap());

                    p.input.update(cx, |input, cx| input.set_value("Paste into Pane", window, cx));
                    assert!(!p.matches_rendered_row(&copy, cx), "the field changed even before refiltering");
                    p.refilter(cx);
                    assert_eq!(p.item_at(0).unwrap().action, Action::Run(Command::Paste));
                    let paste = RenderedRow::new(p, p.input.read(cx).value(), 0, p.item_at(0).unwrap());
                    // Even if the query matches, a reload can replace the action at an index.
                    let replaced = RenderedRow { query: paste.query.clone(), ..copy };
                    ws.accept_rendered_palette_row(&replaced, window, cx);
                    assert!(ws.pending_action.is_none());

                    ws.dismiss_palette(window, cx);
                    ws.open_palette(Mode::Commands, window, cx);
                    let p = ws.palette.as_mut().unwrap();
                    p.input.update(cx, |input, cx| input.set_value("Paste into Pane", window, cx));
                    p.refilter(cx);
                    ws.accept_rendered_palette_row(&paste, window, cx);
                    assert!(ws.pending_action.is_none(), "the old input no longer belongs to the palette");

                    let p = ws.palette.as_ref().unwrap();
                    let current = RenderedRow::new(p, p.input.read(cx).value(), 0, p.item_at(0).unwrap());
                    ws.accept_rendered_palette_row(&current, window, cx);
                    assert!(ws.palette.is_none(), "the accepted Paste closes the palette");
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn releasing_over_paste_after_leaving_insert_path_sends_nothing() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace_using};
    use futures::StreamExt;
    use std::time::Duration;

    with_test_workspace_using(
        module_path!(),
        "releasing_over_paste_after_leaving_insert_path_sends_nothing",
        true,
        |workspace, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![
                    gpui_kit::Image { format: ImageFormat::Png, bytes: b"\x89PNG\r\n\x1a\nfixture".to_vec(), id: 0 }
                        .into(),
                ],
            });
            let (rt, mut peer) = workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    let peer = install_test_terminal_peer(ws);
                    assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                    let p = ws.palette.as_mut().unwrap();
                    p.input.update(cx, |input, cx| input.set_value("paste", window, cx));
                    p.refilter(cx);
                    assert_eq!(p.item_at(0).unwrap().action, Action::Run(Command::Paste));
                    let source = p.shown[0].0;

                    // The mock listing puts a file at the same source index as Paste.
                    p.push(Mode::Dirs(Purpose::Insert), vec![], usize::MAX, "Insert Path".into(), window, cx);
                    let file = format!("fixture-{source:03}");
                    p.browse = Some(Browse {
                        identity: Arc::new(()),
                        request: 0,
                        purpose: Purpose::Insert,
                        block: "b1".into(),
                        start: String::new(),
                        home: String::new(),
                        asked: None,
                        narrowed: None,
                        host: None,
                        session: "fixture".into(),
                        connection: PathBrowserConnection { generation: 1, incarnation: 1, quick_tab: None },
                        bound: None,
                        picked: Default::default(),
                        listing: Some(dirs::Listing {
                            query: dirs::ListQuery::new("", ""),
                            path: "/fixture".into(),
                            home: String::new(),
                            status: "ok".into(),
                            truncated: false,
                            entries: (0..=source)
                                .map(|n| dirs::Entry { name: format!("fixture-{n:03}"), file: true })
                                .collect(),
                        }),
                    });
                    p.input.update(cx, |input, cx| input.set_value(file.clone(), window, cx));
                    p.refilter(cx);
                    assert_eq!(p.shown[0].0, source);
                    assert_eq!(
                        p.item_at(0).unwrap().action,
                        Action::Dir(Step::Insert(RecentPath {
                            path: format!("/fixture/{file}"),
                            kind: PathKind::File
                        }))
                    );
                    peer
                })
                .unwrap();

            cx.update_window(workspace.into(), |view, window, cx| {
                window.draw(cx).clear(cx);
                let viewport = crate::chrome::frame_viewport(window);
                // Each page has one heading above its first row.
                let y =
                    layout::card_top_for(viewport.height.as_f32()) + 1.0 + CARD_PAD + FIELD_H + FIELD_GAP + SECTION_H;
                let position = point(viewport.width / 2.0, px(y + ROW_H / 2.0));
                let down = PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                });
                let up = PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                });
                window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }), cx);
                window.dispatch_event(down.clone(), cx);
                window.dispatch_event(
                    PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke::parse("escape").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                let view = view.downcast::<Workspace>().ok().unwrap();
                assert_eq!(view.read(cx).palette.as_ref().unwrap().mode, Mode::Commands);
                window.draw(cx).clear(cx);
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(up.clone(), cx);
                window.draw(cx).clear(cx);
                rt.block_on(async {
                    let frame = tokio::time::timeout(Duration::from_millis(100), peer.next()).await;
                    assert!(frame.is_err(), "release after Escape sent a request: {frame:?}");
                });

                // A fresh click at the same point must still reach Paste.
                window.dispatch_event(down, cx);
                window.dispatch_event(up, cx);
                window.draw(cx).clear(cx);
            })
            .unwrap();
            let request = rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), peer.next()).await });
            let request: Value =
                serde_json::from_str(&request.unwrap().unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(request["method"], "com.superlogical.terminal.upload_begin");
        },
    );
}

pub(super) fn open_fixture_browser(
    ws: &mut Workspace,
    purpose: Purpose,
    title: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    // Seed a loaded browser so the only process request is a Go confirmation.
    let mode = Mode::Dirs(purpose);
    let (items, typed_only, placeholder) = ws.page(&mode, None).unwrap();
    let viewport = crate::chrome::frame_viewport(window);
    let mut p = Palette::new(mode, items, typed_only, placeholder, viewport, window, cx);
    p.settings = ws.settings.clone();
    let session = ws.shown_id().to_owned();
    let host = permission_endpoint(ws.endpoint());
    if ws.settings.recent_paths {
        RecentPaths::use_host(cx, host.as_deref());
    }
    let connection = ws.path_browser_connection(&session, "b1").unwrap();
    p.browse = Some(Browse {
        identity: Arc::new(()),
        request: 0,
        purpose,
        block: "b1".into(),
        start: "~/".into(),
        home: String::new(),
        listing: None,
        narrowed: None,
        asked: None,
        host,
        session,
        connection,
        bound: None,
        picked: Default::default(),
    });
    show_fixture_listing(&mut p, title, cx);
    ws.palette = Some(p);
}

pub(super) fn show_fixture_listing(p: &mut Palette, title: &str, cx: &mut Context<Workspace>) {
    let b = p.browse.as_mut().unwrap();
    b.start = "~/".into();
    b.show_listing(dirs::parse_listing(
        dirs::ListQuery::new("~/", ""),
        &json!({
            "path": "/fixture", "home": "/fixture", "status": "ok", "entries": [
                {"name": "review's notes.txt", "file": true}, {"name": "src"},
                {"name": "bad\nname.txt", "file": true},
            ],
        }),
    ));
    p.refilter(cx);
    p.selected = p.shown.iter().position(|(i, _)| p.items[*i].title == title).unwrap();
}

pub(super) fn install_fixture_term(ws: &mut Workspace) {
    use ghostty_vt::{Terminal, terminal::Options};
    let terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
    crate::workspace::tests::install_test_mirror(ws, "b1", rex_core::pane::Pane::for_terminal(terminal).unwrap());
}

#[::core::prelude::v1::test]
fn key_hints_are_spelled_one_way_in_rows_tooltips_and_menus() {
    let keys = crate::keybind::Keymap::default();
    let items = commands(&keys, &crate::settings::Settings::default());
    let row = items.iter().find(|i| i.action == Action::Run(Command::NewTab)).expect("New Tab row");
    assert_eq!(row.keys.as_deref(), Some("Ctrl+Shift+T"));
    // The tooltip for the same action says the same thing.
    let tip = crate::chrome::tip_text("New Tab", &Command::NewTab, &keys);
    assert_eq!(tip.1.as_deref(), Some("Ctrl+Shift+T"));
    // So does a menu row.
    let menu = crate::toolbar_menu::menu(&keys);
    let mut hints: Vec<(String, Option<String>)> = Vec::new();
    for entry in &menu {
        if let crate::contextmenu::Entry::Item(i) = entry {
            hints.push((i.label.to_string(), i.hint.clone()));
        }
    }
    assert_eq!(
        hints.iter().find(|(label, _)| label == "New Tab").and_then(|(_, hint)| hint.clone()),
        Some("Ctrl+Shift+T".to_owned())
    );
}

#[::core::prelude::v1::test]
fn a_choice_step_with_a_query_selects_its_first_row() {
    use crate::setting_actions::find;

    // A choice ranks its rows best first, so typing "bar" leaves Bar at
    // the top rather than at the bottom as a number's typed row is.
    let style = find("client.setting.terminal.cursor.style").unwrap();
    let items = style.values(&crate::settings::Settings::default());
    let shown = fuzzy::rank("bar", items.iter().map(|i| i.title.as_str()));
    assert_eq!(items[shown[0].0].title, "Bar", "the best match ranks first");
    let typed = style.typed("bar");
    assert!(typed.is_none(), "a choice is filtered, not rebuilt around what is typed");
    assert_eq!(step_selection(&items, shown.len(), "bar", typed.is_some()), 0);

    // A number lists what is typed last, below its presets, and Enter
    // runs that row.
    let size = find("client.setting.terminal.typography.size").unwrap();
    let items = size.typed("16").unwrap();
    assert_eq!(step_selection(&items, items.len(), "16", true), items.len() - 1);
}

#[::core::prelude::v1::test]
fn terminal_font_sections_stay_in_order_while_filtering() {
    let name = "client.setting.terminal.typography.font";
    let mode = Mode::Setting(name);
    let decl = crate::setting_actions::find(name).unwrap();
    let mono = ["Atlas Nova Mono", "Nova Mono"].map(str::to_owned);
    let all = ["Cobalt Serif", "Studio Nova", "Nova Sans"].map(str::to_owned);
    let values = crate::settings_window::model::font_choice_values(&mono, &all);
    let items = decl.choice_rows(values, "Cobalt Serif", Some(&mono));
    assert!(items.iter().all(|item| item.detail.is_none()));

    let titles = |query: &str| {
        let mut shown = rank_items(query, &items, items.len());
        let lines = list_lines(&mode, &items, &mut shown, !query.trim().is_empty());
        lines
            .into_iter()
            .map(|line| match line {
                Line::Heading(title) => format!("# {title}"),
                Line::Row(n) => items[shown[n].0].title.clone(),
                Line::Picker(_) | Line::DisabledHost(_) => unreachable!("not a setting row"),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        titles(""),
        [
            "# Monospaced Fonts",
            "Atlas Nova Mono",
            "Nova Mono",
            "# Other Fonts",
            "Cobalt Serif",
            "Studio Nova",
            "Nova Sans"
        ]
    );
    assert_eq!(
        titles("nova"),
        ["# Monospaced Fonts", "Nova Mono", "Atlas Nova Mono", "# Other Fonts", "Nova Sans", "Studio Nova"]
    );
    assert_eq!(titles("cobalt"), ["# Other Fonts", "Cobalt Serif"]);
    assert!(titles("zzzz").is_empty());
}

#[::core::prelude::v1::test]
fn a_picker_queued_before_dismissal_cannot_run_as_a_cycle() {
    let rows = commands(&crate::keybind::Keymap::default(), &Settings::default());
    let change = rows.into_iter().find(|row| row.title == "Change Toolbar Behavior").unwrap();
    // Once the palette is gone, dispatch ignores OpenStep but runs Run.
    assert_eq!(
        change.action.for_dispatch(),
        Action::OpenStep(Mode::Setting("client.setting.interface.toolbar.auto_hide_toolbar"))
    );
}

#[::core::prelude::v1::test]
fn session_rename_offers_an_explicit_generated_name_reset() {
    use crate::workspace::{
        Msg,
        tests::{install_test_terminal_peer_with_short_reply_deadline, with_test_workspace},
    };
    use std::time::Duration;

    with_test_workspace(module_path!(), "session_rename_offers_an_explicit_generated_name_reset", |workspace, cx| {
        let (rt, mut peer, mut notices) = workspace
            .update(cx, |ws, window, cx| {
                let session = Target::Session("other".into());
                ws.open_palette(Mode::Rename(session.clone()), window, cx);
                assert!(ws.palette.as_ref().unwrap().items.is_empty(), "no reset without a qualified connection");
                let (rt, peer) = install_test_terminal_peer_with_short_reply_deadline(ws);
                ws.on_view(json!({"label": "Current session"}));
                ws.sessions
                    .entries
                    .push(session::SessionEntry { id: "other".into(), label: "Project nickname".into() });
                let (tx, notices) = tokio::sync::mpsc::unbounded_channel();
                ws.msg_tx = tx;
                ws.sync_rename_step(cx);
                let p = ws.palette.as_mut().unwrap();
                assert_eq!(p.items.len(), 1);
                assert_eq!(p.items[0].title, "Restore Generated Name");
                p.input.update(cx, |i, cx| i.set_value("Build log", window, cx));
                p.refilter(cx);
                assert_eq!(p.chosen(), Some(Action::Rename(session, "Build log".into())));
                assert_eq!(p.items[1].title, "Restore Generated Name");
                p.input.update(cx, |i, cx| i.set_value("  ", window, cx));
                p.refilter(cx);
                ws.palette_enter(false, window, cx);
                assert!(ws.pending_action.is_none(), "Enter on empty input must not reset");
                ws.palette.as_mut().unwrap().move_selection(1);
                ws.palette_accept(window, cx);
                ws.run_pending(window, cx);
                (rt, peer, notices)
            })
            .unwrap();
        rt.block_on(async {
            let call = tokio::time::timeout(Duration::from_secs(3), rename_request(&mut peer)).await.unwrap();
            assert_eq!(call["method"], "session.set_label");
            assert_eq!(call["payload"], json!({"session_id": "other", "label": ""}));
        });
        workspace
            .update(cx, |ws, _, _| {
                assert_eq!(ws.session_label(), "Current session");
                assert_eq!(ws.session_name("other"), "Project nickname", "no guessed label while waiting");
                assert!(ws.renamed.is_none());
            })
            .unwrap();
        rt.block_on(async {
            // Keep the connection live, but never answer the reset.
            let notice = tokio::time::timeout(Duration::from_secs(3), notices.recv()).await.unwrap();
            assert!(matches!(notice, Some(Msg::Status(message)) if message.contains("didn’t confirm")));
            assert!(tokio::time::timeout(Duration::from_millis(100), rename_request(&mut peer)).await.is_err());
        });
    });
}

#[::core::prelude::v1::test]
fn pending_switch_keeps_the_shown_tab_label_and_rename_target() {
    use crate::{
        attachments::Attachments,
        workspace::tests::{install_test_terminal_peer, with_test_workspace},
    };

    with_test_workspace(module_path!(), "pending_switch_keeps_the_shown_tab_label_and_rename_target", |ws, cx| {
        let (rt, mut peer) = ws
            .update(cx, |ws, _, _| {
                let peer = install_test_terminal_peer(ws);
                ws.on_view(json!({
                    "label": "Shown session",
                    "active_window_id": "w1",
                    "windows": [{"window_id": "w1", "label": "Shown tab"}],
                }));
                ws.sessions.entries = vec![
                    session::SessionEntry { id: "fixture".into(), label: "Shown session".into() },
                    session::SessionEntry { id: "destination".into(), label: "Pending destination".into() },
                ];
                let ctl = ws.installed_control().unwrap();
                ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), "fixture".into()));
                ws.switch_to("destination".into());
                peer
            })
            .unwrap();
        rt.block_on(async {
            let attach = tokio::time::timeout(Duration::from_secs(3), rename_request(&mut peer)).await.unwrap();
            assert_eq!(attach["method"], "session.attach");
            assert_eq!(attach["payload"]["session_id"], "destination");
            // Don't answer the attach: the source is still shown when Rename Session runs.
        });
        ws.update(cx, |ws, window, cx| {
            assert!(ws.is_switching());
            let tab = rows::anything(ws).into_iter().find(|row| row.action == Action::Tab("w1".into())).unwrap();
            assert_eq!(tab.title, "Shown tab");
            assert_eq!(tab.detail.as_deref(), Some("Tab 1 in Shown session"));
            let sessions = rows::sessions(ws);
            assert!(matches!(sessions[0].glyph, Glyph::Icon(IconName::Check)));
            assert!(matches!(sessions[1].glyph, Glyph::None));
            let Some(Mode::Rename(target)) = ws.list_for(&Command::RenameSession) else {
                panic!("Rename Session should open a rename step");
            };
            assert_eq!(target, Target::Session("fixture".into()));
            open_rename_for_test(ws, target, window, cx);
            let p = ws.palette.as_mut().unwrap();
            p.input.update(cx, |i, cx| i.set_value("New name", window, cx));
            p.refilter(cx);
            ws.palette_enter(false, window, cx);
            ws.run_pending(window, cx);
            assert_eq!(ws.session_label(), "Shown session");
            assert_eq!(ws.session_name("destination"), "Pending destination");
        })
        .unwrap();
        rt.block_on(async {
            let rename = tokio::time::timeout(Duration::from_secs(3), rename_request(&mut peer)).await.unwrap();
            assert_eq!(rename["method"], "session.set_label");
            assert_eq!(rename["payload"], json!({"session_id": "fixture", "label": "New name"}));
            if let Ok(extra) = tokio::time::timeout(Duration::from_millis(100), rename_request(&mut peer)).await {
                panic!("extra request while attach is held: {extra}");
            }
        });
    });
}

#[::core::prelude::v1::test]
fn generated_name_reset_cannot_cross_connections() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    use std::time::Duration;

    with_test_workspace(module_path!(), "generated_name_reset_cannot_cross_connections", |workspace, cx| {
        let (old, new) = workspace
            .update(cx, |ws, window, cx| {
                let old = install_test_terminal_peer(ws);
                let id = ws.shown_id().to_owned();
                ws.sessions.entries.push(session::SessionEntry { id: id.clone(), label: "Named session".into() });
                open_rename_for_test(ws, Target::Session(id), window, cx);
                ws.palette.as_mut().unwrap().move_selection(1);
                ws.palette_accept(window, cx);
                assert!(matches!(ws.pending_action, Some(PendingAction::Run(Action::RestoreSessionName(..)))));

                let new = install_test_terminal_peer(ws);
                ws.run_pending(window, cx);
                assert_eq!(ws.sessions.entries[0].label, "Named session");
                (old, new)
            })
            .unwrap();
        let (rt, mut peer) = new;
        rt.block_on(async {
            assert!(tokio::time::timeout(Duration::from_millis(100), rename_request(&mut peer)).await.is_err());
        });
        drop(old);
    });
}

async fn rename_request(peer: &mut crate::workspace::tests::TestPeer) -> serde_json::Value {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    loop {
        match peer.next().await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(bytes) => peer.send(Message::Pong(bytes)).await.unwrap(),
            Message::Pong(_) => {}
            other => panic!("expected a request, got {other:?}"),
        }
    }
}

#[::core::prelude::v1::test]
fn session_rename_cancels_or_keeps_its_exact_target() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    use std::time::Duration;

    with_test_workspace(module_path!(), "session_rename_cancels_or_keeps_its_exact_target", |workspace, cx| {
        let target = Target::Session("other".into());
        let (rt, mut peer, inline) = workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(Mode::Rename(target.clone()), window, cx);
                let (rt, peer) = install_test_terminal_peer(ws);
                ws.sessions.entries.push(session::SessionEntry { id: "other".into(), label: "Original".into() });
                ws.sync_rename_step(cx);
                ws.palette.as_mut().unwrap().move_selection(1);
                assert!(ws.palette_role("escape", false, window, cx));
                assert!(ws.palette.is_none() && ws.pending_action.is_none());

                // The row is chosen before the server reports that the session is gone.
                open_rename_for_test(ws, target.clone(), window, cx);
                ws.palette.as_mut().unwrap().move_selection(1);
                ws.palette_accept(window, cx);
                ws.sessions.entries.clear();
                ws.run_pending(window, cx);
                assert!(ws.renamed.is_none());

                ws.sessions.entries.push(session::SessionEntry { id: "other".into(), label: "Original".into() });
                ws.start_rename(target.clone(), window, cx);
                let input = ws.rename.as_ref().unwrap().input.clone();
                input.update(cx, |i, cx| i.set_value("", window, cx));
                (rt, peer, input)
            })
            .unwrap();
        inline.update(cx, |_, cx| cx.emit(InputEvent::Blur));
        workspace
            .update(cx, |ws, window, cx| {
                assert!(ws.rename.is_none(), "blur should leave inline editing");
                assert!(ws.renamed.is_none());
                open_rename_for_test(ws, target, window, cx);
                let p = ws.palette.as_mut().unwrap();
                p.input.update(cx, |i, cx| i.set_value("New name", window, cx));
                p.refilter(cx);
                ws.palette_enter(false, window, cx);
                ws.run_pending(window, cx);
            })
            .unwrap();
        rt.block_on(async {
            let call = tokio::time::timeout(Duration::from_secs(3), rename_request(&mut peer)).await.unwrap();
            assert_eq!(call["method"], "session.set_label");
            assert_eq!(call["payload"], json!({"session_id": "other", "label": "New name"}));
            assert!(tokio::time::timeout(Duration::from_millis(100), rename_request(&mut peer)).await.is_err());
        });
    });
}

fn open_rename_for_test(ws: &mut Workspace, target: Target, window: &mut Window, cx: &mut Context<Workspace>) {
    let viewport = crate::chrome::frame_viewport(window);
    ws.palette = Some(Palette::new(Mode::Rename(target), vec![], usize::MAX, "".into(), viewport, window, cx));
    ws.sync_rename_step(cx);
}

#[::core::prelude::v1::test]
fn pane_rename_replaces_the_title_or_restores_the_default() {
    let pane = Target::Pane("pane".into());
    let rows = rename_rows(&pane, "", None);
    assert_eq!(rows[0].title, "Restore Default Title");
    assert_eq!(rows[0].action, Action::Rename(pane.clone(), String::new()));
    let rows = rename_rows(&pane, "Build log", None);
    assert_eq!(rows[0].action, Action::Rename(pane.clone(), "Build log".into()));
    assert_eq!(rows[1].action, Action::Rename(pane, String::new()));
}

#[::core::prelude::v1::test]
fn session_step_lists_hosts_filters_and_offers_creation_only_without_a_match() {
    use switcher::{HostSnapshot, HostState, build_entries};

    let local = [session::SessionEntry { id: "local".into(), label: "Editor".into() }];
    let remote = [session::SessionEntry { id: "remote".into(), label: "Build".into() }];
    let snapshot = |name: &str, is_local, sessions| HostSnapshot {
        canonical: name.into(),
        address: name.into(),
        name: name.into(),
        icon: IconName::Globe,
        is_current: is_local,
        is_local,
        disconnected: false,
        settings_index: None,
        current_session: is_local.then_some("local"),
        state: HostState::Loaded { sessions, refreshing: false },
    };
    let mut hosts = [snapshot("This Computer", true, &local), snapshot("Sandbox", false, &remote)];
    let step = |query| SessionStep::rows(build_entries(&hosts, query), query);
    let root = step("");
    assert!(matches!(&root.entries[0], PickerEntry::HostHeader { host_name, .. } if host_name == "This Computer"));
    assert!(matches!(&root.entries[2], PickerEntry::HostHeader { host_name, .. } if host_name == "Sandbox"));
    assert_eq!(root.selection(None), Some(1));
    let remote_key = root.entries[3].selection_key().unwrap();
    assert_eq!(root.selection(Some(&remote_key)), Some(3));
    let filtered = step("Build");
    assert_eq!(filtered.entries[filtered.selection(None).unwrap()].selection_key().as_ref(), Some(&remote_key));
    assert!(!filtered.entries.iter().any(|e| matches!(e, PickerEntry::Create { .. })));
    assert_eq!(
        filtered.new_session_shortcut_target(false),
        Some(SelectionKey::NewSession { host_canonical: "This Computer".into() })
    );
    assert_eq!(filtered.new_session_shortcut_target(true), None);
    let unmatched = step("Research");
    assert_eq!(unmatched.selection(Some(&remote_key)), None);
    let named_key = unmatched.entries[0].selection_key().unwrap();
    assert!(matches!(&named_key, SelectionKey::Create { query, .. } if query == "Research"));
    assert_eq!(step("Elsewhere").selection(Some(&named_key)), None);
    assert_eq!(step("").selection(Some(&named_key)), None);
    assert!(
        matches!(&unmatched.entries[unmatched.selection(None).unwrap()], PickerEntry::NewSession { query: Some(query), .. } if query == "Research")
    );
    assert_eq!(unmatched.new_session_shortcut_target(false), Some(named_key));

    hosts[0].state = HostState::Disconnected("Offline");
    let remote_only = SessionStep::rows(build_entries(&hosts, "Sandbox: work"), "Sandbox: work");
    assert!(remote_only.entries.iter().any(|e| matches!(e, PickerEntry::NewSession { is_current_host: false, .. })));
    assert_eq!(remote_only.new_session_shortcut_target(false), None);
}

#[::core::prelude::v1::test]
fn session_step_keeps_a_qualified_create_below_a_literal_match() {
    use switcher::{HostSnapshot, HostState, build_entries};

    let local = [
        session::SessionEntry { id: "local".into(), label: "api".into() },
        session::SessionEntry { id: "literal".into(), label: "Studio: deploy".into() },
    ];
    let snapshot = |name: &str, is_local, sessions| HostSnapshot {
        canonical: name.into(),
        address: name.into(),
        name: name.into(),
        icon: IconName::Globe,
        is_current: is_local,
        is_local,
        disconnected: false,
        settings_index: None,
        current_session: is_local.then_some("local"),
        state: HostState::Loaded { sessions, refreshing: false },
    };
    let hosts = [snapshot("This Computer", true, &local), snapshot("Studio", false, &[])];
    let query = "Studio: deploy";
    let step = SessionStep::rows(build_entries(&hosts, query), query);
    let literal = step.selection(None).unwrap();
    assert!(matches!(&step.entries[literal], PickerEntry::Session { id, .. } if id == "literal"));
    let create = step
        .entries
        .iter()
        .position(
            |e| matches!(e, PickerEntry::Create { host_name, query, .. } if host_name == "Studio" && query == "deploy"),
        )
        .expect("the named create on Studio stays listed");
    assert!(create > literal);
    assert_eq!(
        step.chosen(create),
        Some(Action::PickSession(SelectionKey::Create { host_canonical: "Studio".into(), query: "deploy".into() }))
    );
}

#[::core::prelude::v1::test]
fn session_step_consumes_new_session_without_a_footer_even_on_repeat() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "session_step_consumes_new_session_without_a_footer_even_on_repeat",
        |workspace, cx| {
            // Ctrl+N also navigates the list; use a chord that would otherwise propagate.
            let keystroke = Keystroke::parse("ctrl-alt-shift-j").unwrap();
            let chord = crate::keybind::Chord::from_keystroke(&keystroke).unwrap();
            workspace
                .update(cx, |ws, window, cx| {
                    crate::keybind::record(&mut ws.settings.shortcuts, "session.new", &chord).unwrap();
                    ws.keys = crate::keybind::Keymap::new(&ws.settings.shortcuts);
                    ws.open_palette(Mode::Sessions, window, cx);
                })
                .unwrap();
            cx.update_window(workspace.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                for is_held in [false, true] {
                    let result = window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: keystroke.clone(),
                            is_held,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                    assert!(!result.propagate);
                }
            })
            .unwrap();
            let p = workspace.read(cx).unwrap().palette.as_ref().unwrap();
            assert_eq!(p.mode, Mode::Sessions);
            assert_eq!(p.sessions.new_session_shortcut_target(false), None);
        },
    );
}

#[::core::prelude::v1::test]
fn offline_only_match_blocks_the_session_but_keeps_create_and_retry() {
    use switcher::{HostSnapshot, HostState, build_entries};

    let sessions = [session::SessionEntry { id: "remote".into(), label: "Build".into() }];
    let host = |canonical: &str, is_current, state| HostSnapshot {
        canonical: canonical.into(),
        address: canonical.into(),
        name: canonical.into(),
        icon: IconName::Monitor,
        is_current,
        is_local: is_current,
        disconnected: false,
        settings_index: None,
        current_session: None,
        state,
    };
    let mut hosts = [
        host("local", true, HostState::Loaded { sessions: &[], refreshing: false }),
        host(
            "sandbox",
            false,
            HostState::OfflineWithSessions { error: rex_core::control::ProbeError::TimedOut, sessions: &sessions },
        ),
    ];
    let step = SessionStep::rows(build_entries(&hosts, "Build"), "Build");
    let selected = step.selection(None).unwrap();
    let key = step.entries[selected].selection_key().unwrap();
    assert!(matches!(key, SelectionKey::Session { .. }));
    assert_eq!(step.chosen(selected), None);
    assert!(step.entries.iter().enumerate().any(|(i, _)| matches!(
        step.chosen(i),
        Some(Action::PickSession(SelectionKey::Create { host_canonical, query })) if host_canonical == "local" && query == "Build"
    )));
    assert!(step.entries.iter().enumerate().any(|(i, _)| matches!(
        step.chosen(i),
        Some(Action::PickSession(SelectionKey::RetryHost(host))) if host == "sandbox"
    )));

    hosts[1].state = HostState::Loaded { sessions: &sessions, refreshing: false };
    let step = SessionStep::rows(build_entries(&hosts, "Build"), "Build");
    assert_eq!(step.chosen(step.selection(Some(&key)).unwrap()), Some(Action::PickSession(key)));
    assert!(!step.entries.iter().any(|row| matches!(row, PickerEntry::Create { .. })));
}

#[::core::prelude::v1::test]
fn add_host_submits_only_nonblank_addresses_and_keeps_errors_in_the_step() {
    let mut save = HostSave::Ready;
    assert_eq!(save.action(" "), None);
    assert_eq!(save.action(" /lab/server.sock "), Some(Action::AddHost("/lab/server.sock".into())));
    save = HostSave::Saving { show_result: true };
    assert_eq!(save.action("/lab/server.sock"), None);
    assert_eq!(save.finish(true, Some("Already added")), Finished::InStep);
    assert!(matches!(save, HostSave::Failed(error) if error == "Already added"));
    save = HostSave::Saving { show_result: true };
    assert_eq!(save.finish(true, None), Finished::InStep);
    assert!(matches!(save, HostSave::Ready));
    save = HostSave::Saving { show_result: true };
    save.change_page();
    assert_eq!(save.finish(true, None), Finished::Toast);
    assert!(matches!(save, HostSave::Ready));
}

#[::core::prelude::v1::test]
fn a_save_reports_in_its_step_or_as_a_toast() {
    // Esc goes back to the list underneath while the save is still going.
    let mut escaped = HostSave::Saving { show_result: true };
    escaped.change_page();
    assert_eq!(escaped.finish(true, Some("Home unreachable")), Finished::Toast);
    assert!(matches!(escaped, HostSave::Ready));
    // The palette can close before the save finishes.
    let mut closed = HostSave::Saving { show_result: true };
    assert_eq!(closed.finish(false, Some("Home unreachable")), Finished::Toast);
    // Still showing: the step keeps the failure under its field.
    let mut failing = HostSave::Saving { show_result: true };
    assert_eq!(failing.finish(true, Some("Home unreachable")), Finished::InStep);
    assert!(matches!(failing, HostSave::Failed(error) if error == "Home unreachable"));
    // And a success it is still showing closes the palette.
    let mut saved = HostSave::Saving { show_result: true };
    assert_eq!(saved.finish(true, None), Finished::InStep);
}

fn field(depth: usize, browsing: bool, query: &str) -> Field<'_> {
    Field { depth, root_search: !browsing, session_picker: false, browsing, query, at_end: true }
}

#[::core::prelude::v1::test]
fn escape_clears_root_search_and_closes_when_empty_but_backs_out_of_steps() {
    assert_eq!(key_role("escape", false, &field(0, false, "x")), Some(Role::Clear));
    assert_eq!(key_role("escape", false, &field(0, false, " ")), Some(Role::Clear));
    assert_eq!(key_role("escape", false, &field(0, false, "")), Some(Role::Close));
    assert_eq!(key_role("escape", false, &field(1, false, "")), Some(Role::Back));
    assert_eq!(key_role("escape", false, &field(1, false, "step query")), Some(Role::Back));
    assert_eq!(key_role("escape", false, &field(2, true, "~/src/")), Some(Role::Back));
    let prompt = Field { root_search: false, ..field(0, false, "unsubmitted answer") };
    assert_eq!(key_role("escape", false, &prompt), Some(Role::Close));
}

#[::core::prelude::v1::test]
fn escape_in_the_session_list_clears_a_typed_filter_first() {
    let sessions = |depth, query| Field { session_picker: true, root_search: false, ..field(depth, false, query) };
    assert_eq!(key_role("escape", false, &sessions(0, "s")), Some(Role::Clear));
    assert_eq!(key_role("escape", false, &sessions(0, "")), Some(Role::Close));
    assert_eq!(key_role("escape", false, &sessions(1, "s")), Some(Role::Clear));
    assert_eq!(key_role("escape", false, &sessions(1, "")), Some(Role::Back));

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "escape_in_the_session_list_clears_a_typed_filter_first",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let type_filter = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                        let input = ws.palette.as_ref().unwrap().input.clone();
                        input.update(cx, |i, cx| i.set_value("s", window, cx));
                        ws.refresh_palette_sessions(cx);
                    };
                    let unfiltered = |ws: &Workspace| SessionStep::rows(ws.picker_entries(""), "");

                    ws.open_palette(Mode::Sessions, window, cx);
                    type_filter(ws, window, cx);
                    assert!(ws.palette_role("escape", false, window, cx));
                    let p = ws.palette.as_ref().unwrap();
                    assert_eq!((p.mode.clone(), p.query(cx)), (Mode::Sessions, String::new()));
                    assert!(p.sessions.same_results(&unfiltered(ws)), "the list shows every session again");
                    assert!(ws.palette_role("escape", false, window, cx));
                    assert!(ws.palette.is_none(), "Escape on an empty filter closes the palette");

                    // Opened from the command list, the empty list backs out to it.
                    ws.open_palette(Mode::Commands, window, cx);
                    ws.push_page(Mode::Sessions, window, cx);
                    type_filter(ws, window, cx);
                    assert!(ws.palette_role("escape", false, window, cx));
                    let p = ws.palette.as_ref().unwrap();
                    assert_eq!((p.mode.clone(), p.query(cx)), (Mode::Sessions, String::new()));
                    assert!(ws.palette_role("escape", false, window, cx));
                    assert_eq!(ws.palette.as_ref().unwrap().mode, Mode::Commands);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn backspace_in_an_empty_field_goes_back_down_the_stack() {
    // Backspace only once the field is empty, and only over another list.
    assert_eq!(key_role("backspace", false, &field(1, false, "")), Some(Role::Back));
    assert_eq!(key_role("backspace", false, &field(1, false, "ren")), None);
    assert_eq!(key_role("backspace", false, &field(0, false, "")), None);
}

#[::core::prelude::v1::test]
fn the_browser_climbs_and_descends_only_at_the_end_of_the_path() {
    assert_eq!(key_role("backspace", false, &field(1, true, "~/src/")), Some(Role::Up));
    assert_eq!(key_role("left", false, &field(0, true, "/etc/")), Some(Role::Up));
    // Typed letters are deleted, or walked over, as text.
    assert_eq!(key_role("backspace", false, &field(1, true, "~/src/re")), None);
    assert_eq!(key_role("left", false, &field(1, true, "~/src/re")), None);
    let mid = Field { at_end: false, ..field(1, true, "~/src/") };
    assert_eq!(key_role("left", false, &mid), None);
    assert_eq!(key_role("right", false, &mid), None);
    assert_eq!(key_role("right", false, &field(1, true, "~/src/re")), Some(Role::Open));
    assert_eq!(key_role("enter", true, &field(1, true, "~/")), Some(Role::Finish));
    // Outside the browser the arrows and ctrl+enter belong to the field.
    assert_eq!(key_role("right", false, &field(1, false, "x")), None);
    assert_eq!(key_role("enter", true, &field(1, false, "x")), None);
    assert_eq!(key_role("left", false, &field(1, false, "/")), None);
}

pub(super) fn asking(prompt: Value) -> Asking {
    Asking::new(
        Prompt::parse(&json!({"call_id": "1", "prompt": prompt, "timeout_ms": 1000})).unwrap(),
        "Test Host".into(),
    )
}

#[::core::prelude::v1::test]
fn script_question_guards_enter_and_control_enter_but_not_row_clicks() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "script_question_guards_enter_and_control_enter_but_not_row_clicks",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let text = || asking(json!({"kind": "input", "title": "Name"})).prompt;
                    let pick = || asking(json!({"kind": "pick", "multiple": true, "items": ["one"]})).prompt;
                    for (secondary, prompt, answer) in
                        [(false, text(), Answer::Text(String::new())), (true, pick(), Answer::Ids(vec![]))]
                    {
                        ws.show_script_question(prompt, "Test Host".into(), window, cx);
                        let p = ws.palette.as_ref().unwrap();
                        let opened = p.opened;
                        assert_eq!(p.section().as_deref(), Some("From Test Host"));
                        ws.palette_enter_at(secondary, false, opened + Duration::from_millis(299), window, cx);
                        assert!(ws.pending_action.is_none());
                        ws.palette_enter_at(secondary, true, opened + Duration::from_secs(5), window, cx);
                        assert!(ws.pending_action.is_none());
                        ws.palette_enter_at(secondary, false, opened + Duration::from_millis(300), window, cx);
                        assert!(matches!(ws.pending_action.take(),
                            Some(PendingAction::Run(Action::Answer(actual))) if actual == answer));
                    }
                    ws.show_script_question(text(), "Test Host".into(), window, cx);
                    ws.palette_accept(window, cx);
                    assert!(matches!(ws.pending_action.take(),
                        Some(PendingAction::Run(Action::Answer(Answer::Text(text)))) if text.is_empty()));
                    ws.show_script_question(text(), "Test Host".into(), window, cx);
                    assert!(ws.palette_role("escape", false, window, cx));
                    assert!(ws.palette.is_none());
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn script_question_enter_dispatch_respects_the_guard() {
    use crate::workspace::tests::{
        script_question_keys::{dispatch_key, request_question, setup_pane},
        with_test_workspace,
    };

    with_test_workspace(module_path!(), "script_question_enter_dispatch_respects_the_guard", |workspace, cx| {
        let (_rt, _peer) = setup_pane(workspace, cx, json!({}));
        for (key, prompt, answer) in [
            ("enter", json!({"kind": "input"}), Answer::Text(String::new())),
            ("ctrl-enter", json!({"kind": "pick", "multiple": true, "items": ["one"]}), Answer::Ids(vec![])),
        ] {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.dismiss_palette(window, cx);
                    request_question(ws, prompt, window, cx);
                    assert!(ws.has_script_question_card());
                })
                .unwrap();
            let key = Keystroke::parse(key).unwrap();
            dispatch_key(workspace, cx, key.clone());
            assert!(workspace.read(cx).unwrap().pending_action.is_none(), "a fresh question accepted {key:?}");

            workspace
                .update(cx, |ws, _, _| {
                    ws.palette.as_mut().unwrap().opened = Instant::now() - Duration::from_secs(1);
                })
                .unwrap();
            dispatch_key(workspace, cx, key);
            assert!(matches!(
                &workspace.read(cx).unwrap().pending_action,
                Some(PendingAction::Run(Action::Answer(actual))) if *actual == answer
            ));
        }
    });
}

fn shown_titles(a: &Asking, query: &str) -> Vec<String> {
    let (items, shown) = a.rows(query);
    shown.iter().map(|(i, _)| items[*i].title.clone()).collect()
}

#[::core::prelude::v1::test]
fn a_text_question_answers_with_exactly_what_was_typed() {
    let a = asking(json!({"kind": "input", "title": "Name"}));
    let (items, shown) = a.rows(" x ");
    assert_eq!(shown.len(), 1);
    assert_eq!(items[0].title, "Use “ x ”");
    assert_eq!(items[0].action, Action::Answer(Answer::Text(" x ".into())));
    // An empty field is an answer too, and its row still says what Enter does.
    assert_eq!(shown_titles(&a, ""), ["Use Empty Text"]);
    let a = asking(json!({"kind": "input", "title": "Name", "confirm": "Create branch"}));
    assert_eq!(shown_titles(&a, "feature/x"), ["Create branch"]);
}

#[::core::prelude::v1::test]
fn a_choice_filters_by_title_and_takes_typed_text_only_when_the_question_allows() {
    let fruit = json!([{"id": "a", "title": "Apple", "subtitle": "red", "detail": "1", "icon": "star"},
                       {"id": "b", "title": "Banana", "icon": "sparkle"}, "Cherry"]);
    let a = asking(json!({"kind": "pick", "title": "Fruit", "items": fruit, "allow_other": true}));
    assert_eq!(shown_titles(&a, ""), ["Apple", "Banana", "Cherry"], "nothing typed, nothing to offer back");
    assert_eq!(shown_titles(&a, "ban"), ["Banana", "Use “ban”"]);
    assert_eq!(shown_titles(&a, "kiwi"), ["Use “kiwi”"]);
    let (items, _) = a.rows("kiwi");
    assert_eq!(items[1].action, Action::Answer(Answer::Ids(vec!["b".into()])));
    assert_eq!(items[3].action, Action::Answer(Answer::Text("kiwi".into())));
    assert_eq!((items[0].detail.as_deref(), items[0].tail.as_deref()), (Some("red"), Some("1")));
    assert_eq!(items[0].glyph, Glyph::Icon(IconName::Star));
    assert_eq!(items[1].glyph, Glyph::None, "an unknown icon name is ignored");
    assert_eq!(items[2].glyph, Glyph::None);

    let a = asking(json!({"kind": "pick", "title": "Fruit", "items": fruit}));
    assert!(shown_titles(&a, "kiwi").is_empty());
}

#[::core::prelude::v1::test]
fn a_choice_naming_an_icon_rex_does_not_know_is_noticed_once_per_question() {
    let icons = json!({"kind": "pick", "title": "Icons", "items": [
        {"id": "folder", "title": "Folder", "icon": "folder"},
        {"id": "sparkle", "title": "sparkle (unknown)", "icon": "sparkle"},
        {"id": "twinkle", "title": "twinkle (unknown)", "icon": "twinkle"},
        {"id": "plain", "title": "No icon"},
    ]});
    let a = asking(icons);
    assert_eq!(
        a.icon_notice().as_deref(),
        Some("Item \u{201c}sparkle\u{201d} names an unknown icon \u{201c}sparkle\u{201d}, and one more item does"),
    );
    // The rows keep their titles aligned without an icon, and reading the
    // notice again after filtering or moving the selection says the same
    // thing: it is read once, when the question opens.
    let (items, _) = a.rows("");
    assert_eq!(items[1].glyph, Glyph::None);
    assert_eq!(items[2].glyph, Glyph::None);
    assert_eq!(items[3].glyph, Glyph::None);
    let once = a.icon_notice();
    for query in ["", "sparkle", "twinkle", "nothing"] {
        let _ = a.rows(query);
        assert_eq!(a.icon_notice(), once, "the notice changes with {query:?}");
    }
    let known = asking(json!({"kind": "pick", "items": [{"id": "a", "icon": "star"}, "plain"]}));
    assert_eq!(known.icon_notice(), None, "known names and no icons warn nothing");
    let input = asking(json!({"kind": "input", "title": "Name"}));
    assert_eq!(input.icon_notice(), None);
}

#[::core::prelude::v1::test]
fn an_unknown_icon_notice_caps_a_long_item_id() {
    let id = "é".repeat(200);
    let a = asking(json!({"kind": "pick", "items": [{"id": id, "title": "Long", "icon": "sparkle"}]}));
    let notice = a.icon_notice().unwrap();
    let shown = notice.split('“').nth(1).unwrap().split('”').next().unwrap();
    assert_eq!(shown.chars().count(), 80, "a long id is capped, ellipsis included: {shown}");
    assert_eq!(shown.chars().filter(|c| *c == 'é').count(), 79, "the cap keeps characters whole");
    assert!(shown.ends_with('…'));

    let a = asking(json!({"kind": "pick", "items": [{"id": "sparkle", "icon": "sparkle"}]}));
    assert_eq!(
        a.icon_notice().as_deref(),
        Some("Item \u{201c}sparkle\u{201d} names an unknown icon \u{201c}sparkle\u{201d}"),
        "a short id is shown as written",
    );
}

#[::core::prelude::v1::test]
fn ticks_answer_in_listed_order_and_count_in_the_submit_label() {
    let files = json!([{"id": "a", "selected": true}, {"id": "b"}, {"id": "c"}]);
    let mut a = asking(json!({"kind": "pick", "title": "Stage", "items": files, "multiple": true}));
    assert_eq!(a.ticked_ids(), ["a"]);
    assert_eq!(a.submit_label(), "Confirm 1");
    a.ticked.insert(2);
    a.ticked.insert(1);
    a.ticked.remove(&0);
    assert_eq!(a.ticked_ids(), ["b", "c"], "the order the question listed, not the order ticked");
    let (items, _) = a.rows("");
    assert_eq!(items.iter().map(|i| i.current).collect::<Vec<_>>(), [false, true, true]);
    assert_eq!(items[1].action, Action::Tick(1), "Enter ticks; it doesn't answer");
    a.ticked.clear();
    assert_eq!(a.submit_label(), "Confirm", "nothing ticked is still an answer");

    let a = asking(json!({"kind": "pick", "title": "Stage", "items": files, "multiple": true, "confirm": "Stage"}));
    assert_eq!(a.submit_label(), "Stage 1");
}

/// The command list as it shows with `query`, headings as `# Name`.
fn command_lines(query: &str) -> Vec<String> {
    let mut items = commands(&crate::keybind::Keymap::default(), &crate::settings::Settings::default());
    let tab = Item { group: Group::Tabs, ..Item::new("server", Action::Tab("w1".into())) };
    let typed_only = items.len();
    items.push(tab);
    grouped_titles(&items, query, typed_only)
}

fn grouped_titles(items: &[Item], query: &str, typed_only: usize) -> Vec<String> {
    let mut shown = rank_items(query, items, typed_only);
    grouped(items, &mut shown, !query.trim().is_empty())
        .into_iter()
        .map(|l| match l {
            Line::Heading(h) => format!("# {h}"),
            Line::Row(n) => items[shown[n].0].title.clone(),
            Line::Picker(_) | Line::DisabledHost(_) => unreachable!("not a command row"),
        })
        .collect()
}

#[::core::prelude::v1::test]
fn the_root_list_heads_the_pane_and_keys_groups_only() {
    let lines = command_lines("");
    let headings: Vec<(usize, &str)> =
        lines.iter().enumerate().filter(|(_, l)| l.starts_with("# ")).map(|(n, l)| (n, l.as_str())).collect();
    let at = |title: &str| lines.iter().position(|l| l == title).unwrap();
    assert_eq!(lines[0], "Change Session…");
    assert_eq!(headings, [(at("Split Pane Left") - 1, "# Pane"), (at("Enter Mode…") - 1, "# Keys")]);
    assert_eq!(lines.last().map(String::as_str), Some("Reload Config"));
    assert!(at(crate::commands::SHOW_TAB_WINDOW) < at(crate::commands::RESTORE_TAB_WINDOW));
    assert!(at(crate::commands::RESTORE_TAB_WINDOW) < at("Split Pane Left"));
    assert!(at(crate::commands::RESTORE_TAB_WINDOW) < at(crate::commands::SHOW_PANE_WINDOW));
    assert!(at(crate::commands::SHOW_PANE_WINDOW) < at("Split Pane Left"));
}

#[::core::prelude::v1::test]
fn typed_matches_are_grouped_where_their_best_match_ranks() {
    let lines = command_lines("spl");
    assert_eq!(lines[0], "# Pane");
    assert!(lines[1].starts_with("Split Pane"), "{lines:?}");
    let pane = lines.iter().position(|l| l == "# Pane").unwrap();
    let commands = lines.iter().position(|l| l == "# Commands").unwrap();
    assert!(pane < commands, "{lines:?}");
    // Each heading once, and the Keys group's matches under Commands.
    let mut headings: Vec<&String> = lines.iter().filter(|l| l.starts_with("# ")).collect();
    let n = headings.len();
    headings.sort_unstable();
    headings.dedup();
    assert_eq!(headings.len(), n, "{lines:?}");
    assert!(!lines.contains(&"# Keys".to_owned()));

    let lines = command_lines("next session");
    assert_eq!(&lines[..2], ["# Commands", "Next Session"]);
    let lines = command_lines("server");
    assert!(lines.contains(&"# Tabs".to_owned()), "{lines:?}");
}

#[::core::prelude::v1::test]
fn grouping_keeps_each_heading_once_and_orders_groups_by_their_best_hit() {
    let item = |title, group, keywords: &str| Item {
        group,
        keywords: keywords.to_owned(),
        ..Item::new(title, Action::Run(Command::OpenPalette))
    };
    let items = [
        item("Session fallback", Group::Sessions, "needle"),
        item("Pane fallback one", Group::Pane, "needle"),
        item("Pick a Needle", Group::Keys, ""),
        item("Tab fallback", Group::Tabs, "needle"),
        item("Search Needle", Group::Pane, ""),
        item("Needle", Group::Commands, ""),
        item("Find Needle", Group::Pane, ""),
        item("Command fallback", Group::Keys, "needle"),
        item("Pane fallback two", Group::Pane, "needle"),
    ];
    let lines = grouped_titles(&items, "needle", items.len());
    assert_eq!(
        lines.iter().filter(|line| line.starts_with("# ")).map(String::as_str).collect::<Vec<_>>(),
        ["# Commands", "# Pane", "# Sessions", "# Tabs"]
    );
    assert_eq!(
        lines,
        [
            "# Commands",
            "Needle",
            "Pick a Needle",
            "Command fallback",
            "# Pane",
            "Find Needle",
            "Search Needle",
            "Pane fallback one",
            "Pane fallback two",
            "# Sessions",
            "Session fallback",
            "# Tabs",
            "Tab fallback",
        ]
    );
}

#[::core::prelude::v1::test]
fn command_search_adds_keyword_hits_in_list_order_after_title_hits() {
    let items = commands(&crate::keybind::Keymap::default(), &Settings::default());
    let titles = |query| {
        let title_hits = fuzzy::rank(query, items.iter().map(|i| i.title.as_str()));
        let hits = rank_items(query, &items, items.len());
        assert_eq!(&hits[..title_hits.len()], title_hits);
        let fallback = &hits[title_hits.len()..];
        assert!(fallback.iter().all(|(_, hit)| hit.positions.is_empty()));
        assert!(fallback.windows(2).all(|w| w[0].0 < w[1].0));
        let names =
            |ranked: &[(usize, Match)]| ranked.iter().map(|(i, _)| items[*i].title.as_str()).collect::<Vec<_>>();
        (names(&title_hits), names(fallback))
    };
    let (title_hits, sidebar) = titles("sidebar");
    assert_eq!(
        title_hits,
        [
            "Change Sidebar Text Size",
            "Change Sidebar Swipe Gesture",
            "Toggle Sidebar",
            "Disable Preserve Width When Resizing Sidebar",
        ]
    );
    for title in [
        "Tabs Above",
        "Tabs on the Left",
        "Tabs on the Right",
        "Tabs Below",
        "Switch to Vertical Tabs",
        "Show Activity",
    ] {
        assert!(sidebar.contains(&title), "{title} is missing: {sidebar:?}");
    }
    let (title_hits, diagnostics) = titles("diagnos");
    assert_eq!(title_hits.first().copied(), Some("Rex Ox Diagnostics"));
    assert_eq!(diagnostics, ["Copy Debug Info"]);
    let lines = command_lines("diagnos");
    assert_eq!(&lines[..2], ["# Commands", "Rex Ox Diagnostics"]);
    assert_eq!(lines.last().map(String::as_str), Some("Copy Debug Info"));
}

#[::core::prelude::v1::test]
fn fallback_matches_all_word_prefixes_across_keywords_and_title() {
    let item = |title, keywords: &str| Item {
        keywords: keywords.to_owned(),
        ..Item::new(title, Action::Run(Command::OpenPalette))
    };
    let items = [
        item("Open Layout", "Workspace panes"),
        item("Open Workspace", ""),
        item("Workspace Open", ""),
        item("Close Layout", "workspace panes"),
    ];
    let hits = rank_items("  WORKS\tOpE  ", &items, items.len());
    assert_eq!(hits.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [2, 0, 1]);
    assert!(!hits[0].1.positions.is_empty());
    assert!(hits[1..].iter().all(|(_, hit)| hit.positions.is_empty()));
    assert!(rank_items("space ope", &items[..2], 2).is_empty());
    let greek = [item("Open Layout", "ΟΣΤ")];
    assert_eq!(rank_items("ΟΣ", &greek, 1).len(), 1);
}

#[::core::prelude::v1::test]
fn empty_command_query_keeps_list_order_and_excludes_typed_only_rows() {
    let mut items = commands(&crate::keybind::Keymap::default(), &Settings::default());
    let typed_only = items.len();
    let expected = fuzzy::rank("", items.iter().map(|i| i.title.as_str()));
    items.push(Item::new("A tab", Action::Tab("w1".into())));
    for query in ["", "  \t"] {
        assert_eq!(rank_items(query, &items, typed_only), expected);
    }
    assert!(rank_items("a tab", &items, typed_only).iter().any(|(i, _)| *i == typed_only));
}

#[::core::prelude::v1::test]
fn keywords_do_not_restore_hidden_commands_or_replace_dynamic_titles() {
    let settings = Settings { toolbar_layout: crate::settings::ToolbarLayout::Left, ..Settings::default() };
    let items = commands(&crate::keybind::Keymap::default(), &settings);
    assert!(rank_items("anchor terminal alignment", &items, items.len()).is_empty());
    let hits = rank_items("switch to horizontal tabs", &items, items.len());
    assert_eq!(items[hits[0].0].title, "Switch to Horizontal Tabs");
    assert!(!hits[0].1.positions.is_empty());
}

pub(super) fn footer_labels(hints: &[(SharedString, &'static str)]) -> Vec<(String, &'static str)> {
    hints.iter().map(|(label, key)| (label.to_string(), *key)).collect()
}

fn shortcut(default_keys: &'static [&'static str], custom_keys: Option<&[&str]>) -> crate::settings::ShortcutEntry {
    crate::settings::ShortcutEntry {
        id: "pane.split_left".to_owned(),
        group: "Pane",
        default_keys,
        custom_keys: custom_keys.map(|keys| keys.iter().map(|k| (*k).to_owned()).collect()),
    }
}

#[::core::prelude::v1::test]
fn the_shortcut_step_lists_the_keys_and_marks_the_default() {
    let entry = shortcut(&["Ctrl+Alt+["], None);
    let rows = key_rows(Some(&entry));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "Ctrl+Alt+[");
    assert_eq!(rows[0].tail.as_deref(), Some("Default"));
    assert_eq!(rows[0].action, Action::ClearShortcut("pane.split_left".into(), "Ctrl+Alt+[".into()));

    // An action with two keys lists both, so either can be taken away
    // without the other.
    let entry = shortcut(&["Ctrl+Alt+[", "Alt+F"], Some(&["Alt+F", "Alt+G"]));
    let rows = key_rows(Some(&entry));
    assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Alt+F", "Alt+G"]);
    assert_eq!(rows[0].tail, None, "a recorded key isn't the default");
    assert_eq!(rows[1].action, Action::ClearShortcut("pane.split_left".into(), "Alt+G".into()));

    assert!(key_rows(Some(&shortcut(&[], None))).is_empty());
    assert!(key_rows(Some(&shortcut(&["Ctrl+Alt+["], Some(&[])))).is_empty(), "a removed key leaves none");
    assert!(key_rows(None).is_empty());
}

#[::core::prelude::v1::test]
fn recording_and_removing_in_the_step_writes_the_shortcut_store() {
    use crate::keybind::{Chord, clear, record};

    let mut entries = crate::settings::default_shortcuts();
    assert_eq!(record(&mut entries, "pane.split_left", &Chord::parse("Alt+F").unwrap()), Ok(()));
    let entry = entries.iter().find(|e| e.id == "pane.split_left").unwrap();
    assert_eq!(entry.effective_keys(), ["Alt+F"], "recording replaces nothing");
    assert_eq!(key_rows(Some(entry))[0].title, "Alt+F");

    // A second key joins the first rather than replacing it.
    assert_eq!(record(&mut entries, "pane.split_left", &Chord::parse("Alt+G").unwrap()), Ok(()));
    let entry = entries.iter().find(|e| e.id == "pane.split_left").unwrap();
    assert_eq!(entry.effective_keys(), ["Alt+F", "Alt+G"]);

    clear(&mut entries, "pane.split_left");
    let entry = entries.iter().find(|e| e.id == "pane.split_left").unwrap();
    assert_eq!(entry.custom_keys, None, "an action with no default just loses the override");
    assert!(key_rows(Some(entry)).is_empty());
}

#[::core::prelude::v1::test]
fn a_chord_another_action_holds_is_refused_with_its_name() {
    use crate::keybind::{Chord, record};

    let mut entries = crate::settings::default_shortcuts();
    let err = record(&mut entries, "pane.split_left", &Chord::parse("Ctrl+Shift+D").unwrap()).unwrap_err();
    assert_eq!(err, "Ctrl+Shift+D is already Split Pane Right");
    let entry = entries.iter().find(|e| e.id == "pane.split_left").unwrap();
    assert_eq!(entry.custom_keys, None, "the refused chord changes nothing");
}

#[::core::prelude::v1::test]
fn system_appearance_refreshes_followed_row_without_changing_preview() {
    use crate::{desktop_theme, ghostty_config::source::follow::Palettes, settings::ColorScheme, theme::Theme};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "system_appearance_refreshes_followed_row_without_changing_preview",
        |workspace, cx| {
            let mut pair = Palettes::default();
            pair.light.label = "Followed light".into();
            pair.dark.label = "Followed dark".into();
            pair.light.direct_colors = true;
            pair.dark.direct_colors = true;
            pair.light.theme.ansi[0] = 0x123456;
            pair.dark.theme.ansi[0] = 0x654321;
            let (_publish, palettes) = tokio::sync::watch::channel(std::sync::Arc::new(pair));
            desktop_theme::install(palettes, cx);
            workspace
                .update(cx, |ws, window, cx| {
                    ws.settings.color_scheme = ColorScheme::Auto;
                    ws.appearance = None;
                    ws.settings.theme_light = None;
                    ws.settings.theme_dark = None;
                    ws.system_appearance_changed(false, cx);
                    ws.open_palette(Mode::Themes, window, cx);
                    assert_eq!(ws.palette.as_ref().unwrap().item_at(0).unwrap().title, "Followed light");
                    let preview = Theme::kiln();
                    ws.preview_theme(Some(preview.clone()), cx);
                    ws.system_appearance_changed(true, cx);
                    let p = ws.palette.as_ref().unwrap();
                    assert_eq!(p.item_at(0).unwrap().title, "Followed dark");
                    assert_eq!(p.item_at(0).unwrap().theme_swatch.unwrap()[0], 0x654321);
                    assert_eq!(p.chosen(), Some(Action::FollowedTheme));
                    assert_eq!(ws.theme, preview);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn list_row_keys_move_the_highlight_in_any_palette_list() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "list_row_keys_move_the_highlight_in_any_palette_list",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let map = crate::server_keymap::ServerKeymap::parse(&json!({"bindings": [
                        {"keys": ["ctrl+alt+n"], "action": "client.list.next"},
                        {"keys": ["ctrl+alt+p"], "action": "client.list.previous"},
                    ]}));
                    ws.keys = crate::keybind::Keymap::from_server(&map, &ws.actions);
                    let key = |text: &'static str| KeyDownEvent {
                        keystroke: Keystroke::parse(text).unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    };
                    let selected = |ws: &Workspace| ws.palette.as_ref().unwrap().selected;
                    ws.on_view(json!({"windows": [
                        {"window_id": "a", "label": "Lab Alpha"},
                        {"window_id": "b", "label": "Lab Beta"},
                    ]}));
                    for mode in [Mode::Commands, Mode::Anything] {
                        ws.open_palette(mode.clone(), window, cx);
                        let shown = ws.palette.as_ref().unwrap().shown.len();
                        assert!(shown > 1, "{mode:?} lists {shown} rows");
                        let start = selected(ws);
                        ws.palette_key(&key("ctrl-alt-n"), window, cx);
                        assert_ne!(selected(ws), start, "{mode:?}");
                        ws.palette_key(&key("ctrl-alt-p"), window, cx);
                        assert_eq!(selected(ws), start, "{mode:?}");
                        ws.dismiss_palette(window, cx);
                    }

                    ws.open_palette(Mode::Commands, window, cx);
                    let start = selected(ws);
                    ws.settings.vim_list_motions = false;
                    for text in ["ctrl-j", "ctrl-k"] {
                        ws.palette_key(&key(text), window, cx);
                        assert_eq!(selected(ws), start, "off, {text} stays with the field");
                    }
                    ws.settings.vim_list_motions = true;
                    ws.palette_key(&key("ctrl-j"), window, cx);
                    assert_eq!(selected(ws), start + 1);
                    ws.palette_key(&key("ctrl-shift-j"), window, cx);
                    assert_eq!(selected(ws), start + 1, "only the bare Ctrl chord moves");
                    ws.palette_key(&key("ctrl-k"), window, cx);
                    assert_eq!(selected(ws), start);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn palette_boundaries_work_with_the_search_field_focused() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "palette_boundaries_work_with_the_search_field_focused",
        |workspace, cx| {
            cx.update(|_, cx| crate::workspace::bind_keys(cx));
            let last = workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    let p = ws.palette_input(cx).unwrap();
                    p.input.update(cx, |input, cx| input.set_value("split", window, cx));
                    p.refilter(cx);
                    p.move_selection(1);
                    assert!(p.shown.len() > 2);
                    p.shown.len() - 1
                })
                .unwrap();
            cx.run_until_parked();
            for (key, want, caret) in [("home", 1, 0), ("end", 1, 5), ("ctrl-end", last, 5), ("ctrl-home", 0, 5)] {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                });
                cx.run_until_parked();
                workspace
                    .update(cx, |ws, window, cx| {
                        let p = ws.palette.as_ref().unwrap();
                        assert!(p.input.read(cx).focus_handle(cx).is_focused(window));
                        assert_eq!(p.query(cx), "split");
                        assert_eq!(p.selected, want, "{key}");
                        assert_eq!(p.input.read(cx).selected_range(), caret..caret, "{key}");
                    })
                    .unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn tab_bound_to_a_list_row_action_moves_the_way_the_binding_says() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "tab_bound_to_a_list_row_action_moves_the_way_the_binding_says",
        |workspace, cx| {
            let selected =
                |cx: &mut App| workspace.update(cx, |ws, _, _| ws.palette.as_ref().unwrap().selected).unwrap();
            let tab = |text: &'static str, cx: &mut App| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_keystroke(Keystroke::parse(text).unwrap(), cx);
                })
                .unwrap();
            };
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Commands, window, cx);
                    ws.palette_input(cx).unwrap().move_selection(2);
                })
                .unwrap();
            let start = selected(cx);
            tab("tab", cx);
            assert_eq!(selected(cx), start + 1, "unbound, Tab moves down");
            workspace
                .update(cx, |ws, _, _| {
                    let map = crate::server_keymap::ServerKeymap::parse(&json!({"bindings": [
                        {"keys": ["tab"], "action": "client.list.previous"},
                    ]}));
                    ws.keys = crate::keybind::Keymap::from_server(&map, &ws.actions);
                })
                .unwrap();
            tab("tab", cx);
            assert_eq!(selected(cx), start, "bound to Highlight Previous List Row, Tab moves up");
            tab("tab", cx);
            assert_eq!(selected(cx), start - 1);
            // Tab can also arrive as the workspace's own action, outside the field.
            cx.update_window(workspace.into(), |_, window, cx| {
                window.dispatch_action(gpui_kit::Action::boxed_clone(&crate::workspace::SendTab), cx);
            })
            .unwrap();
            assert_eq!(selected(cx), start - 2, "the Tab action follows the binding too");
        },
    );
}

#[::core::prelude::v1::test]
fn enter_bound_to_a_list_row_action_moves_the_highlight_without_accepting() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "enter_bound_to_a_list_row_action_moves_the_highlight_without_accepting",
        |workspace, cx| {
            cx.update(|_, cx| crate::workspace::bind_keys(cx));
            let start = workspace
                .update(cx, |ws, window, cx| {
                    let map = crate::server_keymap::ServerKeymap::parse(&json!({"bindings": [
                        {"keys": ["enter"], "action": "client.list.next"},
                    ]}));
                    ws.keys = crate::keybind::Keymap::from_server(&map, &ws.actions);
                    ws.open_palette(Mode::Commands, window, cx);
                    let p = ws.palette.as_ref().unwrap();
                    assert!(p.input.read(cx).focus_handle(cx).is_focused(window), "the search field has focus");
                    p.selected
                })
                .unwrap();
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.dispatch_keystroke(Keystroke::parse("enter").unwrap(), cx);
            });
            cx.run_until_parked();
            workspace
                .update(cx, |ws, _, _| {
                    let p = ws.palette.as_ref().expect("Enter moved the highlight instead of running the row");
                    assert_eq!(p.mode, Mode::Commands);
                    assert_eq!(p.selected, start + 1);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn dismissing_a_palette_only_keeps_painted_rows_for_visible_motion() {
    use crate::motion::Style;
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "dismissing_a_palette_only_keeps_painted_rows_for_visible_motion",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    for style in [Style::Natural, Style::Snappy, Style::Off] {
                        ws.motion = style;
                        ws.open_palette(Mode::Commands, window, cx);
                        let p = ws.palette.as_mut().unwrap();
                        p.input.update(cx, |input, cx| input.set_value("Change Session", window, cx));
                        p.refilter(cx);
                        p.reveal.step(style, Instant::now(), &mut false);
                        ws.dismiss_palette(window, cx);
                        assert!(ws.palette.is_none());
                        if style == Style::Off {
                            assert!(ws.palette_snapshot.is_none());
                            continue;
                        }
                        let card = ws.palette_snapshot.as_ref().unwrap();
                        assert!(card.lines.len() <= VISIBLE);
                        assert!(card.footer.is_some() && card.glyphs && card.reveal.closing);
                        let ClosedLine::Row(item, matched, None, false) = &card.lines[card.selected.unwrap()] else {
                            panic!("the dismissed command should still be selected");
                        };
                        assert_eq!(item.title, "Change Session…");
                        assert!(item.keys.is_some() && !matched.positions.is_empty());
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn pinned_tabs_keep_search_order_and_cannot_activate_a_reused_name() {
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "pinned_tabs_keep_search_order_and_cannot_activate_a_reused_name",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    crate::workspace::tests::show_test_session(ws, "s");
                    let view = |last| {
                        json!({"session_id":"s","windows":[
                            {"window_id":"a","label":"Build A"},
                            {"window_id":"b","label":"Build B"},
                            {"window_id":last,"label":"Build C"}
                        ]})
                    };
                    ws.on_view(view("c"));
                    ws.open_palette(Mode::Anything, window, cx);
                    let target = Action::Go("s".into(), crate::anything::Aim::Tab("c".into()));
                    let p = ws.palette.as_mut().unwrap();
                    assert_eq!(p.lines.len(), 3);
                    assert!(p.select_action(&target));
                    ws.palette_enter(true, window, cx);
                    assert_eq!(ws.favorite_tabs.len(), 1);
                    let p = ws.palette.as_mut().unwrap();
                    assert_eq!(p.item_at(0).unwrap().action, target);
                    assert_eq!(p.item_at(0).unwrap().heading, Some("Pinned"));
                    assert_eq!(p.item_at(1).unwrap().title, "Build A");
                    assert_eq!(p.item_at(2).unwrap().title, "Build B");
                    p.input.update(cx, |i, cx| i.set_value("build", window, cx));
                    p.refilter(cx);
                    assert_eq!(p.lines.len(), 3);
                    assert_eq!(p.item_at(2).unwrap().action, target);
                    ws.palette = None;
                    ws.favorite_tabs.clear();
                    ws.on_view(view("replacement"));
                    ws.open_palette(Mode::Anything, window, cx);
                    let p = ws.palette.as_ref().unwrap();
                    assert!(matches!(p.chosen(), Some(Action::UnavailableFavorite(_))));
                    let row = RenderedRow::new(p, p.input.read(cx).value(), 0, p.item_at(0).unwrap());
                    assert_eq!(shortcut_id(&row.action), None);
                    ws.palette_enter(false, window, cx);
                    assert!(ws.pending_action.is_none());
                    ws.accept_rendered_palette_row(&row, window, cx);
                    assert!(ws.pending_action.is_none());
                    ws.palette_enter(true, window, cx);
                    assert!(ws.favorite_tabs.is_empty());
                    assert!(crate::anything::favorites::load().is_empty());
                    assert_eq!(ws.palette.as_ref().unwrap().lines.len(), 3);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn bold_weight_refreshes_on_axis_arrival_and_family_changes_without_settings_open() {
    use crate::{setting_actions::BOLD_WEIGHT_ACTION, settings_window::model};
    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "bold_weight_refreshes_on_axis_arrival_and_family_changes_without_settings_open",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    let variable = "Lab Narrow Axis";
                    ws.settings.font_family = Some(variable.to_owned());
                    ws.settings.bold_weight = Some(350);
                    model::remember_faces(variable, None);
                    ws.open_palette(Mode::Setting(BOLD_WEIGHT_ACTION), window, cx);
                    let titles = |p: &Palette| p.items.iter().map(|i| i.title.clone()).collect::<Vec<_>>();
                    let p = ws.palette.as_mut().unwrap();
                    assert_eq!(titles(p), ["Automatic", "350"]);
                    let current = Action::Run(Command::Setting(BOLD_WEIGHT_ACTION, Some(json!(350))));
                    assert!(p.select_action(&current));
                    model::remember_weight_axis(variable, Some((350, 625)));
                    ws.refresh_font_step(cx);
                    let p = ws.palette.as_mut().unwrap();
                    assert_eq!(titles(p), ["Automatic", "350", "400", "500", "600", "625"]);
                    assert_eq!(p.chosen(), Some(current));
                    assert!(p.chosen_item().unwrap().current);
                    assert!(p.select_action(&Action::Run(Command::Setting(BOLD_WEIGHT_ACTION, Some(json!(625))))));
                    let family = "Lab Static Palette";
                    ws.settings.font_family = Some(family.into());
                    model::remember_weight_axis(family, None);
                    model::remember_faces(
                        family,
                        Some(vec![model::FontFaceInfo { style: "Bold".into(), weight: 700, italic: false }]),
                    );
                    ws.refresh_status_palette(window, cx);
                    let p = ws.palette.as_ref().unwrap();
                    assert_eq!(titles(p), ["Automatic", "350", "700"]);
                    assert_eq!(p.chosen(), None);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn live_session_refresh_clears_touch_scroll_and_flick() {
    use crate::switcher::{HostSnapshot, HostState, build_entries};
    use rex_core::session::SessionEntry;

    crate::workspace::tests::with_test_workspace(
        module_path!(),
        "live_session_refresh_clears_touch_scroll_and_flick",
        |workspace, cx| {
            workspace
                .update(cx, |ws, window, cx| {
                    ws.open_palette(Mode::Sessions, window, cx);
                    let make_step = |count: usize| {
                        let sessions: Vec<_> = (0..count)
                            .map(|i| SessionEntry { id: format!("s{i}"), label: format!("Session {i}") })
                            .collect();
                        let hosts = [HostSnapshot {
                            canonical: "local".into(),
                            address: "local".into(),
                            name: "This Computer".into(),
                            icon: IconName::Monitor,
                            is_current: true,
                            is_local: true,
                            disconnected: false,
                            settings_index: None,
                            current_session: Some("s0"),
                            state: HostState::Loaded { sessions: &sessions, refreshing: false },
                        }];
                        SessionStep::rows(build_entries(&hosts, ""), "")
                    };
                    let p = ws.palette.as_mut().unwrap();
                    p.replace_sessions(make_step(20));
                    p.fit_view(size(px(800.), px(600.)), CommandAvailability::default());
                    assert!(p.scroll_pixels(18.0, 20.0));
                    assert!(p.clip_top > 0.);
                    let now = Instant::now();
                    for i in 0..4 {
                        p.flick.sample(40.0, TouchPhase::Moved, now + Duration::from_millis(i * 10));
                    }
                    assert!(p.flick.lift(now + Duration::from_millis(35), ScrollDelta::Pixels(Default::default())));
                    assert!(p.flick.running());

                    // Identical entries keep the current touch scroll and coast intact.
                    p.replace_sessions(make_step(20));
                    assert!(p.clip_top > 0.);
                    assert!(p.flick.running());

                    // A live list change resets stale clip offset and stops the active coast.
                    p.replace_sessions(make_step(21));
                    assert_eq!(p.clip_top, 0.);
                    assert!(!p.flick.running());
                })
                .unwrap();
        },
    );
}
