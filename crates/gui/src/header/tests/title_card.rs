use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use gpui_kit::{HeadlessAppContext, PlatformInput};
use serde_json::json;

use super::*;
use crate::{
    marks::test_scene::SceneProbe,
    settings::{NotificationPosition, ToolbarBehavior, ToolbarLayout},
    tooltip::DELAY,
    workspace::tests::{
        hold_test_root, install_test_mirror, install_title_card_test_peer, pin_test_quick_tab, send_ime_text,
        show_link_prompt, show_test_snapshot, test_workspace_child, test_workspace_root,
    },
};

const ORIGINAL: &str = "Build output";

struct Fixture {
    app: HeadlessAppContext,
    ws: WindowHandle<Workspace>,
    /// The window under the pointer: the workspace's, or one presenting its tab.
    window: AnyWindowHandle,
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
    let mut f = Fixture { app, ws, window: ws.into(), root, probe };
    f.update(|ws, window, cx| {
        window.activate_window();
        ws.surface.window_active = true;
        ws.surface.focus.focus(window, cx);
        assert_eq!(ws.pane_host_label("right"), Some("Lab Beta"));
    });
    f.app.run_until_parked();
    assert!(f.update(|_, window, _| window.is_window_active()));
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
            .update_window(self.window, |_, window, cx| {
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
                    detail_glyphs: glyphs(theme.muted).collect(),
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
        assert!(!glyphs.is_empty());
        assert_eq!(card.detail_glyphs.len(), glyphs.len());
        let mut unmatched = card.detail_glyphs.clone();
        for expected in glyphs {
            // The recorded quad is snapped, so its text origin can differ by a device pixel.
            let coordinates = |r: &Bounds<ScaledPixels>| [r.left().0, r.right().0, r.top().0, r.bottom().0];
            let near = |r: &Bounds<ScaledPixels>| {
                coordinates(r).into_iter().zip(coordinates(&expected)).all(|(a, b)| (a - b).abs() <= 1.0)
            };
            let found = unmatched.iter().position(near);
            unmatched.swap_remove(found.unwrap_or_else(|| panic!("no glyph at {expected:?} in {unmatched:?}")));
        }
    }

    fn send(&mut self, event: PlatformInput) {
        self.app.update_window(self.window, |_, window, cx| window.dispatch_event(event, cx)).unwrap();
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

    fn change_tab(&mut self, change: impl FnOnce(&mut serde_json::Value)) {
        self.update(|ws, _, cx| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(view["revision"].as_u64().unwrap() + 1);
            change(&mut view["windows"][0]);
            show_test_snapshot(ws, view);
            cx.notify();
        });
    }

    fn replace_title(&mut self, text: &str) {
        self.change_tab(|tab| tab["layers"][0]["blocks"][1]["label"] = json!(text));
    }

    fn count_redraws(&mut self) -> (Rc<Cell<usize>>, Subscription) {
        let redraws = Rc::new(Cell::new(0));
        let count = redraws.clone();
        let observer = self.app.update(|cx| cx.observe(&self.root, move |_, _| count.set(count.get() + 1)));
        (redraws, observer)
    }

    fn focus_other_window(&mut self, pointer: Point<Pixels>) {
        let other = self.app.open_window(size(px(200.), px(200.)), |_, cx| cx.new(|_| Empty)).unwrap();
        self.app.update_window(other.into(), |_, window, _| window.activate_window()).unwrap();
        self.app.run_until_parked();
        assert!(!self.app.update_window(self.window, |_, window, _| window.is_window_active()).unwrap());
        // The test platform puts the mouse at the origin when activation changes; a desktop leaves it alone.
        self.send(wheel(pointer, 0.));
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

    /// Whether the last frame painted the drag pill around the title.
    fn pill_painted(&mut self) -> bool {
        let title = self.title();
        self.app
            .update_window(self.window, |_, window, cx| {
                let wash = alpha(self.root.read(cx).interface_theme().text, 0.08);
                let at = title.scale(window.scale_factor());
                let quads = self.probe.capture(window).quads;
                quads.iter().any(|q| q.background.as_solid() == Some(wash) && q.bounds.contains(&at))
            })
            .unwrap()
    }

    /// Composes and commits over an open card, with no key press.
    fn assert_ime_hides(&mut self, open: impl Fn(&mut Self)) {
        for (text, commit) in [("に", false), ("日本", true)] {
            open(self);
            self.app.update(|cx| send_ime_text(self.window, text, commit, cx));
            self.assert_hidden(if commit { "input method commit" } else { "input method preedit" });
        }
        open(self);
        self.app.update(|cx| send_ime_text(self.window, "", false, cx));
        assert!(self.capture().is_some(), "an empty preedit is not typing");
    }

    fn assert_hidden(&mut self, reason: &str) {
        assert!(self.capture().is_none(), "{reason}");
        self.advance(DELAY);
        assert!(self.capture().is_none(), "{reason}: the card must not reopen without a move");
    }
}

fn motion(position: Point<Pixels>, pressed_button: Option<MouseButton>) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, ..Default::default() })
}

fn down(position: Point<Pixels>, button: MouseButton) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent { position, button, click_count: 1, ..Default::default() })
}

fn wheel(position: Point<Pixels>, lines: f32) -> PlatformInput {
    PlatformInput::Scroll(ScrollEvent {
        position,
        delta: ScrollDelta::Lines(point(0., lines)),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    })
}

fn key(key: &'static str) -> PlatformInput {
    PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke::parse(key).unwrap(),
        is_held: false,
        prefer_character_input: false,
    })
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
        assert!(f.capture().is_some(), "Find in the other pane leaves the title uncovered");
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
fn pane_title_card_hides_only_under_an_overlay_that_covers_it() {
    run("pane_title_card_hides_only_under_an_overlay_that_covers_it", |f, _| {
        let title = f.title();
        type Overlay = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let overlays: [(Overlay, Overlay, &str, bool); 3] = [
            (Workspace::open_find, Workspace::close_find, "Find", false),
            (
                |ws, w, cx| {
                    ws.command_in(Command::ShowProgramResume, w, cx);
                    assert!(ws.resume_card_for("left"));
                },
                Workspace::close_resume_card,
                "Program Resume",
                false,
            ),
            (
                |ws, w, cx| ws.open_palette(crate::palette::Mode::Commands, w, cx),
                |ws, _, cx| {
                    ws.palette = None;
                    cx.notify();
                },
                "command palette",
                true,
            ),
        ];
        for (open, close, name, covers) in overlays {
            f.open();
            assert!(f.accessible_title_covers_icon(), "the visible pill is included in the accessible title");
            f.update(open);
            f.capture();
            f.advance(DELAY);
            f.capture();
            // The card's painted ground can match an overlay's, so ask for the rest instead.
            f.read(|ws| assert_eq!(ws.surface.title_hover.rest.is_none(), covers, "{name}"));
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
        assert!(f.pill_painted());
        let title = f.title();
        assert_eq!(f.read(|ws| ws.chosen_pane().map(str::to_owned)).as_deref(), Some("left"));
        f.update(|ws, w, cx| ws.command_in(Command::Leader, w, cx));
        f.send(down(title, MouseButton::Left));
        f.read(|ws| {
            assert!(matches!(ws.surface.drag, Some(Drag::Tiled(_))), "a press on the title arms the pane drag");
            assert!(ws.leader.is_none(), "a title press settles the leader");
        });
        assert!(f.capture().is_none(), "the press closes the card");
        assert!(f.pill_painted(), "the pill stays while the button is down");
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
        // The test platform puts the mouse at the origin on a resize.
        let shrunk = f.open();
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
        let title = f.title();
        f.send(wheel(title, 0.));
        assert!(f.capture().is_some(), "no displacement on the title leaves the card up");
        f.send(wheel(title, 5.));
        f.assert_hidden("wheel scroll on the title");
        f.open();
        f.send(wheel(position, 0.));
        f.assert_hidden("a still wheel event off the title");
        f.open();
        f.send(wheel(position, 5.));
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
        let exits = [
            ("leave the pill", motion(title + point(px(0.), px(65.)), None)),
            ("key press", key("escape")),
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

#[::core::prelude::v1::test]
fn pane_title_card_hides_under_a_notice() {
    run("pane_title_card_hides_under_a_notice", |f, _| {
        // The notice starts below the middle of the header.
        let title = f.title() + point(px(0.), px(BTN / 2. - 2.));
        f.send(motion(title, None));
        f.advance(DELAY);
        assert!(f.capture().is_some());
        f.update(|ws, _, cx| {
            ws.settings.notification_position = NotificationPosition::TopRight;
            ws.toast("Synthetic notice ".repeat(12), false);
            cx.notify();
        });
        f.assert_hidden("the notice covers the title under a still pointer");
        f.send(motion(title + point(px(1.), px(0.)), None));
        f.assert_hidden("the pointer is on the notice");
        f.update(|ws, _, cx| ws.dismiss_toast(cx));
        f.open();
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_hides_under_the_link_prompt() {
    run("pane_title_card_hides_under_the_link_prompt", |f, _| {
        let title = f.title();
        f.open();
        f.update(|_, window, cx| show_link_prompt(window, cx));
        f.assert_hidden("the prompt's backdrop covers the title under a still pointer");
        f.send(motion(title + point(px(1.), px(0.)), None));
        f.assert_hidden("the pointer moves on the backdrop");
        f.send(down(title, MouseButton::Left));
        f.send(up(title, MouseButton::Left));
        f.update(|ws, window, _| {
            assert!(window.has_active_prompt(), "a click on the backdrop leaves the prompt up");
            assert_eq!(ws.chosen_pane(), Some("left"), "the click doesn't reach the pane under the backdrop");
        });
        f.send(key("escape"));
        assert!(!f.update(|_, window, _| window.has_active_prompt()));
        f.open();
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_closes_for_an_input_method() {
    run("pane_title_card_closes_for_an_input_method", |f, _| {
        f.assert_ime_hides(|f| drop(f.open()));
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_ends_with_the_stage() {
    run("pane_title_card_ends_with_the_stage", |f, _| {
        f.open();
        f.update(|ws, _, cx| {
            hold_test_root(ws, false, "Lab Beta");
            cx.notify();
        });
        f.capture();
        f.read(|ws| assert!(ws.surface.title_hover.rest.is_none(), "a stage that stopped drawing keeps no timer"));
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_waits_for_the_rename_field_to_close() {
    run("pane_title_card_waits_for_the_rename_field_to_close", |f, _| {
        let title = f.title();
        f.open();
        f.update(|ws, w, cx| ws.start_rename(crate::rename::Target::Pane("right".into()), w, cx));
        f.assert_hidden("the field opens under a still pointer");
        f.send(motion(title + point(px(1.), px(0.)), None));
        f.assert_hidden("the pointer moves on the title being renamed");
        f.update(|ws, w, cx| ws.finish_rename(false, w, cx));
        f.open();
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_needs_an_active_window() {
    run("pane_title_card_needs_an_active_window", |f, _| {
        let title = f.title();
        f.open();
        f.focus_other_window(title);
        f.assert_hidden("focus leaves with the card up");
        f.update(|_, w, _| w.activate_window());
        f.app.run_until_parked();
        f.send(motion(title + point(px(0.), px(80.)), None));
        f.send(motion(title, None));
        f.advance(DELAY / 2);
        f.focus_other_window(title);
        f.assert_hidden("focus leaves during the delay");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_follows_a_title_that_shrinks_away() {
    run("pane_title_card_follows_a_title_that_shrinks_away", |f, _| {
        f.replace_title(&"W".repeat(40));
        let far = f.title() + point(px(95.), px(0.));
        f.send(motion(far, None));
        f.advance(DELAY);
        assert!(f.capture().is_some(), "the long title reaches the pointer");
        f.replace_title("W");
        f.assert_hidden("the short title ends before the pointer");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_opens_over_the_whole_pill() {
    run("pane_title_card_opens_over_the_whole_pill", |f, _| {
        let pane = f.read(|ws| ws.painted_bounds("right").unwrap());
        // Inside the pill's left end, before the icon's slot.
        let edge = pane.origin + point(px(PILL_INSET + 0.5), px(HEADER / 2.));
        let below_icon = pane.origin + point(px(TITLE_ICON_PAD + 1.), px(HEADER / 2. + BTN / 2. - 1.));
        for at in [edge, below_icon] {
            f.send(motion(at, None));
            f.capture();
            f.read(|ws| assert!(ws.surface.drag_pill.is_some(), "the pill shows at {at:?}"));
            f.advance(DELAY);
            assert!(f.capture().is_some(), "the card opens at {at:?}");
            f.send(motion(pane.center(), None));
            f.assert_hidden("off the pill");
        }
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_opens_over_a_zoomed_pane() {
    run("pane_title_card_opens_over_a_zoomed_pane", |f, _| {
        f.change_tab(|tab| tab["zoomed_block_id"] = json!("right"));
        f.capture();
        assert!(f.read(|ws| ws.painted_bounds("right").unwrap()).size.width > px(700.));
        let card = f.open();
        f.assert_details(&card, &["~/project", "Lab Beta"]);
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_opens_over_a_floating_pane() {
    run("pane_title_card_opens_over_a_floating_pane", |f, drop_queued| {
        let covered = f.title();
        f.change_tab(|tab| {
            let block = tab["layers"][0]["blocks"].as_array_mut().unwrap().pop().unwrap();
            tab["layers"][0]["layout"] = json!({"block_id":"left"});
            tab["layers"].as_array_mut().unwrap().push(json!({"layer_id":"float", "kind":"floating",
                "bounds":[0.05, 0.0, 0.6, 0.6], "layout":{"block_id":"right"}, "blocks":[block]}));
        });
        f.capture();
        let title = f.title();
        assert_ne!(title, covered);
        let card = f.open();
        f.assert_details(&card, &["~/project", "Lab Beta"]);
        let left = f.read(|ws| ws.painted_bounds("left").unwrap());
        f.send(motion(point(title.x + px(150.), left.top() + px(HEADER / 2.)), None));
        f.assert_hidden("blank space in the floating header, above the tiled pane's own");
        f.open();
        f.send(down(title, MouseButton::Left));
        f.assert_hidden("the press closes the card");
        f.send(up(title, MouseButton::Left));
        assert!(!drop_queued());
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_opens_in_a_tab_window() {
    run("pane_title_card_opens_in_a_tab_window", |f, _| {
        f.window = f.update(|ws, _, cx| ws.open_test_presenter("w", cx));
        f.app.update_window(f.window, |_, window, _| window.activate_window()).unwrap();
        f.app.run_until_parked();
        assert!(f.app.update_window(f.window, |_, window, _| window.is_window_active()).unwrap());
        let key_of = f.update(|ws, _, _| crate::workspace::SurfaceKey::Presenter(ws.presented_tab("w").unwrap()));
        f.capture();
        // The pane is too narrow here to show more than its icon.
        let icon = point(px(TITLE_ICON_PAD + TITLE_TILE_WIDTH / 2.), px(HEADER / 2.));
        let title = f.update(|ws, _, _| {
            ws.with_surface(key_of, |ws| ws.painted_bounds("right").unwrap().origin + icon).unwrap()
        });
        let away = title + point(px(0.), px(65.));
        let shift = PlatformInput::ModifiersChanged(ModifiersChangedEvent {
            modifiers: Modifiers { shift: true, ..Default::default() },
            capslock: Capslock::default(),
        });
        let exits = [
            ("leaving the title", motion(away, None)),
            ("key press", key("a")),
            ("modifier press", shift),
            ("middle press", down(title, MouseButton::Middle)),
            ("wheel scroll", wheel(title, 5.)),
            ("still wheel event off the title", wheel(away, 0.)),
            ("window exit", PlatformInput::MouseExited(MouseExitEvent { position: title, ..Default::default() })),
        ];
        let open = |f: &mut Fixture| {
            f.send(motion(title, None));
            assert!(f.capture().is_none(), "the card starts with a delay");
            f.advance(DELAY);
            let card = f.capture().expect("the card opens in the tab's window");
            f.assert_details(&card, &["~/project", "Lab Beta"]);
        };
        for (reason, event) in exits {
            open(f);
            f.send(event);
            f.assert_hidden(reason);
        }
        f.assert_ime_hides(open);
        f.send(motion(away, None));
        open(f);
        f.focus_other_window(title);
        f.assert_hidden("focus leaves the tab's window");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_requests_no_spare_redraws() {
    // Without a drag pill, only the card can ask for a redraw inside one header.
    run_with_pane_drag("pane_title_card_requests_no_spare_redraws", PaneDrag::UnsupportedServer, |f, _| {
        let title = f.title();
        let text = title + point(px(0.), px(120.));
        let (redraws, _observer) = f.count_redraws();
        f.send(motion(text, None));
        for step in 1..4 {
            f.send(key("shift-a"));
            f.advance(DELAY);
            redraws.set(0);
            f.send(motion(text + point(px(step as f32), px(0.)), None));
            f.advance(DELAY);
            assert_eq!(redraws.get(), 0, "a move over the terminal after typing");
        }

        let blank = title - point(px(0.), px(HEADER / 2. - 1.));
        f.send(motion(blank, None));
        f.advance(DELAY);
        redraws.set(0);
        f.send(motion(title, None));
        f.advance(DELAY / 2);
        f.send(motion(blank, None));
        f.advance(2 * DELAY);
        assert_eq!(redraws.get(), 0, "crossing the title inside the delay");

        f.send(motion(title, None));
        f.advance(DELAY);
        assert_eq!(redraws.get(), 1, "the delay ends on the title");
        f.advance(Duration::from_secs(1));
        assert!(f.capture().is_some());
        f.advance(Duration::from_secs(1));
        redraws.set(0);
        f.send(motion(title + point(px(1.), px(0.)), None));
        f.advance(Duration::from_secs(5));
        assert_eq!(redraws.get(), 0, "a settled card");
        assert!(f.capture().is_some());
        f.send(motion(blank, None));
        assert_eq!(redraws.get(), 1, "the card comes down");

        f.open();
        redraws.set(0);
        f.send(wheel(text, 0.));
        assert_eq!(redraws.get(), 1, "a still wheel event off the title takes the card down");
    });
}

#[::core::prelude::v1::test]
fn pane_title_card_does_not_repeat_the_host() {
    run("pane_title_card_does_not_repeat_the_host", |f, _| {
        f.replace_title("Build · Lab Beta");
        let card = f.open();
        f.assert_details(&card, &["~/project"]);
        f.replace_title("Build CollabLab Beta");
        let card = f.capture().unwrap();
        f.assert_details(&card, &["~/project", "Lab Beta"]);
    });
}
