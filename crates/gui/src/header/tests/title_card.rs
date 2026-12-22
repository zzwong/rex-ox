use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use gpui_kit::{HeadlessAppContext, PlatformInput};
use serde_json::json;

use super::*;
use crate::{
    marks::test_scene::SceneProbe,
    settings::{ToolbarBehavior, ToolbarLayout},
    tooltip::DELAY,
    workspace::tests::{
        install_test_mirror, install_title_card_test_peer, pin_test_quick_tab, show_test_snapshot,
        test_workspace_child, test_workspace_root,
    },
};

const ORIGINAL: &str = "Build output";

struct Fixture {
    app: HeadlessAppContext,
    ws: WindowHandle<Workspace>,
    root: Entity<Workspace>,
    probe: SceneProbe,
}

struct PaintedCard {
    bounds: Bounds<Pixels>,
    title_glyphs: usize,
    detail_glyphs: Vec<Bounds<ScaledPixels>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneDrag {
    Enabled,
    QuickTerminal,
    UnsupportedServer,
}

fn run(name: &str, test: impl FnOnce(&mut Fixture, &mut dyn FnMut() -> bool)) {
    run_with_pane_drag(name, PaneDrag::Enabled, test);
}

fn run_with_pane_drag(name: &str, drag: PaneDrag, test: impl FnOnce(&mut Fixture, &mut dyn FnMut() -> bool)) {
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let probe = SceneProbe::default();
    let mut app = probe.app_with_text_system(Arc::new(gpui_wgpu::CosmicTextSystem::new("IBM Plex Sans")));
    let mut drop_queued = None;
    let ws = app
        .open_window(size(px(800.), px(500.)), |window, cx| {
            gpui_kit::init(cx);
            crate::scrollbars::install(cx);
            cx.new(|cx| {
                let mut ws = test_workspace_root(rt.handle(), window, cx);
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.settings.pane_headers = HeaderMode::Always;
                ws.settings.focus_follows_mouse = false;
                ws.settings.smooth_terminal_resizing = false;
                ws.settings.smooth_scrolling = false;
                let shell = "com.superlogical.terminal.shell";
                let view = json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"left", "layers":[{"layer_id":"base", "kind":"tiled", "blocks":[
                        {"block_id":"left", "flavor":shell, "label":"Local pane"},
                        {"block_id":"right", "flavor":shell, "label":ORIGINAL, "host":"lab-remote"}],
                        "layout":{"split":{"direction":"horizontal",
                            "ratio": if drag == PaneDrag::Enabled { 0.65 } else { 0.5 },
                            "before":{"block_id":"left"}, "after":{"block_id":"right"}}}}]
                }]});
                let pane_drag = drag != PaneDrag::UnsupportedServer;
                drop_queued = Some(install_title_card_test_peer(&mut ws, &rt, view, pane_drag, cx));
                if drag != PaneDrag::Enabled {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                }
                if drag == PaneDrag::QuickTerminal {
                    pin_test_quick_tab(&mut ws);
                }
                ws.activity.load_front(
                    "s",
                    "right",
                    &json!({"child":{"pid":10, "name":"sh", "cwd":"/home/lab/project"}, "home":"/home/lab"}),
                    1,
                );
                for block in ["left", "right"] {
                    let mut term = ghostty_vt::Terminal::new(ghostty_vt::terminal::Options {
                        cols: 80,
                        rows: 24,
                        max_scrollback: 1000,
                    })
                    .unwrap();
                    term.vt_write("Synthetic output\r\n".repeat(80).as_bytes());
                    install_test_mirror(&mut ws, block, rex_core::pane::Pane::for_terminal(term).unwrap());
                }
                ws
            })
        })
        .unwrap();
    let root = ws.root(&mut app).unwrap();
    let mut f = Fixture { app, ws, root, probe };
    f.update(|ws, window, cx| {
        window.activate_window();
        ws.surface.window_active = true;
        ws.surface.focus.focus(window, cx);
        assert_eq!(ws.pane_host_label("right"), Some("Lab Beta"));
    });
    f.capture();
    assert_eq!(f.read(|ws| ws.can_arm_tiled_drag("right")), drag == PaneDrag::Enabled);
    test(&mut f, &mut drop_queued.unwrap());
}

impl Fixture {
    fn update<R>(&mut self, update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R) -> R {
        self.ws.update(&mut self.app, update).unwrap()
    }

    fn read<R>(&mut self, read: impl FnOnce(&Workspace) -> R) -> R {
        self.app.update(|cx| read(self.root.read(cx)))
    }

    fn capture(&mut self) -> Option<PaintedCard> {
        self.app
            .update_window(self.ws.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                let theme = self.root.read(cx).base_interface_theme();
                let scene = self.probe.capture(window);
                let quad = scene.quads.iter().find(|q| q.background.as_solid() == Some(alpha(theme.raised, 0.98)))?;
                let glyphs = |ink| {
                    scene
                        .glyphs
                        .iter()
                        .filter(move |g| {
                            g.color == color(ink)
                                && g.order >= quad.order
                                && !quad.bounds.intersect(&g.bounds).intersect(&g.content_mask.bounds).is_empty()
                        })
                        .map(|g| g.bounds)
                };
                let scale = window.scale_factor();
                let r = quad.bounds;
                Some(PaintedCard {
                    bounds: b(r.left().0 / scale, r.top().0 / scale, r.size.width.0 / scale, r.size.height.0 / scale),
                    title_glyphs: glyphs(theme.text).count(),
                    detail_glyphs: sorted_glyphs(glyphs(theme.muted).collect()),
                })
            })
            .unwrap()
    }

    fn assert_details(&mut self, card: &PaintedCard, expected: &[&str]) {
        struct Rows(Vec<String>, Point<Pixels>, Hsla);
        impl Render for Rows {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let Self(rows, at, ink) = self;
                let (rows, at, ink) = (rows.clone(), *at, *ink);
                canvas(
                    |_, _, _| (),
                    move |_, _, window, cx| {
                        for (i, text) in rows.into_iter().enumerate() {
                            let run = ui_run(&text, ink, FontWeight::NORMAL);
                            let line = window.text_system().shape_line(text.into(), px(12.), &[run], None);
                            let _ = line.paint(
                                at + point(px(0.), px(17. * i as f32)),
                                px(17.),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    },
                )
                .size_full()
            }
        }
        let ink = self.read(|ws| color(ws.base_interface_theme().muted));
        let at = point(card.bounds.left() + px(9.), card.bounds.bottom() - px(5. + 17. * expected.len() as f32));
        let expected = expected.iter().map(|&text| text.to_owned()).collect();
        let reference =
            self.app.open_window(size(px(800.), px(500.)), |_, cx| cx.new(|_| Rows(expected, at, ink))).unwrap();
        let glyphs = self
            .app
            .update_window(reference.into(), |_, window, cx| {
                window.draw(cx).clear(cx);
                self.probe.capture(window).glyphs.into_iter().map(|g| g.bounds).collect::<Vec<_>>()
            })
            .unwrap();
        let glyphs = sorted_glyphs(glyphs);
        assert!(!glyphs.is_empty());
        assert_eq!(card.detail_glyphs.len(), glyphs.len());
        for (actual, expected) in card.detail_glyphs.iter().zip(glyphs) {
            // The recorded quad is snapped, so its text origin can differ by a device pixel.
            let coordinates = |r: &Bounds<ScaledPixels>| [r.left().0, r.right().0, r.top().0, r.bottom().0];
            assert!(
                coordinates(actual).into_iter().zip(coordinates(&expected)).all(|(a, b)| (a - b).abs() <= 1.0),
                "{actual:?} does not match {expected:?}"
            );
        }
    }

    fn send(&mut self, event: PlatformInput) {
        self.app.update_window(self.ws.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
    }

    fn title(&mut self) -> Point<Pixels> {
        self.read(|ws| ws.painted_bounds("right").unwrap().origin + point(px(50.), px(HEADER / 2.)))
    }

    fn advance(&self, duration: Duration) {
        self.app.run_until_parked();
        self.app.advance_clock(duration);
        self.app.run_until_parked();
    }

    fn open(&mut self) -> PaintedCard {
        let title = self.title();
        self.send(motion(title, None));
        assert!(self.capture().is_none(), "the card starts with a delay");
        self.advance(DELAY);
        self.capture().expect("the card opens over the title")
    }

    fn replace_title(&mut self, text: &str) {
        self.update(|ws, _, cx| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
            view["windows"][0]["layers"][0]["blocks"][1]["label"] = json!(text);
            show_test_snapshot(ws, view);
            cx.notify();
        });
    }

    fn accessible_title_covers_icon(&mut self) -> bool {
        struct Inspect(Entity<Workspace>, Point<Pixels>, Rc<Cell<bool>>);
        impl Render for Inspect {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (root, title, result) = (self.0.clone(), self.1, self.2.clone());
                canvas(
                    move |_, window, cx| {
                        let ws = root.read(cx);
                        let icon = f64::from((title.x - px(31.)).scale(window.scale_factor()).0);
                        let nodes = ws.pane_header_nodes(
                            &ws.surface.painted,
                            Point::default(),
                            Some(title),
                            window.content_mask().bounds,
                            false,
                            window,
                        );
                        let node =
                            nodes.iter().find(|n| n.node.value().is_some_and(|s| s.starts_with(ORIGINAL))).unwrap();
                        let bounds = node.node.bounds().unwrap();
                        result.set(bounds.x0 <= icon && icon < bounds.x1);
                    },
                    |_, _, _, _| {},
                )
                .size_full()
            }
        }
        let title = self.title();
        let result = Rc::new(Cell::new(false));
        let reference = self
            .app
            .open_window(size(px(800.), px(500.)), |_, cx| {
                cx.new(|_| Inspect(self.root.clone(), title, result.clone()))
            })
            .unwrap();
        self.app.update_window(reference.into(), |_, w, cx| w.draw(cx).clear(cx)).unwrap();
        result.get()
    }

    fn assert_hidden(&mut self, reason: &str) {
        assert!(self.capture().is_none(), "{reason}");
        self.advance(DELAY);
        assert!(self.capture().is_none(), "{reason}: the card must not reopen without a move");
    }
}

fn sorted_glyphs(mut glyphs: Vec<Bounds<ScaledPixels>>) -> Vec<Bounds<ScaledPixels>> {
    glyphs.sort_by(|a, b| a.left().0.total_cmp(&b.left().0).then(a.top().0.total_cmp(&b.top().0)));
    glyphs
}

fn motion(position: Point<Pixels>, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, ..Default::default() })
}

fn down(position: Point<Pixels>, button: MouseButton) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent { position, button, click_count: 1, ..Default::default() })
}

fn up(position: Point<Pixels>, button: MouseButton) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent { position, button, click_count: 1, ..Default::default() })
}

#[::core::prelude::v1::test]
fn pane_title_timer_requests_redraw_at_the_deadline() {
    run("pane_title_timer_requests_redraw_at_the_deadline", |f, _| {
        let notifications = Rc::new(Cell::new(0));
        let _observer = f.app.update(|cx| {
            let notifications = notifications.clone();
            cx.observe(&f.root, move |_, _| notifications.set(notifications.get() + 1))
        });
        let title = f.title();
        f.send(motion(title, None));
        assert!(f.capture().is_none());
        f.advance(DELAY - Duration::from_millis(1));
        assert!(f.capture().is_none(), "nothing is painted just before the deadline");
        notifications.set(0);
        f.advance(Duration::from_millis(1));
        assert!(notifications.get() > 0, "the hover timer must request a redraw without a forced draw");
        assert!(f.capture().is_some());
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_opens_in_quick_terminal_without_a_drag_pill() {
    assert_card_without_pane_drag(
        "pane_title_card_opens_in_quick_terminal_without_a_drag_pill",
        PaneDrag::QuickTerminal,
    );
}

#[::core::prelude::v1::test]
fn pane_title_card_opens_without_server_move_or_swap() {
    assert_card_without_pane_drag("pane_title_card_opens_without_server_move_or_swap", PaneDrag::UnsupportedServer);
}

fn assert_card_without_pane_drag(name: &str, drag: PaneDrag) {
    run_with_pane_drag(name, drag, |f, drop_queued| {
        let title = f.title();
        let icon = title - point(px(50. - TITLE_ICON_PAD - TITLE_TILE_WIDTH / 2.), px(0.));
        let painted_icon = |f: &mut Fixture| {
            f.app
                .update_window(f.ws.into(), |_, window, cx| {
                    let wash = alpha(f.root.read(cx).interface_theme().text, 0.08);
                    let at = icon.scale(window.scale_factor());
                    let scene = f.probe.capture(window);
                    assert!(
                        !scene
                            .quads
                            .iter()
                            .any(|q| { q.background.as_solid() == Some(wash) && q.bounds.contains(&at) }),
                        "no pill is painted"
                    );
                    scene.glyphs.iter().find(|g| g.bounds.contains(&at)).map(|g| g.tile.tile_id)
                })
                .unwrap()
        };
        let resting_icon = painted_icon(f).expect("the pane has an icon at rest");
        for at in [title, icon] {
            f.send(motion(at, None));
            assert!(f.capture().is_none(), "the card starts with a delay");
            f.advance(DELAY);
            assert!(f.capture().is_some(), "the card opens at {at:?} without a drag pill");
            assert_eq!(painted_icon(f), Some(resting_icon), "hover keeps the pane icon instead of four arrows");
            f.read(|ws| assert!(ws.surface.drag_pill.is_none()));
            f.send(motion(at - point(px(0.), px(HEADER / 2. - 1.)), None));
            f.assert_hidden("blank space on the same header is outside the title and icon");
        }
        f.open();
        f.update(Workspace::open_find);
        assert!(f.capture().is_none(), "Find also hides a card without a drag pill");
        f.advance(DELAY);
        assert!(f.capture().is_none(), "Find prevents the card from reopening");
        f.update(Workspace::close_find);
        f.send(motion(title + point(px(0.), px(65.)), None));
        f.open();
        f.send(down(title, MouseButton::Left));
        f.read(|ws| {
            assert!(ws.surface.drag.is_none(), "the title press doesn't arm a pane drag");
            assert_eq!(ws.chosen_pane(), Some("right"), "an ordinary header press focuses immediately");
            assert_eq!(ws.surface.header_press, Some(title), "the press still arms the window grip in sidebar layout");
        });
        f.assert_hidden("the press closes the card");
        f.send(up(title, MouseButton::Left));
        assert!(!drop_queued());
    });
}

#[::core::prelude::v1::test]
fn pane_title_closes_for_overlays() {
    run("pane_title_closes_for_overlays", |f, _| {
        let title = f.title();
        type Overlay = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let overlays: [(Overlay, Overlay, &str); 3] = [
            (Workspace::open_find, Workspace::close_find, "Find"),
            (
                |ws, w, cx| {
                    ws.command_in(Command::ShowProgramResume, w, cx);
                    assert!(ws.resume_card_for("left"));
                },
                Workspace::close_resume_card,
                "Program Resume",
            ),
            (
                |ws, w, cx| ws.open_palette(crate::palette::Mode::Commands, w, cx),
                |ws, _, cx| {
                    ws.palette = None;
                    cx.notify();
                },
                "command palette",
            ),
        ];
        for (open, close, name) in overlays {
            f.open();
            assert!(f.accessible_title_covers_icon(), "the visible pill is included in the accessible title");
            f.update(open);
            f.capture();
            f.advance(DELAY);
            f.capture();
            f.read(|ws| assert!(ws.surface.title_hover.rest.is_none(), "no title card behind {name}"));
            assert!(!f.accessible_title_covers_icon(), "the hidden pill is not part of the accessible title");
            f.update(|ws, window, cx| {
                assert!(ws.surface.drag_pill.is_none(), "the pill is hidden behind {name}");
                assert!(ws.tiled_drag_handle_at(title, window, cx).is_none(), "no hit behind {name}");
            });
            f.update(close);
            // Clear the prior hover before opening the card for the next overlay.
            f.send(motion(title + point(px(0.), px(80.)), None));
        }
    });
}

#[::core::prelude::v1::test]
fn pane_title_closes_while_the_header_is_still_sliding_out() {
    run("pane_title_closes_while_the_header_is_still_sliding_out", |f, _| {
        let title = f.title();
        f.open();
        f.advance(Duration::from_millis(150));
        f.update(|ws, _, _| {
            ws.settings.pane_headers = HeaderMode::Hidden;
            ws.motion = crate::motion::Style::Snappy;
            let mut closing = Spring::new(0.95, Feel::Quick);
            closing.set(0.0);
            ws.surface.header_shown.insert("right".into(), closing);
        });
        assert!(f.capture().is_none(), "the closing header cannot keep a card open");
        f.update(|ws, window, cx| {
            let pane = ws.painted_bounds("right").unwrap();
            assert!(ws.painted_tiled_bar("right", pane).unwrap().contains(&title));
            assert!(!ws.header_live("right"));
            assert!(ws.surface.drag_pill.is_none());
            assert!(ws.tiled_drag_handle_at(title, window, cx).is_none());
        });
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_keeps_the_pills_click_and_drag() {
    run("pane_title_card_keeps_the_pills_click_and_drag", |f, drop_queued| {
        f.open();
        let title = f.title();
        assert_eq!(f.read(|ws| ws.chosen_pane().map(str::to_owned)).as_deref(), Some("left"));
        f.update(|ws, w, cx| ws.command_in(Command::Leader, w, cx));
        f.send(down(title, MouseButton::Left));
        f.read(|ws| {
            assert!(matches!(ws.surface.drag, Some(Drag::Tiled(_))), "a press on the title arms the pane drag");
            assert!(ws.leader.is_none(), "a title press settles the leader");
        });
        assert!(f.capture().is_none(), "the press closes the card");
        f.send(up(title, MouseButton::Left));
        assert_eq!(f.read(|ws| ws.chosen_pane().map(str::to_owned)).as_deref(), Some("right"));
        f.open();
        let target = f.read(|ws| ws.painted_bounds("left").unwrap());
        let edge = point(target.left() + px(12.), target.center().y);
        f.send(down(title, MouseButton::Left));
        f.send(motion(edge, Some(MouseButton::Left)));
        assert!(f.capture().is_none(), "the pane drag closes the card");
        f.send(up(edge, MouseButton::Left));
        assert!(drop_queued(), "the drag must queue a pane drop");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_reflows_after_title_replacement_and_resize() {
    run("pane_title_card_reflows_after_title_replacement_and_resize", |f, _| {
        let full = "W".repeat(173);
        f.replace_title(&full);
        let wide = f.open();
        assert!(wide.bounds.size.width > px(320.) && wide.bounds.size.width <= px(480.));
        assert!(wide.bounds.left() >= px(0.) && wide.bounds.right() <= px(800.));
        assert_eq!(wide.title_glyphs, full.len(), "the title fits at the wider width");

        f.replace_title("New title");
        let updated = f.capture().expect("the card updates without a fresh hover");
        assert_eq!(updated.title_glyphs, 8);
        assert!(updated.bounds.size.width < wide.bounds.size.width);
        f.replace_title(&full);
        let smaller = size(px(800.), px(150.));
        let scale = f.update(|_, window, _| {
            window.resize(smaller);
            window.scale_factor()
        });
        // Deliver the test window's resize callback with its new bounds and unchanged scale.
        f.app.simulate_window_scale_factor_change(f.ws.into(), scale);
        let shrunk = f.capture().expect("the card stays up when the pointer is still on the title");
        assert!(shrunk.bounds.top() >= px(0.) && shrunk.bounds.bottom() <= smaller.height);
        assert!(shrunk.title_glyphs < wide.title_glyphs, "the smaller window shows only whole rows");
        assert_eq!(shrunk.detail_glyphs.len(), wide.detail_glyphs.len(), "both detail rows survive the resize");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_cleans_paths_before_abbreviating_and_deduplicating() {
    run("pane_title_card_cleans_paths_before_abbreviating_and_deduplicating", |f, _| {
        let cwd = "/home/lab/pro\tject";
        let home = " /home/la\nb ";
        f.update(|ws, _, _| {
            let term = ws.activity.terminals.get_mut("right").unwrap();
            term.cwd = Some(cwd.into());
            term.home = Some(home.into());
        });
        let card = f.open();
        f.assert_details(&card, &["~/project", "Lab Beta"]);
        f.read(|ws| {
            let term = &ws.activity.terminals["right"];
            assert_eq!((term.cwd.as_deref(), term.home.as_deref()), (Some(cwd), Some(home)));
        });
        f.replace_title("Build ~/project");
        let deduped = f.capture().unwrap();
        f.assert_details(&deduped, &["Lab Beta"]);
        assert!(deduped.bounds.size.height < card.bounds.size.height);
        f.replace_title("~/project build");
        let middle = f.capture().unwrap();
        f.assert_details(&middle, &["~/project", "Lab Beta"]);
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_dismisses_on_modifier_press() {
    run("pane_title_card_dismisses_on_modifier_press", |f, _| {
        f.open();
        f.send(PlatformInput::ModifiersChanged(ModifiersChangedEvent {
            modifiers: Modifiers { shift: true, ..Default::default() },
            capslock: Capslock::default(),
        }));
        f.assert_hidden("Shift is still held");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_dismisses_without_consuming_the_wheel() {
    run("pane_title_card_dismisses_without_consuming_the_wheel", |f, _| {
        let card = f.open().bounds;
        let right = f.read(|ws| ws.painted_bounds("right").unwrap());
        let position = card.intersect(&right).center();
        assert!(card.contains(&position) && right.contains(&position));
        let offset = |f: &mut Fixture| {
            f.read(|ws| ws.terminals.get("right").unwrap().pane.terminal().unwrap().scrollbar().unwrap().offset)
        };
        let before = offset(f);
        let scroll = |y| {
            PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Lines(point(0., y)),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            })
        };
        f.send(scroll(0.));
        assert!(f.capture().is_some(), "no displacement leaves the card up");
        f.send(scroll(5.));
        assert!(offset(f) < before, "the wheel reaches the pane under the card");
        f.assert_hidden("wheel scroll");
        f.open();
        f.send(down(position, MouseButton::Left));
        assert!(f.read(|ws| matches!(ws.surface.drag, Some(Drag::Select(_)))), "the card has no hitbox");
        f.send(up(position, MouseButton::Left));
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_dismisses_on_other_input() {
    run("pane_title_card_dismisses_on_other_input", |f, _| {
        let title = f.title();
        let key = KeyDownEvent {
            keystroke: Keystroke::parse("escape").unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        let exits = [
            ("leave the pill", motion(title + point(px(0.), px(65.)), None)),
            ("key press", PlatformInput::KeyDown(key)),
            ("middle press", down(title, MouseButton::Middle)),
            ("window exit", PlatformInput::MouseExited(MouseExitEvent { position: title, ..Default::default() })),
            (
                "file drag",
                PlatformInput::FileDrop(FileDropEvent::Entered {
                    position: title,
                    paths: ExternalPaths(["/lab/sample.txt".into()].into_iter().collect()),
                }),
            ),
        ];
        for (reason, event) in exits {
            f.open();
            f.send(event);
            assert!(f.read(|ws| ws.surface.drag.is_none()), "dismissal must not depend on starting a capture");
            f.assert_hidden(reason);
        }
        f.send(PlatformInput::FileDrop(FileDropEvent::Exited));
        let left = f.read(|ws| ws.painted_bounds("left").unwrap());
        f.send(motion(point(left.right() - px(BTN_INSET + BTN / 2.), title.y), None));
        std::thread::sleep(DELAY);
        assert_eq!(f.capture().unwrap().bounds.size.height, px(24.), "buttons keep their own tooltip");
        f.send(motion(point(left.center().x, title.y), None));
        f.assert_hidden("empty header space");
        f.open();
        f.update(|ws, _, _| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(2);
            let layer = &mut view["windows"][0]["layers"][0];
            layer["blocks"].as_array_mut().unwrap().pop();
            layer["layout"] = json!({"block_id":"left"});
            show_test_snapshot(ws, view);
        });
        f.assert_hidden("the hovered pane closed");
    });
}
