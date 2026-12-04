use std::{cell::RefCell, rc::Rc};

use gpui_kit::{prelude::*, *};

use super::{Scope, TabReorder};
use crate::workspace::Workspace;

#[derive(Clone, Default)]
pub(super) struct Labels(Rc<RefCell<Vec<Label>>>);

struct Label {
    host: String,
    session: String,
    hitbox: Hitbox,
}

impl Labels {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn record(&self, host: String, session: String, hitbox: Hitbox) {
        if !hitbox.bounds.intersect(&hitbox.content_mask.bounds).is_empty() {
            self.0.borrow_mut().push(Label { host, session, hitbox });
        }
    }

    fn with_hit<R>(&self, hit: impl Fn(&Hitbox) -> bool, read: impl FnOnce(&Label) -> R) -> Option<R> {
        self.0.borrow().iter().rev().find(|label| hit(&label.hitbox)).map(read)
    }

    fn target(&self, scope: &Scope, hit: impl Fn(&Hitbox) -> bool) -> Option<String> {
        self.with_hit(hit, |label| {
            (label.host == scope.host && label.session != scope.session).then(|| label.session.clone())
        })?
    }

    pub(super) fn target_at(&self, scope: &Scope, window: &Window) -> Option<String> {
        self.target(scope, |hitbox| hitbox.is_hovered(window))
    }

    #[cfg(test)]
    pub(super) fn record_rect(&self, host: String, session: String, bounds: Bounds<Pixels>, clip: Bounds<Pixels>) {
        self.record(
            host,
            session,
            Hitbox {
                id: HitboxId::placeholder(),
                bounds,
                content_mask: ContentMask { bounds: clip },
                behavior: HitboxBehavior::Normal,
            },
        );
    }

    #[cfg(test)]
    pub(super) fn target_rect(&self, scope: &Scope, pointer: Point<Pixels>) -> Option<String> {
        self.target(scope, |h| h.bounds.intersect(&h.content_mask.bounds).contains(&pointer))
    }

    fn watch(&self, label: AnyElement, host: &str, session: &str, tint: Option<Hsla>) -> AnyElement {
        let (host, session, labels) = (host.to_owned(), session.to_owned(), self.clone());
        let paint_labels = labels.clone();
        let wash = canvas(
            move |bounds, window, _| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let id = hitbox.id;
                labels.record(host, session, hitbox);
                id
            },
            move |bounds, id, window, _| {
                // GPUI has resolved the frame's hitboxes by paint, including
                // clipping and any overlays inserted after the sidebar.
                if let Some(wash) = tint
                    && paint_labels.with_hit(|h| h.is_hovered(window), |label| label.hitbox.id) == Some(id)
                {
                    window.paint_quad(fill(bounds, wash).corner_radii(px(5.0)));
                }
            },
        );
        div()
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
    pub(in crate::chrome) fn session_label(
        &self,
        label: AnyElement,
        host: &str,
        session: &str,
        wash: Hsla,
    ) -> AnyElement {
        let tint = self.transfer_preview
            && self.drag.as_ref().is_some_and(|drag| {
                drag.started && drag.scope.as_ref().is_some_and(|scope| scope.host == host && scope.session != session)
            });
        self.labels.watch(label, host, session, tint.then_some(wash))
    }
}

impl Workspace {
    pub(in crate::chrome) fn tab_transfer_allowed(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.settings.toolbar_layout.has_sidebar()
            && self.sidebar_open
            && !self.sidebar_state.is_filtering()
            && !self.sidebar_filter_focused(window, cx)
            && self.rename.is_none()
            && !self.tab_drag_obscured()
            && self.tab_reorder.drag.as_ref().is_some_and(|drag| {
                drag.track.lane.axis == super::Axis::Y
                    && drag.scope.as_ref().is_some_and(|scope| {
                        drag.track.lane.session == scope.session && self.can_transfer_tab(scope, &drag.tab)
                    })
            })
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
                let scope = ws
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
                        Scope {
                            host: rex_core::server::canonical_address(ws.endpoint()),
                            connection: 1,
                            incarnation: 1,
                            navigation: 0,
                            session: "shown".into(),
                        }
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
                            .find(|label| label.session == "folded")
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
                    ws.update(cx, |ws, window, _| ws.tab_reorder.labels.target_at(&scope, window)).unwrap()
                };
                assert_eq!(target(cx).as_deref(), Some("folded"));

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
        // These two folded sessions may have the same display name. Their
        // labels are recorded without either the plus or chevron columns.
        labels.record_rect("here".into(), "folded-1".into(), bounds(4.0, 0.0, 70.0, 15.0), clip);
        labels.record_rect("here".into(), "folded-2".into(), bounds(4.0, 18.0, 70.0, 15.0), clip);
        labels.record_rect("there".into(), "folded-2".into(), bounds(4.0, 36.0, 70.0, 15.0), clip);
        let scope =
            Scope { host: "here".into(), connection: 1, incarnation: 1, navigation: 0, session: "folded-1".into() };
        let at = |x, y| labels.target_rect(&scope, point(px(x), px(y)));
        assert_eq!(at(30.0, 24.0).as_deref(), Some("folded-2"));
        assert_eq!(at(30.0, 42.0), None, "wrong host");
        assert_eq!(at(30.0, 7.0), None, "source label");
        assert_eq!(at(76.0, 24.0), None, "plus button");
        assert_eq!(at(95.0, 24.0), None, "chevron button");
        let other_source = Scope { session: "shown".into(), ..scope };
        let at = |x, y| labels.target_rect(&other_source, point(px(x), px(y)));
        assert_eq!(at(30.0, 7.0).as_deref(), Some("folded-1"));
        assert_eq!(at(30.0, 3.0), None, "part of the label scrolled away");
        labels.clear();
        assert_eq!(at(30.0, 24.0), None, "a label is gone in the next frame");
    }
}
