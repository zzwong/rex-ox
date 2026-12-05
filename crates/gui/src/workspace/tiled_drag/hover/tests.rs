use super::*;

fn focus(from: &str, alternate: Option<SwitchFrom>, to: &str) -> Focus {
    Focus {
        surface: crate::workspace::SurfaceKey::Main,
        incarnation: 1,
        connection: 1,
        session: "fixture".into(),
        source_window: "source".into(),
        source_block: "moved".into(),
        from: SwitchFrom { tab: from.into(), owner: None },
        alternate,
        to: to.into(),
        gate: Gate::default(),
    }
}

fn tab_view(active: &str) -> serde_json::Value {
    json!({"session_id":"fixture", "active_window_id": active, "revision": 5, "windows":[
        {"window_id":"source", "layers":[{"kind":"tiled", "blocks":[{"block_id":"moved"}]}]},
        {"window_id":"other"}, {"window_id":"third"}
    ]})
}

#[test]
fn fresh_hover_preflight_requires_the_source_tile_and_an_unzoomed_destination() {
    let request = focus("source", None, "other");
    let view = tab_view("source");
    assert!(request.accepts(SessionView::of(&view)));
    let mut floated = view.clone();
    floated["windows"][0]["layers"][0]["kind"] = "floating".into();
    assert!(!request.accepts(SessionView::of(&floated)));
    let mut zoomed = view;
    zoomed["windows"][1]["tiled_zoomed_block_id"] = "anchor".into();
    assert!(!request.accepts(SessionView::of(&zoomed)));
}

#[test]
fn dwell_requires_600_continuous_ms_on_the_same_nonactive_pill() {
    let t = Instant::now();
    let ms = |millis| t + Duration::from_millis(millis);
    let mut hover = Hover::new("source".into());
    assert!(!hover.point_at(Some("source".into()), t));
    assert!(hover.point_at(Some("other".into()), t));
    assert!(!hover.point_at(Some("other".into()), ms(510)));
    assert_eq!(hover.due(ms(599)), None);
    assert_eq!(hover.due(ms(600)), Some("other"));
    hover.left();
    assert_eq!(hover.due(ms(601)), None);
    assert!(hover.point_at(Some("other".into()), ms(602)));
    assert_eq!(hover.due(ms(1201)), None);
    assert_eq!(hover.due(ms(1202)), Some("other"));
    assert!(hover.point_at(Some("third".into()), ms(1202)));
    assert_eq!(hover.due(ms(1203)), None);
}

#[test]
fn leaving_a_pill_disarms_queued_focus_and_starts_a_fresh_dwell() {
    let t = Instant::now();
    let mut hover = Hover::new("source".into());
    let queued = focus("source", None, "other");
    hover.pending = Some(queued.clone());
    assert!(!hover.point_at(Some("other".into()), t));
    assert!(hover.point_at(Some("third".into()), t));
    assert_eq!(queued.gate.submit(|| ()), None);
    assert_eq!(hover.due(t + DWELL), Some("third"));
}

#[test]
fn only_a_sent_switch_can_change_the_drag_tab_and_the_original_can_be_hovered_again() {
    let mut hover = Hover::new("source".into());
    let outbound = focus("source", None, "other");
    hover.pending = Some(outbound.clone());
    assert!(!hover.observe("other"));
    assert_eq!(outbound.gate.submit(|| ()), Some(()));
    assert!(!hover.point_at(Some("third".into()), Instant::now()));
    assert!(hover.observe("source")); // A view for the pre-switch tab can still arrive.
    assert!(!hover.observe("third"));
    assert!(hover.observe("other"));
    assert_eq!(hover.requested(), None);
    assert!(!hover.tile_targets_ready());
    outbound.gate.answer(true);
    assert!(hover.tile_targets_ready());
    assert!(hover.can_restore("source", "other", true));
    assert!(!hover.can_restore("source", "other", false));
    let now = Instant::now();
    assert!(hover.point_at(Some("source".into()), now));
    assert_eq!(hover.due(now + DWELL), Some("source"));
    let returning = focus("other", None, "source");
    hover.pending = Some(returning.clone());
    assert_eq!(returning.gate.submit(|| ()), Some(()));
    assert!(hover.observe("source"));
    assert!(!hover.can_restore("source", "source", true));
}

#[test]
fn escape_cancels_unsent_focus_and_restores_only_a_sent_switch_even_before_its_view() {
    let mut hover = Hover::new("source".into());
    let unsent = focus("source", None, "other");
    hover.pending = Some(unsent.clone());
    hover.stop();
    assert_eq!(unsent.gate.submit(|| ()), None);
    assert!(!hover.can_restore("source", "source", true));

    let sent = focus("source", None, "other");
    hover.pending = Some(sent.clone());
    assert_eq!(sent.gate.submit(|| ()), Some(()));
    hover.stop();
    assert!(hover.can_restore("source", "source", true));
    assert!(!hover.can_restore("source", "third", true));
    assert!(!hover.can_restore("source", "source", false));

    let restore = focus("source", hover.pending_origin(), "source");
    let other = tab_view("other");
    assert!(!restore.accepts(SessionView::of(&other)), "a request without a reply does not own the switch");
    sent.gate.answer(false);
    assert!(hover.failed_switch());
    assert!(!hover.tile_targets_ready());
    assert!(!restore.accepts(SessionView::of(&other)), "a refused request cannot undo someone else's switch");
    sent.gate.answer(true);
    for (active, expected) in [("source", false), ("other", true), ("third", false)] {
        let view = tab_view(active);
        assert_eq!(restore.accepts(SessionView::of(&view)), expected);
    }
    restore.gate.cancel(); // Navigation after Escape can still supersede its queued focus.
    assert_eq!(restore.gate.submit(|| ()), None);
}
