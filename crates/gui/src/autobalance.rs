//! Autobalance splits: when a pane opens in a tab or closes, the tab's splits
//! even out as Balance Splits does, except the dividers moved by hand.
//!
//! The server keeps split ratios and nothing else about them, so a divider
//! "moved by hand" is read from the views: a split whose ratio changes while
//! the tab keeps the same panes, to anything but its even share. That covers
//! a drag in this window, one in another client on the same session, and a
//! resize from a script or the CLI, and every client with the setting on
//! works out the same resizes from the same views. A moved divider stays
//! kept until it is put back at its even share, which Balance Splits does.

use std::collections::{BTreeSet, HashMap};

use rex_core::{
    session,
    view::{first_leaf, last_leaf, shares},
};
use serde_json::{Value, json};

use crate::workspace::{Drag, Workspace};

/// Ratios this close count as the same. A drag sends a new ratio only once it
/// moves by more than this, and at a window's width it is about a pixel.
const SAME: f64 = 1e-3;

/// A `session.resize_pane` call: the split's direction, the leaves on either
/// side of its border, and its new ratio.
pub type Resize = (&'static str, String, String, f64);

#[derive(Clone, Debug, PartialEq)]
struct Split {
    direction: &'static str,
    before: BTreeSet<String>,
    after: BTreeSet<String>,
    /// The leaves either side of the border, which name it to the server.
    border: (String, String),
    ratio: f64,
    /// The ratio that gives every pane in a run of same-direction splits the
    /// same room.
    even: f64,
}

/// A divider moved by hand, by the panes on each side of it when it moved.
/// It keeps naming its split as panes open and close inside either side.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    direction: &'static str,
    before: BTreeSet<String>,
    after: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Tab {
    leaves: BTreeSet<String>,
    splits: Vec<Split>,
    kept: Vec<Kept>,
}

#[derive(Debug, Default)]
pub struct Autobalance {
    session: String,
    tabs: HashMap<String, Tab>,
}

impl Autobalance {
    /// Reads a view of `session`, and returns the resizes that even out each
    /// tab where a pane opened or closed since the last view. With `enabled`
    /// off it only keeps track. `held` is a divider being dragged now, by
    /// its direction and the leaves either side, which is left alone.
    #[cfg(test)]
    fn observe(&mut self, session: &str, view: &Value, enabled: bool, held: Option<(&str, &str, &str)>) -> Vec<Resize> {
        self.observe_where(session, view, |_| enabled, held)
    }

    fn observe_where(
        &mut self,
        session: &str,
        view: &Value,
        enabled: impl Fn(&str) -> bool,
        held: Option<(&str, &str, &str)>,
    ) -> Vec<Resize> {
        if self.session != session {
            self.session = session.to_owned();
            self.tabs.clear();
        }
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for window in session::windows(view) {
            let Some(id) = window["window_id"].as_str() else { continue };
            seen.insert(id.to_owned());
            let layout = window["layers"]
                .as_array()
                .and_then(|ls| ls.iter().find(|l| l["kind"] == "tiled"))
                .map_or(&Value::Null, |l| &l["layout"]);
            let mut splits = Vec::new();
            let leaves = collect(layout, &mut splits);
            let Some(tab) = self.tabs.get_mut(id) else {
                self.tabs.insert(id.to_owned(), Tab { leaves, splits, kept: Vec::new() });
                continue;
            };
            let changed = tab.leaves != leaves;
            if !changed {
                note_moved(&tab.splits, &splits, &mut tab.kept);
            }
            tab.kept = tab
                .kept
                .iter()
                .filter_map(|k| locate(&splits, k.direction, &k.before, &k.after).map(|i| kept_of(&splits[i])))
                .collect();
            if changed && enabled(id) {
                let held = held.and_then(|(d, b, a)| {
                    locate(&splits, d, &BTreeSet::from([b.to_owned()]), &BTreeSet::from([a.to_owned()]))
                });
                for (i, s) in splits.iter().enumerate() {
                    let kept = tab.kept.iter().any(|k| locate(&splits, k.direction, &k.before, &k.after) == Some(i));
                    if !kept && held != Some(i) && (s.ratio - s.even).abs() > SAME {
                        out.push((s.direction, s.border.0.clone(), s.border.1.clone(), s.even));
                    }
                }
            }
            tab.leaves = leaves;
            tab.splits = splits;
        }
        self.tabs.retain(|id, _| seen.contains(id));
        out
    }
}

/// Notes the dividers that moved between two layouts with the same panes:
/// one moved anywhere but its even share is kept from then on, and one put
/// back at its even share is kept no longer.
fn note_moved(before: &[Split], now: &[Split], kept: &mut Vec<Kept>) {
    for s in now {
        let Some(old) =
            before.iter().find(|o| o.direction == s.direction && o.before == s.before && o.after == s.after)
        else {
            continue;
        };
        if (old.ratio - s.ratio).abs() <= SAME {
            continue;
        }
        kept.retain(|k| !(k.direction == s.direction && k.before == s.before && k.after == s.after));
        if (s.ratio - s.even).abs() > SAME {
            kept.push(kept_of(s));
        }
    }
}

fn kept_of(s: &Split) -> Kept {
    Kept { direction: s.direction, before: s.before.clone(), after: s.after.clone() }
}

/// The innermost split in `direction` with some of `before` on its first side
/// and some of `after` on its second, and none of either on the wrong side.
/// That is the split that held them, however many panes opened inside it.
fn locate(splits: &[Split], direction: &str, before: &BTreeSet<String>, after: &BTreeSet<String>) -> Option<usize> {
    splits
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.direction == direction
                && !s.before.is_disjoint(before)
                && !s.after.is_disjoint(after)
                && s.before.is_disjoint(after)
                && s.after.is_disjoint(before)
        })
        .min_by_key(|(_, s)| s.before.len() + s.after.len())
        .map(|(i, _)| i)
}

/// The leaves under `node`, pushing each split below it onto `out`.
fn collect(node: &Value, out: &mut Vec<Split>) -> BTreeSet<String> {
    if let Some(id) = node["block_id"].as_str() {
        return BTreeSet::from([id.to_owned()]);
    }
    let split = &node["split"];
    if split.is_null() {
        return BTreeSet::new();
    }
    let direction = if split["direction"] == "vertical" { "vertical" } else { "horizontal" };
    let before = collect(&split["before"], out);
    let after = collect(&split["after"], out);
    if let (Some(b), Some(a)) = (last_leaf(&split["before"]), first_leaf(&split["after"])) {
        let (x, y) = (shares(&split["before"], direction), shares(&split["after"], direction));
        out.push(Split {
            direction,
            before: before.clone(),
            after: after.clone(),
            border: (b.to_owned(), a.to_owned()),
            ratio: split["ratio"].as_f64().unwrap_or(0.5),
            even: f64::from(x) / f64::from(x + y),
        });
    }
    before.into_iter().chain(after).collect()
}

impl Workspace {
    /// Evens out the tabs of the view just taken, as Autobalance splits says.
    pub fn autobalance_view(&mut self) {
        let held = match &self.surface.drag {
            Some(Drag::Divider { divider, .. }) => {
                Some((divider.direction, divider.before.as_str(), divider.after.as_str()))
            }
            _ => None,
        };
        let mut balance = std::mem::take(&mut self.autobalance);
        let resizes = balance.observe_where(
            self.shown_id(),
            self.snapshot().raw(),
            |window| {
                self.settings.autobalance_splits
                    && !self.pane_drop_blocks_balance(window)
                    && !self.float_tab_blocks_balance(window)
            },
            held,
        );
        self.autobalance = balance;
        // Let Float Tab retire its hold only after this view's layout was tracked.
        self.observe_float_tab_view();
        for (direction, before, after, ratio) in resizes {
            self.call_ordered(
                "session.resize_pane",
                json!({
                    "session_id": self.shown_id(),
                    "direction": direction,
                    "before_block_id": before,
                    "after_block_id": after,
                    "ratio": ratio,
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn leaf(id: &str) -> Value {
        json!({"block_id": id})
    }

    fn split(direction: &str, ratio: f64, before: Value, after: Value) -> Value {
        json!({"split": {"direction": direction, "ratio": ratio, "before": before, "after": after}})
    }

    fn view(layout: Value) -> Value {
        json!({"session_id": "s", "windows": [{"window_id": "w", "layers": [
            {"kind": "tiled", "layout": layout},
            {"kind": "floating", "layer_id": "f", "bounds": [0.1, 0.1, 0.3, 0.3], "layout": leaf("float")},
        ]}]})
    }

    fn h(ratio: f64, before: Value, after: Value) -> Value {
        split("horizontal", ratio, before, after)
    }

    fn assert_resizes(got: &[Resize], want: &[(&str, &str, &str, f64)]) {
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (g, w) in got.iter().zip(want) {
            assert_eq!((g.0, g.1.as_str(), g.2.as_str()), (w.0, w.1, w.2), "{got:?}");
            assert!((g.3 - w.3).abs() < 1e-9, "{got:?}");
        }
    }

    #[test]
    fn suppressed_tabs_track_new_layouts_without_rebalancing_other_tabs_later() {
        let two_tabs = |layout: Value| {
            let mut v = view(layout);
            let windows = v["windows"].as_array_mut().unwrap();
            let mut second = windows[0].clone();
            second["window_id"] = json!("other");
            windows.push(second);
            v
        };
        let mut ab = Autobalance::default();
        let before = two_tabs(h(0.5, leaf("a"), leaf("b")));
        let after = two_tabs(h(0.5, leaf("a"), h(0.5, leaf("b"), leaf("c"))));
        assert!(ab.observe("s", &before, true, None).is_empty());
        assert_resizes(&ab.observe_where("s", &after, |tab| tab != "w", None), &[("horizontal", "a", "b", 1.0 / 3.0)]);
        assert!(ab.observe("s", &after, true, None).is_empty());
    }

    #[test]
    fn a_new_pane_evens_out_the_run_it_joins() {
        let mut ab = Autobalance::default();
        assert!(ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), true, None).is_empty());
        // b split in two: a | (b | c) wants thirds.
        let got = ab.observe("s", &view(h(0.5, leaf("a"), h(0.5, leaf("b"), leaf("c")))), true, None);
        assert_resizes(&got, &[("horizontal", "a", "b", 1.0 / 3.0)]);
        // The server's answer, at even shares, asks for nothing more.
        let even = view(h(1.0 / 3.0, leaf("a"), h(0.5, leaf("b"), leaf("c"))));
        assert!(ab.observe("s", &even, true, None).is_empty());
    }

    #[test]
    fn a_closed_pane_gives_its_room_back_evenly() {
        let mut ab = Autobalance::default();
        ab.observe("s", &view(h(1.0 / 3.0, leaf("a"), h(0.5, leaf("b"), leaf("c")))), true, None);
        // b closed: the server folds its split away and a keeps a third.
        let got = ab.observe("s", &view(h(1.0 / 3.0, leaf("a"), leaf("c"))), true, None);
        assert_resizes(&got, &[("horizontal", "a", "c", 0.5)]);
    }

    #[test]
    fn off_it_only_watches() {
        let mut ab = Autobalance::default();
        ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), false, None);
        let three = view(h(0.5, leaf("a"), h(0.5, leaf("b"), leaf("c"))));
        assert!(ab.observe("s", &three, false, None).is_empty());
        // Turning it on changes nothing until a pane opens or closes.
        assert!(ab.observe("s", &three, true, None).is_empty());
        let four = view(h(0.5, leaf("a"), h(0.5, leaf("b"), h(0.5, leaf("c"), leaf("d")))));
        let got = ab.observe("s", &four, true, None);
        assert_resizes(&got, &[("horizontal", "b", "c", 1.0 / 3.0), ("horizontal", "a", "b", 0.25)]);
    }

    #[test]
    fn a_dragged_divider_is_kept_as_panes_open_beside_it() {
        let mut ab = Autobalance::default();
        ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), true, None);
        // Dragged to 70%, by this client or any other.
        ab.observe("s", &view(h(0.7, leaf("a"), leaf("b"))), true, None);
        // b splits: the new split is even already and a keeps its 70%.
        let three = view(h(0.7, leaf("a"), h(0.5, leaf("b"), leaf("c"))));
        assert!(ab.observe("s", &three, true, None).is_empty());
        // Another pane on the far side evens out the side, not the divider.
        let four = view(h(0.7, leaf("a"), h(0.5, leaf("b"), h(0.5, leaf("c"), leaf("d")))));
        let got = ab.observe("s", &four, true, None);
        assert_resizes(&got, &[("horizontal", "b", "c", 1.0 / 3.0)]);
        let four = view(h(0.7, leaf("a"), h(1.0 / 3.0, leaf("b"), h(0.5, leaf("c"), leaf("d")))));
        assert!(ab.observe("s", &four, true, None).is_empty());
        // Closing a pane on that side keeps it as well.
        let got = ab.observe("s", &view(h(0.7, leaf("a"), h(1.0 / 3.0, leaf("b"), leaf("d")))), true, None);
        assert_resizes(&got, &[("horizontal", "b", "d", 0.5)]);
    }

    #[test]
    fn a_divider_put_back_at_its_even_share_balances_again() {
        let mut ab = Autobalance::default();
        ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), true, None);
        ab.observe("s", &view(h(0.7, leaf("a"), leaf("b"))), true, None);
        // Balance Splits, or a drag back to the middle.
        ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), true, None);
        let got = ab.observe("s", &view(h(0.5, leaf("a"), h(0.5, leaf("b"), leaf("c")))), true, None);
        assert_resizes(&got, &[("horizontal", "a", "b", 1.0 / 3.0)]);
    }

    #[test]
    fn a_divider_being_dragged_is_left_to_the_drag() {
        let mut ab = Autobalance::default();
        ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), true, None);
        // A pane opens while the a | b divider is held, before it has moved.
        let three = view(h(0.5, leaf("a"), h(0.5, leaf("b"), leaf("c"))));
        assert!(ab.observe("s", &three, true, Some(("horizontal", "a", "b"))).is_empty());
    }

    #[test]
    fn splits_across_are_even_at_a_half_and_floats_are_left_alone() {
        let mut ab = Autobalance::default();
        ab.observe("s", &view(h(0.5, leaf("a"), leaf("b"))), true, None);
        // b split top and bottom: each split is a run of one, already even.
        let got = ab.observe("s", &view(h(0.5, leaf("a"), split("vertical", 0.5, leaf("b"), leaf("c")))), true, None);
        assert!(got.is_empty());
        // A float opening is not a pane joining the layout.
        let mut v = view(h(0.5, leaf("a"), split("vertical", 0.5, leaf("b"), leaf("c"))));
        v["windows"][0]["layers"][1]["layout"] = leaf("other");
        assert!(ab.observe("s", &v, true, None).is_empty());
    }

    #[test]
    fn a_new_tab_or_another_session_starts_from_what_it_shows() {
        let mut ab = Autobalance::default();
        let uneven = view(h(0.5, leaf("a"), h(0.5, leaf("b"), leaf("c"))));
        assert!(ab.observe("s", &uneven, true, None).is_empty());
        let mut other = uneven.clone();
        other["session_id"] = json!("t");
        assert!(ab.observe("t", &other, true, None).is_empty());
    }
}
