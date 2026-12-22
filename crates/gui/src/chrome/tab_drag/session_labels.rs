use std::{cell::RefCell, rc::Rc};

use gpui_kit::{prelude::*, *};

use super::TabReorder;
use crate::workspace::Workspace;

#[derive(Clone, Default)]
pub(super) struct Labels(Rc<RefCell<Vec<Label>>>);

struct Label {
    /// None for the buttons drawn over a name or a row, which take no drop.
    target: Option<Target>,
    hitbox: Hitbox,
    /// Whether the last paint drew this slot's line.
    lined: bool,
}

/// Where a release puts the tab: a session, and the tab there it lands before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub host: String,
    pub session: String,
    /// None is the end of the session.
    pub before: Option<String>,
    /// Whether this is a place between the session's tabs, rather than its name.
    pub slot: bool,
}

const SLOT_LINE: Pixels = px(2.0);

impl Labels {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn record(&self, target: Option<Target>, hitbox: Hitbox) {
        if !hitbox.bounds.intersect(&hitbox.content_mask.bounds).is_empty() {
            self.0.borrow_mut().push(Label { target, hitbox, lined: false });
        }
    }

    fn with_hit<R>(&self, hit: impl Fn(&Hitbox) -> bool, read: impl FnOnce(&Label) -> R) -> Option<R> {
        let labels = self.0.borrow();
        // A row is recorded after its close button, so the last hit alone would let the row win.
        labels.iter().rev().filter(|label| hit(&label.hitbox)).min_by_key(|label| label.target.is_some()).map(read)
    }

    /// The name or slot under the pointer, unless it is in the session the tab came from: `source` on `host`.
    fn target(&self, host: &str, source: &str, hit: impl Fn(&Hitbox) -> bool) -> Option<Target> {
        self.with_hit(hit, |label| label.target.clone())?.filter(|to| to.host != host || to.session != source)
    }

    pub(super) fn target_at(&self, host: &str, source: &str, window: &Window) -> Option<Target> {
        // A drag uses the pointer hit even when typing suppresses GPUI's hover styles.
        self.target(host, source, |hitbox| hitbox.should_handle_scroll(window))
    }

    /// Forgets the last drag's line, which can still be on screen when the next drag starts.
    pub(super) fn forget_line(&self) {
        self.0.borrow_mut().iter_mut().for_each(|label| label.lined = false);
    }

    /// The slot whose line is on screen.
    pub(super) fn line(&self) -> Option<Target> {
        self.0.borrow().iter().find(|label| label.lined)?.target.clone()
    }

    /// Where a release puts the tab: at the line on screen, even if the pointer has moved since that paint.
    pub(super) fn drop_at(&self, host: &str, source: &str, window: &Window) -> Option<Target> {
        let hit = self.target_at(host, source, window)?;
        match self.line() {
            Some(line) => (line.host == hit.host && line.session == hit.session).then_some(line),
            None => Some(hit),
        }
    }

    #[cfg(test)]
    pub(super) fn record_rect(&self, host: String, session: String, bounds: Bounds<Pixels>, clip: Bounds<Pixels>) {
        self.record(
            Some(Target { host, session, before: None, slot: false }),
            Hitbox {
                id: HitboxId::placeholder(),
                bounds,
                content_mask: ContentMask { bounds: clip },
                behavior: HitboxBehavior::Normal,
            },
        );
    }

    #[cfg(test)]
    pub(super) fn target_rect(&self, host: &str, source: &str, pointer: Point<Pixels>) -> Option<Target> {
        self.target(host, source, |h| h.bounds.intersect(&h.content_mask.bounds).contains(&pointer))
    }

    fn watch(&self, label: AnyElement, host: &str, session: &str, tint: Option<Hsla>) -> AnyElement {
        let target = Target { host: host.to_owned(), session: session.to_owned(), before: None, slot: false };
        let labels = self.clone();
        let paint_labels = labels.clone();
        let wash = canvas(
            move |bounds, window, _| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let id = hitbox.id;
                labels.record(Some(target), hitbox);
                id
            },
            move |bounds, id, window, _| {
                // GPUI has resolved the frame's hitboxes by paint, including
                // clipping and any overlays inserted after the sidebar.
                if let Some(wash) = tint
                    && paint_labels.with_hit(|h| h.should_handle_scroll(window), |label| label.hitbox.id) == Some(id)
                {
                    window.paint_quad(fill(bounds, wash).corner_radii(px(5.0)));
                }
            },
        );
        div()
            .debug_selector(|| format!("session-name:{session}"))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .child(wash.absolute().inset_0())
            .child(label)
            .into_any_element()
    }
}

impl TabReorder {
    pub(crate) fn slot_line_shown(&self) -> bool {
        self.labels.line().is_some()
    }

    pub(in crate::chrome) fn session_label(
        &self,
        label: AnyElement,
        host: &str,
        session: &str,
        wash: Option<Hsla>,
    ) -> AnyElement {
        self.labels.watch(label, host, session, wash)
    }

    /// Lets a tab row take a drop: the upper half before `tab`, the lower half before `next`. No `tab` is an empty session.
    pub(in crate::chrome) fn drop_slots(
        &self,
        host: &str,
        session: &str,
        tab: Option<&str>,
        next: Option<&str>,
        line: Option<Hsla>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.transfer_preview {
            return None;
        }
        let empty = tab.is_none();
        let halves = [(tab, false), (next, true)].map(|(before, lower)| {
            let before = before.map(str::to_owned);
            (Target { host: host.to_owned(), session: session.to_owned(), before, slot: true }, lower)
        });
        let labels = self.labels.clone();
        let paint_labels = labels.clone();
        let slots = canvas(
            move |bounds, window, _| {
                let clip = window.content_mask().bounds;
                let half = size(bounds.size.width, bounds.size.height / 2.0);
                halves.map(|(target, lower)| {
                    let top = if lower { bounds.top() + half.height } else { bounds.top() };
                    let y = if lower && !empty { bounds.bottom() - SLOT_LINE } else { bounds.top() };
                    let edge = Bounds { origin: point(bounds.left(), y), size: size(bounds.size.width, SLOT_LINE) };
                    let area = Bounds { origin: point(bounds.left(), top), size: half };
                    let hitbox = window.insert_hitbox(area, HitboxBehavior::Normal);
                    let id = hitbox.id;
                    // With its line scrolled out of view, a drop here would not show where the tab lands.
                    if edge.intersect(&clip).size.height >= SLOT_LINE / 2.0 {
                        labels.record(Some(target), hitbox);
                    }
                    (id, edge)
                })
            },
            move |_, halves, window, _| {
                let Some(line) = line else { return };
                let hit = paint_labels.with_hit(|h| h.should_handle_scroll(window), |label| label.hitbox.id);
                if let Some((id, edge)) = halves.into_iter().find(|(id, _)| hit == Some(*id)) {
                    window.paint_quad(fill(edge, line));
                    paint_labels.0.borrow_mut().iter_mut().for_each(|label| label.lined |= label.hitbox.id == id);
                }
            },
        );
        Some(slots.absolute().inset_0())
    }

    /// Keeps drops off what these buttons cover; blocking the mouse would end the row's hover and hide them.
    pub(in crate::chrome) fn cover_drops<T: ParentElement + Styled>(&self, buttons: T) -> T {
        let labels = self.labels.clone();
        let cover = canvas(
            move |bounds, window, _| labels.record(None, window.insert_hitbox(bounds, HitboxBehavior::Normal)),
            |_, _, _, _| {},
        );
        buttons.relative().child(cover.absolute().inset_0())
    }
}

impl Workspace {
    /// Whether a release now would move the dragged tab to this session, between its tabs if `slot`.
    pub(in crate::chrome) fn takes_dragged_tab(&self, host: &str, session: &str, slot: bool) -> bool {
        self.tab_reorder.transfer_preview
            && self.tab_reorder.drag.as_ref().is_some_and(|drag| {
                let source = drag.track.session();
                let scope = drag.scope.as_ref();
                drag.started && self.check_tab_drop(scope, source, &drag.tab, host, session, slot).is_ok()
            })
    }

    /// The name or slot under the pointer that shows it would take the tab.
    #[cfg(test)]
    pub(crate) fn highlighted_target(&self, window: &Window) -> Option<Target> {
        let target = self.tab_reorder.labels.with_hit(|h| h.should_handle_scroll(window), |l| l.target.clone())??;
        self.takes_dragged_tab(&target.host, &target.session, target.slot).then_some(target)
    }

    pub(in crate::chrome) fn session_names_take_drops(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.settings.toolbar_layout.has_sidebar()
            && self.sidebar_open
            && !self.sidebar_state.is_filtering()
            && !self.sidebar_filter_focused(window, cx)
            && self.rename.is_none()
            && !self.tab_drag_obscured()
            && self.tab_reorder.drag.as_ref().is_some_and(|drag| drag.track.lane.axis == super::Axis::Y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_rendered_toast_blocks_the_sidebar_label_under_it() {
        use crate::{
            settings::{NotificationPosition, ToolbarLayout},
            workspace::tests::{install_test_switch, with_test_workspace_using},
        };
        use rex_core::session::SessionEntry;

        with_test_workspace_using(
            module_path!(),
            "a_rendered_toast_blocks_the_sidebar_label_under_it",
            true,
            |ws, cx| {
                let host = ws
                    .update(cx, |ws, _, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.notification_position = NotificationPosition::TopLeft;
                        ws.sidebar_open = true;
                        assert!(install_test_switch(ws, "shown", serde_json::Value::Null, cx));
                        ws.sessions.load(
                            vec![SessionEntry { id: "folded".into(), label: "Destination".into() }],
                            0,
                            ws.sessions.epoch(),
                        );
                        rex_core::server::canonical_address(ws.endpoint())
                    })
                    .unwrap();
                let draw =
                    |cx: &mut App| cx.update_window(ws.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                draw(cx);
                let pointer = ws
                    .update(cx, |ws, _, _| {
                        let labels = ws.tab_reorder.labels.0.borrow();
                        let bounds = labels
                            .iter()
                            .find(|label| label.target.as_ref().is_some_and(|to| to.session == "folded"))
                            .expect("sidebar must paint a destination label")
                            .hitbox
                            .bounds;
                        point(bounds.origin.x + px(12.0), bounds.origin.y + bounds.size.height * 0.75)
                    })
                    .unwrap();
                cx.update_window(ws.into(), |_, w, cx| {
                    w.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: pointer,
                            pressed_button: None,
                            modifiers: Modifiers::none(),
                        }),
                        cx,
                    );
                })
                .unwrap();
                let target = |cx: &mut App| {
                    ws.update(cx, |ws, window, _| ws.tab_reorder.labels.target_at(&host, "shown", window)).unwrap()
                };
                assert_eq!(target(cx).unwrap().session, "folded");

                ws.update(cx, |ws, _, _| {
                    ws.toast("This notification covers the destination label", true);
                    ws.toast.as_mut().unwrap().start -= std::time::Duration::from_millis(300);
                })
                .unwrap();
                draw(cx);
                assert_eq!(target(cx), None, "a drop must not pass through a toast");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn labels_use_the_clipped_area_and_ids_not_their_names() {
        let labels = Labels::default();
        let bounds = |x, y, w, h| Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) };
        let clip = bounds(0.0, 5.0, 85.0, 50.0);
        // These two folded sessions may have the same display name.
        labels.record_rect("here".into(), "folded-1".into(), bounds(4.0, 0.0, 70.0, 15.0), clip);
        labels.record_rect("here".into(), "folded-2".into(), bounds(4.0, 18.0, 70.0, 15.0), clip);
        labels.record_rect("there".into(), "folded-2".into(), bounds(4.0, 36.0, 70.0, 15.0), clip);
        let target = |host: &str, session: &str| {
            Some(Target { host: host.into(), session: session.into(), before: None, slot: false })
        };
        let at = |x, y| labels.target_rect("here", "folded-1", point(px(x), px(y)));
        assert_eq!(at(30.0, 24.0), target("here", "folded-2"));
        assert_eq!(at(30.0, 42.0), target("there", "folded-2"), "another host's name takes the drop and refuses it");
        assert_eq!(at(30.0, 7.0), None, "source label");
        assert_eq!(at(76.0, 24.0), None, "beside the label");
        let at = |x, y| labels.target_rect("here", "shown", point(px(x), px(y)));
        assert_eq!(at(30.0, 7.0), target("here", "folded-1"));
        assert_eq!(at(30.0, 3.0), None, "part of the label scrolled away");
        labels.clear();
        assert_eq!(at(30.0, 24.0), None, "a label is gone in the next frame");
    }
}
