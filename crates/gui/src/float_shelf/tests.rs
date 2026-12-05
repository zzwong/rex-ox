use std::time::Duration;

use serde_json::json;

use super::*;

fn shelf_layout<'a>(
    area: Bounds<Pixels>,
    corner: Corner,
    top_lane: f32,
    ids: impl ExactSizeIterator<Item = &'a str>,
) -> Vec<Slot> {
    super::shelf_layout(area, corner, top_lane, ids.map(|id| Target::Layer(id.into())))
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds { origin: at(x, y), size: size(px(w), px(h)) }
}

const SERVER: &str = "https://rex-a.example";

fn tab(window: &str) -> Tab {
    Tab::new(1, SERVER, "session", window)
}

#[test]
fn enumerates_only_valid_minimized_floats_in_view_order() {
    let window = json!({"layers": [
        {"kind": "tiled", "layer_id": "tiles", "state": "minimized", "blocks": [{"block_id": "tile"}]},
        {"layer_id": "implicit-normal", "blocks": [{"block_id": "live"}]},
        {"layer_id": "explicit-normal", "state": "normal", "blocks": [{"block_id": "live"}]},
        {"layer_id": "other-state", "state": "hidden", "blocks": [{"block_id": "hidden"}]},
        {"state": "minimized", "blocks": [{"block_id": "missing-layer-id"}]},
        {"layer_id": "", "state": "minimized", "blocks": [{"block_id": "empty-layer-id"}]},
        {"layer_id": 42, "state": "minimized", "blocks": [{"block_id": "non-string-layer-id"}]},
        {"layer_id": "no-valid-blocks", "state": "minimized", "blocks": [{}, {"block_id": ""}]},
        {"layer_id": "z-split", "state": "minimized", "blocks": [
            {}, {"block_id": 42}, {"block_id": ""}, {"block_id": "first"}, {"block_id": "second"}
        ]},
        {"layer_id": "a-solo", "state": "minimized", "blocks": [{"block_id": "solo"}]}
    ]});
    let minimized = minimized_layers(&window).collect::<Vec<_>>();
    assert_eq!(minimized.iter().map(|layer| layer.id).collect::<Vec<_>>(), ["z-split", "a-solo"]);
    assert_eq!(minimized[0].blocks, ["first", "second"]);
    assert_eq!(minimized[0].representative(None), "first");
    assert_eq!(minimized[0].representative(Some("missing")), "first");
    assert_eq!(minimized[1].representative(None), "solo");
    assert_eq!(minimized_layers(&json!({})).count(), 0);
}

#[test]
fn remembers_the_last_focused_normal_member_across_minimize_and_reordering() {
    let active = tab("tab");
    let mut shelf = FloatShelf::default();
    let mut window = json!({"focused_block_id": "second", "layers": [
        {"layer_id": "split", "blocks": [{"block_id": "first"}, {"block_id": "second"}, {"block_id": "third"}]},
        {"layer_id": "already-minimized", "state": "minimized", "blocks": [{"block_id": "a"}, {"block_id": "b"}]}
    ]});
    shelf.note_focus(&active, &window);
    window["layers"][0]["state"] = json!("minimized");
    window["layers"][0]["blocks"].as_array_mut().unwrap().swap(0, 2);
    window["layers"].as_array_mut().unwrap().swap(0, 1);
    window["focused_block_id"] = json!("b");
    shelf.note_focus(&active, &window);

    {
        let mut minimized = minimized_layers(&window);
        let pre_minimized = minimized.next().unwrap();
        let split = minimized.next().unwrap();
        assert_eq!(shelf.representative(&active, &pre_minimized), "a");
        assert_eq!(shelf.representative(&active, &split), "second");
        assert_eq!(shelf.representative(&tab("other"), &split), "third");
        assert_eq!(shelf.representative(&Tab::new(1, SERVER, "other-session", "tab"), &split), "third");
    }

    window["layers"][1]["blocks"].as_array_mut().unwrap().remove(1);
    shelf.note_focus(&active, &window);
    let split = minimized_layers(&window).find(|layer| layer.id == "split").unwrap();
    assert_eq!(shelf.representative(&active, &split), "third");
}

fn split_float_view(state: &str) -> Value {
    json!({"focused_block_id": "second", "layers": [
        {"layer_id": "split", "state": state, "blocks": [{"block_id": "first"}, {"block_id": "second"}]}
    ]})
}

#[test]
fn find_waits_for_focus_even_if_the_float_appears_first() {
    let tab = tab("tab");
    let (completed, reply) = oneshot::channel();
    let mut restore = FindRestore::new(tab.clone(), "split".into(), reply);
    let mut view = split_float_view("minimized");
    assert_eq!(restore.observe(Some(&tab), Some(&view)), RestoreStatus::Waiting);
    completed.send(true).unwrap();
    view["layers"][0]["state"] = json!("normal");
    view["focused_block_id"] = json!("tiled");
    assert_eq!(restore.observe(Some(&tab), Some(&view)), RestoreStatus::Waiting);
    view["focused_block_id"] = json!("second");
    assert_eq!(restore.observe(Some(&tab), Some(&view)), RestoreStatus::Focused);

    // A focused accepted view is enough even if delivery of the reply lags behind it.
    let (completed, reply) = oneshot::channel();
    let mut restore = FindRestore::new(tab.clone(), "split".into(), reply);
    assert_eq!(restore.observe(Some(&tab), Some(&view)), RestoreStatus::Focused);
    completed.send(false).unwrap();
    assert_eq!(restore.observe(Some(&tab), Some(&view)), RestoreStatus::Focused);
}

#[test]
fn find_keeps_focus_after_a_restore_failure_or_connection_change() {
    let tab = tab("tab");
    let view = split_float_view("minimized");
    let (completed, reply) = oneshot::channel();
    let mut restore = FindRestore::new(tab.clone(), "split".into(), reply);
    completed.send(false).unwrap();
    assert_eq!(restore.observe(Some(&tab), Some(&view)), RestoreStatus::Cancelled);

    let (_completed, reply) = oneshot::channel();
    let mut restore = FindRestore::new(tab.clone(), "split".into(), reply);
    assert_eq!(restore.observe(None, Some(&view)), RestoreStatus::Cancelled);
    let other_connection = Tab { connection: 2, ..tab };
    assert_eq!(restore.observe(Some(&other_connection), Some(&view)), RestoreStatus::Cancelled);
}

#[test]
fn remembers_focus_when_a_new_connection_refreshes_the_same_tab() {
    for replace_workspace in [false, true] {
        let original = tab("tab");
        let reconnected = Tab::new(2, "wss://REX-A.example:443/", "session", "tab");
        let mut shelf = FloatShelf::default();
        shelf.note_focus(&original, &split_float_view("normal"));
        shelf.accept_tab(Some(original));
        if replace_workspace {
            shelf = shelf.take_presentation();
            assert!(shelf.accepted_tab().is_none());
        } else {
            shelf.accept_tab(None);
        }

        let minimized = split_float_view("minimized");
        shelf.note_focus(&reconnected, &minimized);
        shelf.accept_tab(Some(reconnected));
        let layer = minimized_layers(&minimized).next().unwrap();
        assert_eq!(shelf.representative(shelf.accepted_tab().unwrap(), &layer), "second");
    }
}

#[test]
fn remembered_focus_does_not_cross_servers_with_matching_ids() {
    let original = tab("tab");
    let other_host = Tab::new(1, "https://rex-b.example", "session", "tab");
    let mut shelf = FloatShelf::default();
    shelf.note_focus(&original, &split_float_view("normal"));
    shelf.accept_tab(Some(original.clone()));
    shelf.accept_tab(None);

    let minimized = split_float_view("minimized");
    shelf.note_focus(&other_host, &minimized);
    shelf.accept_tab(Some(other_host));
    let layer = minimized_layers(&minimized).next().unwrap();
    assert_eq!(shelf.representative(shelf.accepted_tab().unwrap(), &layer), "first");
    assert_eq!(shelf.representative(&original, &layer), "second");
}

#[test]
fn lays_out_two_chips_inward_from_each_corner() {
    let area = rect(10.0, 20.0, 400.0, 200.0);
    for (corner, x, y, step) in [
        (Corner::TopLeft, 18.0, 52.0, 36.0),
        (Corner::TopRight, 227.0, 52.0, 36.0),
        (Corner::BottomLeft, 18.0, 182.0, -36.0),
        (Corner::BottomRight, 227.0, 182.0, -36.0),
    ] {
        let slots = shelf_layout(area, corner, 24.0, ["a", "b"].into_iter());
        assert_eq!(
            slots,
            [
                Slot { target: Target::Layer("a".into()), bounds: rect(x, y, 175.0, 30.0), hidden: 0 },
                Slot { target: Target::Layer("b".into()), bounds: rect(x, y + step, 175.0, 30.0), hidden: 0 },
            ]
        );
    }
}

#[test]
fn narrow_shelves_clamp_width_and_overflow_uses_the_last_slot() {
    let ids = ["a", "b", "c", "d"];
    let slots = shelf_layout(rect(10.0, 20.0, 100.0, 82.0), Corner::TopRight, 0.0, ids.into_iter());
    assert_eq!(
        slots,
        [
            Slot { target: Target::Layer("a".into()), bounds: rect(18.0, 28.0, 84.0, 30.0), hidden: 0 },
            Slot { target: Target::Overflow, bounds: rect(18.0, 64.0, 84.0, 30.0), hidden: 3 },
        ]
    );
    let shelf = FloatShelf { slots, ..Default::default() };
    for slot in shelf.slots() {
        assert_eq!(shelf.hit(slot.bounds.center()), Some(slot));
    }
    assert_eq!(shelf.hit(at(18.0, 28.0)), Some(&shelf.slots()[0]));
    assert_eq!(shelf.hit(at(101.0, 57.0)), Some(&shelf.slots()[0]));
    for p in [at(17.0, 42.0), at(102.0, 42.0), at(60.0, 27.0), at(60.0, 58.0), at(60.0, 94.0)] {
        assert!(shelf.hit(p).is_none(), "phantom shelf hit at {p:?}");
    }
    let slots = shelf_layout(rect(0.0, 0.0, 62.0, 46.0), Corner::BottomRight, 0.0, ids.into_iter());
    assert_eq!(slots, [Slot { target: Target::Overflow, bounds: rect(8.0, 8.0, 46.0, 30.0), hidden: 4 }]);
}

#[test]
fn bottom_corners_can_fit_an_extra_slot_but_never_cover_the_header_lane() {
    let area = rect(0.0, 0.0, 400.0, 103.0);
    let ids = ["a", "b"];
    for (top, bottom) in [(Corner::TopLeft, Corner::BottomLeft), (Corner::TopRight, Corner::BottomRight)] {
        let top_slots = shelf_layout(area, top, 28.0, ids.into_iter());
        assert_eq!(top_slots.len(), 1);
        assert_eq!(top_slots[0].target, Target::Overflow);
        let bottom_slots = shelf_layout(area, bottom, 28.0, ids.into_iter());
        assert_eq!(bottom_slots.len(), 2);
        assert_eq!(bottom_slots[1].target, Target::Layer("b".into()));
        assert_eq!(bottom_slots[1].bounds.origin.y, px(29.0));

        let shorter = rect(0.0, 0.0, 400.0, 101.0);
        let slots = shelf_layout(shorter, bottom, 28.0, ids.into_iter());
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].target, Target::Overflow);
    }
}

#[test]
fn no_shelf_slot_fits_in_zero_or_too_small_an_area() {
    for (w, h) in [(0.0, 100.0), (100.0, 0.0), (61.0, 100.0), (100.0, 45.0)] {
        for &corner in Corner::ALL {
            assert!(shelf_layout(rect(0.0, 0.0, w, h), corner, 24.0, ["a"].into_iter()).is_empty());
        }
    }
    for corner in [Corner::TopLeft, Corner::TopRight] {
        assert!(shelf_layout(rect(0.0, 0.0, 100.0, 69.0), corner, 24.0, ["a"].into_iter()).is_empty());
    }
    let area = rect(0.0, 0.0, 100.0, 100.0);
    assert!(shelf_layout(area, Corner::TopLeft, 0.0, std::iter::empty()).is_empty());
}

#[test]
fn a_click_requires_the_same_live_chip_and_both_old_and_current_bounds() {
    let area = rect(0.0, 0.0, 400.0, 200.0);
    let corner = Corner::TopLeft;
    let slots = shelf_layout(area, corner, 0.0, ["a", "b"].into_iter());
    let slot = &slots[0];
    let grab = at(9.0, 20.0);
    let press = || Press::new(tab("tab"), slot, grab, corner);
    assert_eq!(press().release(at(11.0, 22.0), area, Some(slot), true), Release::Activate(slot.target.clone()));

    let replaced = Slot { target: slots[1].target.clone(), ..slot.clone() };
    let shifted_right = Slot { bounds: rect(10.0, 8.0, 175.0, 30.0), ..slot.clone() };
    let shifted_left = Slot { bounds: rect(6.0, 8.0, 175.0, 30.0), ..slot.clone() };
    for (at, current, valid) in [
        (grab, Some(slot), false),
        (grab, None, true),
        (grab, Some(&replaced), true),
        (grab, Some(&shifted_right), true),
        (at(7.0, 20.0), Some(&shifted_left), true),
    ] {
        assert_eq!(press().release(at, area, current, valid), Release::Cancel);
    }
}

#[test]
fn crossing_the_drag_threshold_previews_corners_and_can_never_activate() {
    let area = rect(0.0, 0.0, 400.0, 200.0);
    let corner = Corner::TopLeft;
    let slots = shelf_layout(area, corner, 0.0, ["a"].into_iter());
    let slot = &slots[0];
    let grab = at(20.0, 20.0);
    let press = || Press::new(tab("tab"), slot, grab, corner);
    let mut drag = press();
    drag.moved(at(23.0, 20.0), area);
    assert_eq!(drag.preview, None);
    drag.moved(at(24.0, 20.0), area);
    assert_eq!(drag.preview, Some(corner));
    drag.moved(at(350.0, 180.0), area);
    assert_eq!(drag.preview, Some(Corner::BottomRight));
    drag.moved(area.center(), area);
    assert_eq!(drag.preview, Some(corner), "ties retain the original axes");
    assert_eq!(drag.release(grab, area, Some(slot), true), Release::Move(corner));
    assert_eq!(press().release(at(350.0, 180.0), area, None, true), Release::Move(Corner::BottomRight));

    for (at, valid) in [(at(401.0, 180.0), true), (at(350.0, 180.0), false)] {
        let mut drag = press();
        drag.moved(at, area);
        assert_eq!(drag.preview, Some(Corner::BottomRight));
        assert_eq!(drag.release(at, area, None, valid), Release::Cancel);
    }
}

#[test]
fn overflow_can_activate_but_not_drag() {
    let area = rect(0.0, 0.0, 400.0, 46.0);
    let corner = Corner::TopLeft;
    let slots = shelf_layout(area, corner, 0.0, ["a", "b"].into_iter());
    let slot = &slots[0];
    let grab = slot.bounds.center();
    let press = || Press::new(tab("tab"), slot, grab, corner);
    assert_eq!(press().release(grab, area, Some(slot), true), Release::Activate(Target::Overflow));
    let mut drag = press();
    drag.moved(at(300.0, 35.0), area);
    assert_eq!(drag.preview, None);
    assert_eq!(drag.release(grab, area, Some(slot), true), Release::Cancel);
}

const FLOAT: &str = "float";

#[derive(Clone)]
struct Frame {
    tab: Tab,
    area: Bounds<Pixels>,
    corner: Corner,
    state: Option<&'static str>,
    placement: Option<Bounds<Pixels>>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            tab: tab("tab"),
            area: rect(10.0, 20.0, 500.0, 320.0),
            corner: Corner::BottomRight,
            state: Some("normal"),
            placement: Some(rect(225.0, 155.0, 210.0, 120.0)),
        }
    }
}

impl Frame {
    fn draw(&self, shelf: &mut FloatShelf, style: Style, now: Instant) -> Vec<String> {
        let window = self.state.map_or_else(
            || json!({"layers": []}),
            |state| json!({"layers": [{"layer_id": FLOAT, "state": state, "blocks": [{"block_id": "pane"}]}]}),
        );
        let minimized = minimized_layers(&window).collect::<Vec<_>>();
        let slots = shelf_layout(self.area, self.corner, 0.0, minimized.iter().map(|layer| layer.id));
        let mut endpoints = Endpoints::new(self.tab.clone(), self.area, self.corner, 0.0, false, &window);
        let bounds = if self.state == Some("normal") { self.placement } else { slots.first().map(|slot| slot.bounds) };
        endpoints.bounds(FLOAT, bounds);
        shelf.layout(Some(endpoints), slots, style, now)
    }
}

fn assert_at_rest(shelf: &FloatShelf) {
    assert!(shelf.silhouettes().is_empty(), "unexpected morph: {:?}", shelf.silhouettes());
    assert!(!shelf.animating(FLOAT));
    assert!(!shelf.hides_float(FLOAT));
    assert_eq!(shelf.chip_opacity(FLOAT), 1.0);
    for slot in shelf.slots() {
        assert_eq!(shelf.hit(slot.bounds.center()), Some(slot));
    }
}

#[test]
fn add_and_remove_are_not_minimize_and_restore() {
    let mut shelf = FloatShelf::default();
    let now = Instant::now();
    for (index, state) in [None, Some("normal"), None, Some("minimized"), None].into_iter().enumerate() {
        let frame = Frame { state, ..Frame::default() };
        assert!(frame.draw(&mut shelf, Style::Snappy, now + Duration::from_millis(index as u64 * 16)).is_empty());
        assert_at_rest(&shelf);
        assert_eq!(shelf.slots().len(), usize::from(state == Some("minimized")));
    }
}

#[test]
fn minimize_uses_the_painted_float_and_restore_travels_from_the_chip_to_placement() {
    let mut shelf = FloatShelf::default();
    let start = Instant::now();
    let frame_at = |ms| start + Duration::from_millis(ms);
    let normal = Frame::default();
    let minimized = Frame { state: Some("minimized"), ..normal.clone() };
    let placed = normal.placement.unwrap();
    let painted = rect(45.0, 65.0, 260.0, 170.0);
    normal.draw(&mut shelf, Style::Snappy, start);
    shelf.note_painted_float(FLOAT, painted);

    assert!(minimized.draw(&mut shelf, Style::Snappy, frame_at(16)).is_empty());
    let chip = shelf.slots()[0].bounds;
    let [card] = shelf.silhouettes() else { panic!("expected one minimizing card") };
    assert_eq!(card.layer, FLOAT);
    assert!(painted.origin.x < card.bounds.origin.x && card.bounds.origin.x < placed.origin.x);
    assert!(placed.size.width < card.bounds.size.width && card.bounds.size.width < painted.size.width);
    assert_eq!(shelf.chip_opacity(FLOAT), 0.0);
    assert!(shelf.hit(chip.center()).is_none());
    assert!(!shelf.covers_point(chip.center()));

    minimized.draw(&mut shelf, Style::Snappy, frame_at(181));
    let opacity = shelf.chip_opacity(FLOAT);
    assert!(0.0 < opacity && opacity < 1.0);
    assert!((shelf.silhouettes()[0].opacity + opacity - 1.0).abs() < 0.001);
    assert!(shelf.covers_point(chip.center()), "visible chip must not pass through pane events");
    assert!(shelf.hit(chip.center()).is_none(), "the chip only restores after it settles");
    minimized.draw(&mut shelf, Style::Snappy, frame_at(240));
    assert_at_rest(&shelf);

    assert_eq!(normal.draw(&mut shelf, Style::Snappy, frame_at(256)), [FLOAT]);
    let [card] = shelf.silhouettes() else { panic!("expected one restoring card") };
    assert!(placed.origin.x < card.bounds.origin.x && card.bounds.origin.x < chip.origin.x);
    assert!(chip.size.width < card.bounds.size.width && card.bounds.size.width < placed.size.width);
    assert!(shelf.hides_float(FLOAT));
    assert!(shelf.slots().is_empty());
    assert!(shelf.hit(chip.center()).is_none());

    assert!(normal.draw(&mut shelf, Style::Snappy, frame_at(480)).is_empty());
    assert_eq!(shelf.silhouettes()[0].bounds, placed);
    assert!(!shelf.hides_float(FLOAT));
    assert!(shelf.animating(FLOAT), "card is still fading at the placed rectangle");
    normal.draw(&mut shelf, Style::Snappy, frame_at(550));
    assert_at_rest(&shelf);
}

#[test]
fn an_in_flight_reversal_settles_to_the_authoritative_endpoint() {
    let now = Instant::now();
    let normal = Frame::default();
    let minimized = Frame { state: Some("minimized"), ..normal.clone() };
    for (start, middle, restored_on_reversal) in [(&normal, &minimized, &[FLOAT][..]), (&minimized, &normal, &[])] {
        let mut shelf = FloatShelf::default();
        start.draw(&mut shelf, Style::Snappy, now);
        middle.draw(&mut shelf, Style::Snappy, now + Duration::from_millis(16));
        assert!(shelf.animating(FLOAT));
        let restored = start.draw(&mut shelf, Style::Snappy, now + Duration::from_millis(32));
        assert_eq!(restored.as_slice(), restored_on_reversal);
        assert_at_rest(&shelf);
        assert_eq!(shelf.slots().len(), usize::from(start.state == Some("minimized")));
    }
}

#[test]
fn anchor_resize_tab_change_and_disconnect_drop_in_flight_morphs() {
    let now = Instant::now();
    let normal = Frame::default();
    let minimized = Frame { state: Some("minimized"), ..normal.clone() };
    for (case, next) in [
        ("anchor", Some(Frame { corner: Corner::TopLeft, ..minimized.clone() })),
        ("resize", Some(Frame { area: rect(10.0, 20.0, 400.0, 280.0), ..minimized.clone() })),
        ("tab", Some(Frame { tab: tab("another-tab"), ..normal.clone() })),
        ("disconnect", None),
    ] {
        let mut shelf = FloatShelf::default();
        normal.draw(&mut shelf, Style::Snappy, now);
        minimized.draw(&mut shelf, Style::Snappy, now + Duration::from_millis(16));
        assert!(shelf.animating(FLOAT), "{case}: setup did not start a morph");
        let later = now + Duration::from_millis(32);
        if let Some(next) = next {
            let old_chip = shelf.slots()[0].bounds;
            assert!(next.draw(&mut shelf, Style::Snappy, later).is_empty(), "{case}");
            assert_eq!(shelf.slots().len(), usize::from(next.state == Some("minimized")), "{case}");
            assert!(shelf.hit(old_chip.center()).is_none(), "{case}: stale hit at the previous chip");
        } else {
            shelf.layout(None, Vec::new(), Style::Snappy, later);
            assert!(shelf.slots().is_empty());
        }
        assert_at_rest(&shelf);
    }
}

#[test]
fn an_accepted_tab_switch_invalidates_endpoints_even_without_an_intermediate_paint() {
    let now = Instant::now();
    let normal = Frame::default();
    let minimized = Frame { state: Some("minimized"), ..normal.clone() };
    for changed in [tab("other"), Tab::new(2, SERVER, "session", "tab")] {
        let mut shelf = FloatShelf::default();
        shelf.accept_tab(Some(normal.tab.clone()));
        normal.draw(&mut shelf, Style::Snappy, now);
        shelf.accept_tab(Some(changed));
        shelf.accept_tab(Some(normal.tab.clone()));
        minimized.draw(&mut shelf, Style::Snappy, now);
        assert_at_rest(&shelf);
        assert!(shelf.hit(shelf.slots()[0].bounds.center()).is_some());
    }
}

#[test]
fn missing_endpoints_snap_without_suppressing_restore_detection() {
    let now = Instant::now();
    let normal = Frame { placement: None, ..Frame::default() };
    let minimized = Frame { state: Some("minimized"), ..normal.clone() };
    let mut shelf = FloatShelf::default();
    normal.draw(&mut shelf, Style::Snappy, now);
    assert!(minimized.draw(&mut shelf, Style::Snappy, now).is_empty());
    assert_at_rest(&shelf);
    assert_eq!(shelf.slots().len(), 1);
    assert_eq!(normal.draw(&mut shelf, Style::Snappy, now), [FLOAT]);
    assert_at_rest(&shelf);

    minimized.draw(&mut shelf, Style::Snappy, now);
    let placed = Frame::default();
    assert_eq!(placed.draw(&mut shelf, Style::Snappy, now), [FLOAT]);
    assert!(shelf.animating(FLOAT));
    assert!(normal.draw(&mut shelf, Style::Snappy, now).is_empty());
    assert_at_rest(&shelf);

    let narrow =
        Frame { area: rect(10.0, 20.0, 61.0, 320.0), placement: Some(rect(15.0, 65.0, 50.0, 170.0)), ..placed };
    let no_chip = Frame { state: Some("minimized"), ..narrow.clone() };
    let mut shelf = FloatShelf::default();
    narrow.draw(&mut shelf, Style::Snappy, now);
    assert!(no_chip.draw(&mut shelf, Style::Snappy, now).is_empty());
    assert!(shelf.slots().is_empty());
    assert_at_rest(&shelf);
    assert_eq!(narrow.draw(&mut shelf, Style::Snappy, now), [FLOAT]);
    assert_at_rest(&shelf);
}

#[test]
fn motion_off_snaps_and_clears_an_in_flight_morph() {
    let now = Instant::now();
    let normal = Frame::default();
    let minimized = Frame { state: Some("minimized"), ..normal.clone() };
    let mut shelf = FloatShelf::default();
    normal.draw(&mut shelf, Style::Off, now);
    assert!(minimized.draw(&mut shelf, Style::Off, now).is_empty());
    assert_at_rest(&shelf);
    assert_eq!(shelf.slots().len(), 1);
    assert_eq!(normal.draw(&mut shelf, Style::Off, now), [FLOAT]);
    assert_at_rest(&shelf);
    assert!(shelf.slots().is_empty());

    minimized.draw(&mut shelf, Style::Snappy, now);
    assert!(shelf.animating(FLOAT));
    minimized.draw(&mut shelf, Style::Off, now);
    assert_at_rest(&shelf);
}
