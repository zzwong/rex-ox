use super::*;
use gpui_kit::{point, px};

fn launch(speed: f64, start: Instant) -> Flick {
    let mut flick = Flick::default();
    for i in 0..6 {
        flick.sample(speed * 0.01, TouchPhase::Moved, start - Duration::from_millis((5 - i) * 10));
    }
    assert!(flick.lift(start, ScrollDelta::Pixels(point(px(0.), px(0.)))));
    flick
}

#[test]
fn travel_tracks_speed_and_direction_not_refresh_rate() {
    let start = Instant::now();
    let travel = |speed, ms| {
        let mut flick = launch(speed, start);
        let mut total = 0.;
        let mut time = start;
        let mut previous = f64::MAX;
        while flick.running() {
            time += Duration::from_millis(ms);
            let delta = flick.advance(time);
            assert!(delta.abs() <= previous);
            previous = delta.abs();
            total += delta;
            assert!(time.duration_since(start) < Duration::from_secs(2));
        }
        total
    };
    let fast = travel(2500., 16);
    assert!((580.0..590.0).contains(&fast));
    assert!((fast - travel(2500., 7)).abs() < 0.01);
    assert!((fast + travel(-2500., 32)).abs() < 0.01);
    assert!(travel(500., 16) < fast / 4.);
    assert!(travel(100_000., 8) < 1300.);
}

#[test]
fn successive_flicks_build_speed_but_reversing_or_braking_drops_it() {
    let start = Instant::now();
    let again = start + Duration::from_millis(100);
    let second = |delta| {
        let mut flick = launch(1800., start);
        flick.sample(delta, TouchPhase::Started, again);
        assert!(!flick.running());
        flick.lift(again, ScrollDelta::Pixels(Default::default()));
        flick.advance(again + Duration::from_secs(2))
    };
    assert!(second(50.) > -second(-50.));
    assert_eq!(second(1.), 0.);
    assert!(second(-50.) < -300.);
}

#[test]
fn only_a_confirmed_xinput_burst_can_use_a_delayed_end() {
    let now = Instant::now();
    let launch = |delta| {
        let mut flick = Flick::default();
        flick.sample(45., TouchPhase::Started, now);
        flick.lift(now + Duration::from_millis(120), delta)
    };
    assert!(launch(ScrollDelta::Lines(Default::default())));
    assert!(!launch(ScrollDelta::Pixels(Default::default())));
}
