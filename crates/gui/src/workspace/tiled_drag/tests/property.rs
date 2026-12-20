use std::collections::BTreeMap;

use serde_json::Value;

use super::*;
use crate::property::{SplitMix64, check, seeds};

const SUITE: &str = "tiled drops";
const MARKER: &str = "fixture.after-drop";

fn fixture_block(id: &str) -> Value {
    json!({"block_id": id, "owner": "fixture", "flavor": "fixture.placeholder"})
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Horizontal,
    Vertical,
}
use Axis::*;

impl Axis {
    fn name(self) -> &'static str {
        match self {
            Horizontal => "horizontal",
            Vertical => "vertical",
        }
    }
}

#[derive(Clone, Debug)]
enum Tree {
    Leaf(String),
    Split { id: usize, axis: Axis, ratio: u8, children: Box<[Tree; 2]> },
}

impl Tree {
    fn generate(ids: &[String], depth: usize, next: &mut usize, rng: &mut SplitMix64) -> Self {
        if ids.len() == 1 {
            return Self::Leaf(ids[0].clone());
        }
        let mid = (ids.len() + rng.index(2)) / 2;
        let id = *next;
        *next += 1;
        Self::Split {
            id,
            axis: if depth.is_multiple_of(2) { Horizontal } else { Vertical },
            ratio: [23, 42, 68, 77][rng.index(4)],
            children: Box::new([
                Self::generate(&ids[..mid], depth + 1, next, rng),
                Self::generate(&ids[mid..], depth + 1, next, rng),
            ]),
        }
    }

    fn layout(&self) -> Value {
        match self {
            Self::Leaf(id) => json!({"block_id": id}),
            Self::Split { axis, ratio, children, .. } => json!({"split": {
                "direction": axis.name(), "ratio": f64::from(*ratio) / 100.,
                "before": children[0].layout(), "after": children[1].layout(),
            }}),
        }
    }

    fn leaves(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf(id) => out.push(id.clone()),
            Self::Split { children, .. } => children.iter().for_each(|child| child.leaves(out)),
        }
    }

    fn view(&self, revision: u64) -> Value {
        let mut ids = Vec::new();
        self.leaves(&mut ids);
        let blocks: Vec<_> = ids.iter().map(|id| fixture_block(id)).collect();
        json!({"session_id": "s", "revision": revision, "active_window_id": "w", "windows": [{
            "window_id": "w", "focused_block_id": ids[0], "layers": [{
                "layer_id": "base", "kind": "tiled", "layout": self.layout(), "blocks": blocks,
            }],
        }]})
    }

    fn splits(&self, out: &mut BTreeMap<usize, (Axis, u8)>) {
        if let Self::Split { id, axis, ratio, children } = self {
            assert!(out.insert(*id, (*axis, *ratio)).is_none());
            children.iter().for_each(|child| child.splits(out));
        }
    }

    fn edge_leaf(&self, child: usize) -> &str {
        match self {
            Self::Leaf(id) => id,
            Self::Split { children, .. } => children[child].edge_leaf(child),
        }
    }

    fn dividers(&self, origin: [f32; 2], extent: [f32; 2], gap: f32, out: &mut Vec<ModelDivider>) {
        if let Self::Split { axis, ratio, children, .. } = self {
            let dim = usize::from(*axis == Vertical);
            let usable = extent[dim] - gap;
            let ratio = f32::from(*ratio) / 100.;
            let before = (usable * ratio).round();
            let position = origin[dim] + before;
            let mut first_extent = extent;
            first_extent[dim] = before;
            children[0].dividers(origin, first_extent, gap, out);
            out.push(ModelDivider {
                before: children[0].edge_leaf(1).into(),
                after: children[1].edge_leaf(0).into(),
                axis: *axis,
                ratio,
                position,
            });
            let mut second_origin = origin;
            second_origin[dim] = position + gap;
            let mut second_extent = extent;
            second_extent[dim] = usable - before;
            children[1].dividers(second_origin, second_extent, gap, out);
        }
    }

    fn parent_of(&self, leaf: &str) -> Option<usize> {
        let Self::Split { id, children, .. } = self else { return None };
        if children.iter().any(|child| matches!(child, Self::Leaf(name) if name == leaf)) {
            Some(*id)
        } else {
            children.iter().find_map(|child| child.parent_of(leaf))
        }
    }

    fn rewrite(self, edit: &impl Fn(String) -> Option<Self>) -> Option<Self> {
        match self {
            Self::Leaf(id) => edit(id),
            Self::Split { id, axis, ratio, children } => {
                let [before, after] = *children;
                match (before.rewrite(edit), after.rewrite(edit)) {
                    (Some(before), Some(after)) => {
                        Some(Self::Split { id, axis, ratio, children: Box::new([before, after]) })
                    }
                    (Some(child), None) | (None, Some(child)) => Some(child),
                    (None, None) => None,
                }
            }
        }
    }
}

struct ModelDivider {
    before: String,
    after: String,
    axis: Axis,
    ratio: f32,
    position: f32,
}

#[derive(Clone, Copy, Debug)]
enum Spot {
    Left,
    Right,
    Top,
    Bottom,
    Middle,
}
use Spot::*;

impl Spot {
    fn relative(self) -> (f32, f32) {
        match self {
            Left => (0.12, 0.5),
            Right => (0.88, 0.5),
            Top => (0.5, 0.12),
            Bottom => (0.5, 0.88),
            Middle => (0.5, 0.5),
        }
    }

    fn split(self) -> Option<(Axis, bool)> {
        match self {
            Left => Some((Horizontal, true)),
            Right => Some((Horizontal, false)),
            Top => Some((Vertical, true)),
            Bottom => Some((Vertical, false)),
            Middle => None,
        }
    }

    fn request(self, source: &str, target: &str) -> Value {
        match self.split() {
            Some((axis, before)) => json!({"method": "session.move_block", "payload": {
                "session_id": "s", "block_id": source, "anchor_block_id": target,
                "direction": axis.name(), "side": if before { "before" } else { "after" }, "ratio": 0.5,
            }}),
            None => json!({"method": "session.swap_blocks", "payload": {
                "session_id": "s", "block_id": source, "other_block_id": target,
            }}),
        }
    }

    fn apply(self, tree: Tree, source: &str, target: &str, next: usize) -> Tree {
        if let Some((axis, before)) = self.split() {
            tree.rewrite(&|id| (id != source).then_some(Tree::Leaf(id)))
                .unwrap()
                .rewrite(&|id| {
                    if id != target {
                        return Some(Tree::Leaf(id));
                    }
                    let mut children = [Tree::Leaf(source.into()), Tree::Leaf(id)];
                    if !before {
                        children.swap(0, 1);
                    }
                    Some(Tree::Split { id: next, axis, ratio: 50, children: Box::new(children) })
                })
                .unwrap()
        } else {
            tree.rewrite(&|id| {
                Some(Tree::Leaf(if id == source {
                    target.into()
                } else if id == target {
                    source.into()
                } else {
                    id
                }))
            })
            .unwrap()
        }
    }
}

fn layout(view: &Value) -> &Value {
    &view["windows"][0]["layers"][0]["layout"]
}

fn bounded<T>(
    rt: &Runtime,
    seed: u64,
    trace: &impl std::fmt::Debug,
    expected: &impl std::fmt::Debug,
    future: impl std::future::Future<Output = T>,
) -> T {
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), future).await }).unwrap_or_else(|_| {
        panic!("{SUITE}, seed {seed}, executed prefix: {trace:?}\nexpected: {expected:?}\nactual: peer stalled")
    })
}

#[derive(Clone, Copy, Debug)]
enum ReleaseCheck {
    Valid,
    SelfDrop,
    Stale,
    AnchorVanished,
}

#[test]
fn property_tiled_drops() {
    let blocks = json!([fixture_block("target"), fixture_block("source")]);
    with_drag_app("property::property_tiled_drops", Some(blocks), |window, app, rx, _, _, (rt, peer)| {
        app.update(|cx| {
            cx.update_window(window.into(), |_, w, cx| {
                w.resize(size(px(2400.), px(1400.)));
                w.bounds_changed(cx);
            })
            .unwrap();
            window
                .update(cx, |ws, _, _| {
                    ws.motion = crate::motion::Style::Off;
                    ws.settings.focus_follows_mouse = false;
                    ws.settings.autobalance_splits = true;
                })
                .unwrap();
        });
        let mut revision = 1;
        for seed in seeds(16) {
            // The generated tree is a fresh baseline, not a resize caused by
            // opening panes in the previous seed's tab.
            app.update(|cx| window.update(cx, |ws, _, _| ws.autobalance = Default::default()).unwrap());
            let mut rng = SplitMix64(seed);
            let mut ids: Vec<_> = (0..2 + rng.index(7)).map(|n| format!("pane-{n}")).collect();
            rng.shuffle(&mut ids);
            let mut next = 0;
            let mut tree = Tree::generate(&ids, rng.index(2), &mut next, &mut rng);
            let mut spots = [Left, Right, Top, Bottom, Middle];
            rng.shuffle(&mut spots);
            let mut trace = Vec::new();
            let mut modes = vec![ReleaseCheck::Valid; spots.len()];
            modes.extend([ReleaseCheck::SelfDrop, ReleaseCheck::Stale, ReleaseCheck::AnchorVanished]);
            for (index, mode) in modes.into_iter().enumerate() {
                let spot = spots[index % spots.len()];
                let selected = rng.index(ids.len());
                let source = &ids[selected];
                let anchor = if matches!(mode, ReleaseCheck::SelfDrop) {
                    source
                } else {
                    &ids[(selected + 1 + rng.index(ids.len() - 1)) % ids.len()]
                };
                trace.push((mode, spot, source, anchor));
                revision += 1;
                let mut before = tree.view(revision);
                // A tiled drag starts on an unfocused pane when there are several.
                before["windows"][0]["focused_block_id"] = json!(ids[(selected + 1) % ids.len()]);
                let ctl = app.update(|cx| {
                    window.update(cx, |state, _, _| state.on_view(before.clone())).unwrap();
                    draw(window, cx);
                    let state = window.read(cx).unwrap();
                    let src = state.painted_bounds(source).unwrap();
                    let dst = state.painted_bounds(anchor).unwrap();
                    let start = src.origin + at(17., crate::header::HEADER / 2.0);
                    let (x, y) = spot.relative();
                    let end = dst.origin + at(dst.size.width.as_f32() * x, dst.size.height.as_f32() * y);
                    let ctl = state.installed_control().unwrap().clone();
                    window
                        .update(cx, |ws, w, cx| {
                            check(SUITE, seed, ("arm", &trace, src), true, ws.arm_tiled_drag(source.clone(), start));
                            ws.move_tiled_drag(end, Some(MouseButton::Left), w, cx);
                            check(
                                SUITE,
                                seed,
                                ("capture", &trace, src, dst),
                                true,
                                matches!(&ws.surface.drag, Some(Drag::Tiled(c)) if c.started),
                            );
                            let release_valid = matches!(mode, ReleaseCheck::Valid | ReleaseCheck::AnchorVanished);
                            let Some(Drag::Tiled(capture)) = &ws.surface.drag else { unreachable!() };
                            let target = ws.tiled_target(capture, end, w);
                            check(
                                SUITE,
                                seed,
                                ("before release", &trace, capture.area, ws.surface.stage_area),
                                (true, true),
                                (w.is_window_active(), ws.tiled_capture_current(capture)),
                            );
                            check(
                                SUITE,
                                seed,
                                ("hit test", &trace, src, dst, end, &target, ws.surface.stage_area),
                                release_valid || matches!(mode, ReleaseCheck::Stale),
                                target.is_some(),
                            );
                            if matches!(mode, ReleaseCheck::Stale) {
                                let Some(Drag::Tiled(c)) = &mut ws.surface.drag else { unreachable!() };
                                c.connection -= 1;
                            }
                            // Call the captured release with the stage under the pointer. The
                            // synthetic window is bigger than the test platform's display.
                            let PlatformInput::MouseUp(event) = up(end) else { unreachable!() };
                            check(SUITE, seed, ("release", &trace), true, ws.release_tiled_drag(&event, true, w, cx));
                        })
                        .unwrap();
                    check(SUITE, seed, &trace, layout(&before), layout(window.read(cx).unwrap().snapshot().raw()));
                    ctl
                });
                let job = match rx.try_recv() {
                    Ok(Ordered::PaneDrop(job)) => Some(job),
                    Err(tokio::sync::mpsc::error::TryRecvError::Empty) => None,
                    Ok(Ordered::Call(method, payload)) => {
                        panic!("{SUITE}, seed {seed}, {trace:?}: unexpected ordered call {method} {payload}")
                    }
                    Ok(Ordered::Focus { call, .. }) => {
                        panic!(
                            "{SUITE}, seed {seed}, {trace:?}: unexpected ordered focus {} {}",
                            call.method(),
                            call.into_payload()
                        )
                    }
                    Ok(job) => panic!(
                        "{SUITE}, seed {seed}, {trace:?}: unexpected ordered job {:?}",
                        std::mem::discriminant(&job)
                    ),
                    Err(error) => panic!("{SUITE}, seed {seed}, {trace:?}: {error}"),
                };
                let valid_release = matches!(mode, ReleaseCheck::Valid | ReleaseCheck::AnchorVanished);
                check(SUITE, seed, ("enqueue", &trace, &before), valid_release, job.is_some());
                if !valid_release {
                    continue;
                }
                let job = job.unwrap();
                let (reply_tx, mut reply_rx) = tokio::sync::mpsc::unbounded_channel();
                let worker = {
                    let ctl = ctl.clone();
                    rt.spawn(async move { job.run(&ctl, &reply_tx, 12).await })
                };
                let mut preflight = before.clone();
                if matches!(mode, ReleaseCheck::AnchorVanished) {
                    preflight = tree
                        .clone()
                        .rewrite(&|id| (id != *anchor).then_some(Tree::Leaf(id)))
                        .unwrap()
                        .view(revision + 1);
                }
                let expected = json!({"method": "session.view", "payload": {"session_id": "s"}});
                let req = bounded(rt, seed, &trace, &expected, next_request(peer));
                check(SUITE, seed, &trace, expected, json!({"method": req["method"], "payload": req["payload"]}));
                bounded(rt, seed, &trace, &"send preflight reply", reply(peer, req["id"].clone(), preflight));
                if matches!(mode, ReleaseCheck::AnchorVanished) {
                    bounded(rt, seed, &trace, &"reject vanished anchor", worker).unwrap();
                    check(SUITE, seed, &trace, true, reply_rx.try_recv().is_err());
                } else {
                    let ready = bounded(rt, seed, &trace, &"GUI authorization", reply_rx.recv())
                        .expect("worker retains the authorization sender");
                    app.update(|cx| window.update(cx, |state, _, cx| state.on_msg(ready, cx)).unwrap());
                    let expected = spot.request(source, anchor);
                    let req = bounded(rt, seed, &trace, &expected, next_request(peer));
                    check(
                        SUITE,
                        seed,
                        (&trace, &before),
                        expected,
                        json!({"method": req["method"], "payload": req["payload"]}),
                    );
                    app.update(|cx| {
                        check(SUITE, seed, &trace, layout(&before), layout(window.read(cx).unwrap().snapshot().raw()))
                    });
                    let mut old_splits = BTreeMap::new();
                    tree.splits(&mut old_splits);
                    let inserted = next;
                    if let Some((axis, _)) = spot.split() {
                        old_splits.remove(&tree.parent_of(source).unwrap());
                        old_splits.insert(inserted, (axis, 50));
                        next += 1;
                    }
                    tree = spot.apply(tree, source, anchor, inserted);
                    let mut new_splits = BTreeMap::new();
                    tree.splits(&mut new_splits);
                    check(SUITE, seed, &trace, old_splits, new_splits);
                    let mut leaves = Vec::new();
                    tree.leaves(&mut leaves);
                    let mut multiset = leaves.clone();
                    multiset.sort();
                    let mut original = ids.clone();
                    original.sort();
                    check(SUITE, seed, &trace, original, multiset);
                    bounded(rt, seed, &trace, &"acknowledge drop", reply(peer, req["id"].clone(), json!({})));
                    bounded(rt, seed, &trace, &"drop worker completes", worker).unwrap();
                    revision += 1;
                    let landed = tree.view(revision);
                    app.update(|cx| {
                        window.update(cx, |ws, _, _| ws.on_view(landed.clone())).unwrap();
                        draw(window, cx);
                        let ws = window.read(cx).unwrap();
                        check(SUITE, seed, &trace, layout(&landed), layout(ws.snapshot().raw()));
                        let painted: Vec<_> = ws.surface.painted.iter().map(|(id, _)| id.clone()).collect();
                        check(SUITE, seed, &trace, leaves, painted);
                        let mut dividers = Vec::new();
                        let area = ws.surface.stage_area;
                        tree.dividers(
                            [area.origin.x.as_f32(), area.origin.y.as_f32()],
                            [area.size.width.as_f32(), area.size.height.as_f32()],
                            ws.gap(),
                            &mut dividers,
                        );
                        check(SUITE, seed, &trace, dividers.len(), ws.surface.placement.dividers.len());
                        for (model, painted) in dividers.iter().zip(&ws.surface.placement.dividers) {
                            let context = (&trace, &model.before, &model.after, model.axis);
                            check(
                                SUITE,
                                seed,
                                context,
                                (&model.before, &model.after, model.axis.name(), model.ratio),
                                (&painted.before, &painted.after, painted.direction, painted.ratio),
                            );
                            let origin = painted.bounds.origin;
                            let position = if model.axis == Horizontal { origin.x } else { origin.y }.as_f32();
                            assert!(
                                (position - model.position).abs() <= 1.,
                                "{SUITE}, seed {seed}, executed prefix: {context:?}\nexpected: divider at {} px (±1 px)\nactual: {position} px",
                                model.position,
                            );
                        }
                    });
                    check(SUITE, seed, ("view must not enqueue a rebalance", &trace), true, rx.try_recv().is_err());
                }
                ctl.send(MARKER, json!({}));
                let req = bounded(rt, seed, &trace, &MARKER, next_request(peer));
                check(SUITE, seed, &trace, &json!(MARKER), &req["method"]);
            }
        }
    });
}
