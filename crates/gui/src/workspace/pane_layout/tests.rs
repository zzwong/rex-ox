use ghostty_vt::{Terminal, terminal::Options};
use gpui_kit::{App, AppContext, WindowHandle, px, size};
use rex_core::pane::Pane;
use serde_json::{Value, json};

use super::Workspace;
use crate::{
    motion::Style,
    term::Term,
    workspace::{
        presenters::{Identity, Scope},
        tests::{show_test_snapshot, with_test_workspace},
    },
};

fn view() -> Value {
    json!({"revision": 1, "active_window_id": "main", "windows": [
        {"window_id": "main", "focused_block_id": "left", "layers": [
            {"layer_id": "base", "kind": "tiled", "layout": {"split": {
                "direction": "horizontal", "ratio": 0.4,
                "before": {"block_id": "left"}, "after": {"block_id": "right"},
            }}, "blocks": [{"block_id": "left"}, {"block_id": "right"}]},
            {"layer_id": "stays", "kind": "floating", "bounds": [0.1, 0.15, 0.35, 0.3],
                "layout": {"block_id": "near"}, "blocks": [{"block_id": "near"}]},
            {"layer_id": "lent", "kind": "floating", "bounds": [0.6, 0.25, 0.3, 0.4],
                "layout": {"block_id": "far"}, "blocks": [{"block_id": "far"}]},
        ]},
        {"window_id": "other", "focused_block_id": "other-pane", "layers": [
            {"layer_id": "base", "kind": "tiled", "layout": {"block_id": "other-pane"},
                "blocks": [{"block_id": "other-pane"}]},
        ]},
    ]})
}

fn draw(handle: WindowHandle<Workspace>, cx: &mut App) {
    cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

fn ready_pane() -> Term {
    let tty = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 0 }).unwrap();
    let mut term = Term::new(Pane::for_terminal(tty).unwrap());
    term.requested = Some((20, 4));
    term
}

fn layer_scope() -> Scope {
    Scope::Layer { tab: "main".into(), layer: "lent".into(), block: "far".into() }
}

#[test]
fn the_main_stage_removes_only_the_lent_float() {
    with_test_workspace(module_path!(), "the_main_stage_removes_only_the_lent_float", |handle, cx| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.resize(size(px(960.), px(600.)));
            window.bounds_changed(cx);
        })
        .unwrap();
        handle
            .update(cx, |ws, _, _| {
                ws.motion = Style::Snappy;
                show_test_snapshot(ws, view());
                for id in ["left", "right", "near", "far"] {
                    ws.terms.insert(id.into(), ready_pane());
                }
            })
            .unwrap();
        draw(handle, cx);
        let ws = handle.read(cx).unwrap();
        let before = ws.surface.placement.clone();
        let point = before.bounds_of("far").unwrap().center();
        assert_eq!(ws.pane_under(point), Some("far"));
        assert!(ws.settling.contains_key("far"));

        handle
            .update(cx, |ws, _, _| {
                ws.settling.clear();
                let identity = Identity::new(ws.incarnation(), ws.endpoint(), ws.shown_id());
                assert!(ws.presenters.assign(layer_scope(), identity, ws.displayed.snapshot()).is_some());
            })
            .unwrap();
        draw(handle, cx);
        let ws = handle.read(cx).unwrap();
        assert!(ws.surface.placement.bounds_of("far").is_none(), "a lent float must not be placed");
        assert_eq!(ws.pane_under(point), Some("right"));
        assert!(ws.surface.ghosts.is_empty());
        assert!(!ws.surface.painted_grids.contains_key("far"));
        let mut candidates: Vec<_> = ws.settling.keys().map(String::as_str).collect();
        candidates.sort_unstable();
        assert_eq!(candidates, ["left", "near", "right"]);
        let mut expected = before;
        expected.panes.retain(|(block, _)| block != "far");
        expected.floats.retain(|float| float.layer != "lent");
        assert_eq!(ws.surface.placement, expected);
    });
}

#[test]
fn explicit_stage_scope() {
    with_test_workspace(module_path!(), "explicit_stage_scope", |handle, cx| {
        handle
            .update(cx, |ws, _, _| {
                ws.motion = Style::Off;
                show_test_snapshot(ws, view());
            })
            .unwrap();

        for (scope, tab, pane) in [
            (Scope::Tab("other".into()), Some("other"), Some("other-pane")),
            (layer_scope(), Some("main"), Some("far")),
            (Scope::Tab("missing".into()), None, None),
        ] {
            handle.update(cx, |ws, _, _| ws.stage_scope = Some(scope)).unwrap();
            draw(handle, cx);
            let ws = handle.read(cx).unwrap();
            assert_eq!(ws.snapshot().active_window_id(), Some("main"));
            assert_eq!(ws.surface.stage_window.as_deref(), tab);
            assert_eq!(ws.stage_focused_block(), pane);
            assert_eq!(ws.pane_under(ws.surface.stage_area.center()), pane);
            assert!(ws.surface.placement.floats.is_empty(), "the layer must not become a floating card");
            assert!(ws.surface.placement.dividers.is_empty());
            assert!(ws.surface.float_shelf.slots().is_empty());
            let expected: Vec<_> = pane.into_iter().map(|block| (block.to_owned(), ws.surface.stage_area)).collect();
            assert_eq!(ws.surface.placement.panes, expected);
        }
    });
}
