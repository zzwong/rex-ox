use gpui_kit::{prelude::*, *};

use super::{DiagnosticsWindow, Page, ReceiptDestination, model::ReceiptTicket};
use crate::{
    settings_window::kit,
    sidebar_hosts::ObserverId,
    theme::{Theme, color},
    workspace::{ReceiptStamp, Workspace, workspace_windows},
};

pub(super) struct Disclosure {
    expanded: bool,
    pub(super) focus: FocusHandle,
    subject_focus: FocusHandle,
    pub(super) subject_menu: bool,
    observer: Option<ObserverId>,
    subject_generation: u64,
    #[cfg(test)]
    start_center: std::rc::Rc<std::cell::Cell<Option<Point<Pixels>>>>,
}

impl Disclosure {
    pub(super) fn new(cx: &mut Context<DiagnosticsWindow>) -> Self {
        Self {
            expanded: false,
            focus: cx.focus_handle().tab_stop(true),
            subject_focus: cx.focus_handle().tab_stop(true),
            subject_menu: false,
            observer: None,
            subject_generation: 0,
            #[cfg(test)]
            start_center: Default::default(),
        }
    }

    pub(super) fn reset_subject(&mut self) {
        self.subject_menu = false;
        self.observer = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Controls {
    ticket: ReceiptTicket,
    stamp: ReceiptStamp,
    observer: Option<ObserverId>,
    subject_generation: u64,
}

#[derive(Clone, Copy)]
enum Action {
    Start,
    Copy,
    Clear,
}

impl Action {
    fn button(self) -> (&'static str, &'static str) {
        match self {
            Self::Start => ("receipt-start", "Start"),
            Self::Copy => ("receipt-copy", "Copy Receipt"),
            Self::Clear => ("receipt-clear", "Stop & Clear"),
        }
    }
}

enum Unavailable {
    Busy,
    Gone,
}

fn live_destination(
    destination: ReceiptDestination,
    cx: &App,
) -> Result<(WindowHandle<Workspace>, &Workspace), Unavailable> {
    let handle = workspace_windows(cx)
        .into_iter()
        .find(|handle| handle.window_id().as_u64() == destination.workspace.window)
        .ok_or(Unavailable::Gone)?;
    let ws = handle.read(cx).map_err(|_| Unavailable::Busy)?;
    let entity = handle.entity(cx).map_err(|_| Unavailable::Busy)?;
    if ws.receipt_destination(handle.window_id(), entity.entity_id()) != destination {
        return Err(Unavailable::Gone);
    }
    Ok((handle, ws))
}

pub(crate) fn receipt_changed(cx: &mut App) {
    for handle in cx.windows().into_iter().filter_map(|w| w.downcast::<DiagnosticsWindow>()) {
        let _ = handle.update(cx, |_, _, cx| cx.notify());
    }
}

impl DiagnosticsWindow {
    fn receipt_controls(&self, cx: &App) -> Option<Controls> {
        let ticket = self.selection.receipt_ticket()?;
        let (_, ws) = live_destination(ticket.destination, cx).ok()?;
        let stamp = ws.receipt_stamp();
        let observer = if stamp.armed { stamp.observer } else { self.receipt.observer };
        Some(Controls { ticket, stamp, observer, subject_generation: self.receipt.subject_generation })
    }

    fn activate_receipt(&mut self, controls: Controls, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Controls { ticket, stamp, observer, subject_generation } = controls;
        if self.page != Page::Server
            || !self.receipt.expanded
            || self.selection.receipt_ticket() != Some(ticket)
            || self.receipt.subject_generation != subject_generation
        {
            return;
        }
        let (handle, _) = match live_destination(ticket.destination, cx) {
            Ok(live) => live,
            Err(Unavailable::Busy) => {
                self.toast("This workspace is busy. Try again in a moment.", cx);
                return;
            }
            Err(Unavailable::Gone) => {
                self.sync_targets(window, cx);
                self.toast("That workspace is no longer selected. Check the server and try again.", cx);
                return;
            }
        };
        // No cached clipboard text crosses the hand-off to the workspace.
        let result = handle.update(cx, |ws, _, cx| {
            if ws.receipt_stamp() != stamp {
                return Err("The recording ended or changed. Check the controls and try again.");
            }
            match action {
                Action::Start if !stamp.armed => {
                    let result = if let Some(id) = observer {
                        ws.start_observer_receipt(ticket.destination, id, cx)
                    } else {
                        ws.start_receipt(ticket.destination, cx)
                    };
                    result.map(|()| None).map_err(|_| "Could not start recording. Check the subject and try again.")
                }
                Action::Copy if stamp.armed => {
                    ws.copy_receipt().map(Some).ok_or("The recording ended. Start a new one to record again.")
                }
                Action::Clear if stamp.armed => {
                    ws.clear_receipt();
                    Ok(None)
                }
                _ => Ok(None),
            }
        });
        match result {
            Ok(Ok(Some(text))) => self.copy(text, "receipt", cx),
            Ok(Ok(None)) => {
                self.receipt.observer = observer;
                self.receipt.focus.focus(window, cx);
                self.toast = None;
                cx.notify();
            }
            Ok(Err(message)) => self.toast(message, cx),
            Err(_) => self.toast("This workspace is unavailable. Check the server and try again.", cx),
        }
    }

    fn pick_receipt_subject(
        &mut self,
        controls: Controls,
        observer: Option<ObserverId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.receipt.subject_menu || self.receipt_controls(cx) != Some(controls) {
            return;
        }
        let Ok((handle, ws)) = live_destination(controls.ticket.destination, cx) else { return };
        if observer.is_some_and(|id| !ws.receipt_observers().any(|(candidate, _, _)| candidate == id)) {
            return;
        }
        if observer != controls.observer {
            if handle.update(cx, |ws, _, _| ws.clear_receipt()).is_err() {
                return;
            }
            self.receipt.subject_generation += 1;
            self.toast = None;
        }
        self.receipt.observer = observer;
        self.receipt.subject_menu = false;
        self.receipt.focus.focus(window, cx);
        cx.notify();
    }

    fn render_receipt_subject(
        &self,
        controls: Controls,
        observers: &[(ObserverId, String)],
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.receipt.subject_menu;
        let label = controls.observer.map_or("Active connection", |id| {
            observers
                .iter()
                .find(|(candidate, _)| *candidate == id)
                .map_or("Sidebar observer unavailable", |(_, name)| name.as_str())
        });
        let mut short_label: String = label.chars().take(22).collect();
        if short_label.len() < label.len() {
            short_label.push('…');
        }
        let accent = color(theme.accent);
        let trigger = crate::bounds::watching(
            kit::popup_trigger(
                "receipt-subject",
                "Receipt subject",
                &short_label,
                open,
                theme,
                cx.listener(|diag, _, _, cx| {
                    diag.receipt.subject_menu = !diag.receipt.subject_menu;
                    diag.target_menu = false;
                    cx.notify();
                }),
            )
            .aria_label(format!("Receipt subject, {label}"))
            .track_focus(&self.receipt.subject_focus)
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |s| s.border_color(accent)),
            "receipt-subject",
        );
        let menu = open.then(|| {
            let hover = kit::control_hover(theme);
            let mut menu = crate::popover::card(theme, 1.0)
                .id("receipt-subject-menu")
                .p(px(4.0))
                .w(px(260.0))
                .max_h(px(220.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));
            for (index, (id, name)) in std::iter::once((None, "Active connection"))
                .chain(observers.iter().map(|(id, name)| (Some(*id), name.as_str())))
                .enumerate()
            {
                let label = name.to_owned();
                let generation = id.map_or(0, |id| id.0);
                let selected = controls.observer == id;
                let row = div()
                    .id(format!("receipt-subject-{}-{generation}", controls.ticket.generation))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .focusable()
                    .tab_stop(true)
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .focus_visible(move |s| s.bg(hover))
                    .on_click(cx.listener(move |diag, _, window, cx| {
                        diag.pick_receipt_subject(controls, id, window, cx);
                    }))
                    .child(
                        div()
                            .w(px(16.0))
                            .flex_shrink_0()
                            .when(selected, |d| d.child(crate::icons::compact(crate::icons::IconName::Check))),
                    )
                    .child(div().min_w_0().truncate().child(label));
                menu = menu.child(match index {
                    0 => crate::bounds::watching(row, "receipt-subject-active"),
                    1 => crate::bounds::watching(row, "receipt-subject-first-observer"),
                    _ => row,
                });
            }
            if observers.is_empty() {
                menu = menu.child(kit::footnote("No sidebar observers in this workspace.", theme).px(px(8.0)));
            }
            crate::kinetic::untracked(menu).into_any_element()
        });
        kit::dropdown(trigger, menu)
    }

    pub(super) fn render_receipt(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let expanded = self.receipt.expanded;
        let hover = kit::control_hover(theme);
        let hovered = crate::themes::mix(theme.raised, if theme.dark { 0xffffff } else { 0x000000 }, 0.13);
        let accent = color(theme.accent);
        let focused_ink = color(theme.legible(theme.accent, [hovered]));
        let disclosure = div()
            .id("receipt-disclosure")
            .role(Role::Button)
            .aria_label("Local connection receipt")
            .aria_expanded(expanded)
            .track_focus(&self.receipt.focus)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .focus_visible(move |s| s.bg(hover).text_color(focused_ink))
            .on_click(cx.listener(|diag, _, _, cx| {
                diag.receipt.expanded = !diag.receipt.expanded;
                diag.receipt.subject_menu = false;
                cx.notify();
            }))
            .px(px(14.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .child(crate::icons::compact(if expanded {
                crate::icons::IconName::ChevronDown
            } else {
                crate::icons::IconName::ChevronRight
            }))
            .child("Local connection receipt");
        let mut rows = vec![crate::bounds::watching(disclosure, "receipt-disclosure").into_any_element()];
        if expanded {
            let active = self.receipt_controls(cx);
            let observers: Vec<_> = active
                .and_then(|controls| live_destination(controls.ticket.destination, cx).ok())
                .into_iter()
                .flat_map(|(_, ws)| ws.receipt_observers().map(|(id, name, _)| (id, name.to_owned())))
                .collect();
            let observer = active.and_then(|controls| controls.observer);
            let (status, actions): (_, &[_]) = match active {
                Some(controls) if controls.stamp.armed && observer.is_some() => {
                    ("Recording this sidebar observer.", &[Action::Copy, Action::Clear])
                }
                Some(controls) if controls.stamp.armed => {
                    ("Recording this connection.", &[Action::Copy, Action::Clear])
                }
                Some(_) if observer.is_some_and(|id| !observers.iter().any(|(candidate, _)| *candidate == id)) => {
                    ("Choose an available receipt subject.", &[])
                }
                Some(_) => ("Not recording.", &[Action::Start]),
                None => ("Choose an available workspace to record.", &[]),
            };
            let mut buttons = div().flex().flex_wrap().gap(px(8.0));
            if let Some(controls) = active {
                let Controls { ticket, stamp, subject_generation, .. } = controls;
                for &action in actions {
                    let (bounds_id, label) = action.button();
                    let ReceiptDestination { workspace, epoch } = ticket.destination;
                    // GPUI keeps a pending press by element ID across redraws.
                    let id = format!(
                        "{bounds_id}-{}-{}-{epoch}-{}-{}-{subject_generation}",
                        workspace.window, workspace.entity, ticket.generation, stamp.generation
                    );
                    let button = div()
                        .id(id)
                        .role(Role::Button)
                        .aria_label(label)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .focus_visible(move |s| s.border_color(accent))
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .rounded(px(7.0))
                        .bg(kit::control_bg(theme))
                        .px(px(12.0))
                        .py(px(4.0))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(move |diag, _, window, cx| {
                            diag.activate_receipt(controls, action, window, cx);
                        }))
                        .child(label);
                    #[cfg(test)]
                    let button = if matches!(action, Action::Start) {
                        use gpui_kit::base::ElementExt as _;
                        let center = self.receipt.start_center.clone();
                        button.on_prepaint(move |bounds, _, _| center.set(Some(bounds.center())))
                    } else {
                        button
                    };
                    buttons = buttons.child(crate::bounds::watching(button, bounds_id));
                }
            }
            let subject = active.map(|controls| self.render_receipt_subject(controls, &observers, theme, cx));
            rows.push(
                div()
                    .border_t_1()
                    .border_color(kit::hairline(theme))
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
                    .text_size(px(12.0))
                    .child(div().flex().items_center().justify_between().gap(px(8.0))
                        .child(div().font_weight(FontWeight::MEDIUM).child(status))
                        .children(subject))
                    .child(buttons)
                    .child("Nothing is recorded before you start. Closing Diagnostics keeps recording. The app clears the recording 10 minutes after Start.")
                    .child(div().text_color(color(theme.muted)).child(if observer.is_some() {
                        "Copies up to 128 observer status rows with scheduled retry delays. Times are relative to Start. The receipt excludes names and addresses."
                    } else {
                        "Copies up to 128 control, attachment, stream and input failure rows. A missing reply leaves the outcome unknown. Times are relative to Start. The receipt excludes terminal content, input text, names and addresses."
                    }))
                    .into_any_element(),
            );
        }
        kit::card(theme, rows).mb(px(10.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{
        Command,
        tests::{open_test_workspace, test_workspace_root, with_test_workspace_using},
    };

    fn show(ws: WindowHandle<Workspace>, cx: &mut App) -> WindowHandle<DiagnosticsWindow> {
        ws.update(cx, |ws, window, cx| ws.command_in(Command::Diagnostics, window, cx)).unwrap();
        cx.windows().iter().find_map(|w| w.downcast()).unwrap()
    }

    fn render_ticket(diag: WindowHandle<DiagnosticsWindow>, cx: &mut App) -> Controls {
        diag.update(cx, |diag, _, cx| {
            diag.receipt.expanded = true;
            diag.receipt_controls(cx).unwrap()
        })
        .unwrap()
    }

    fn activate(diag: WindowHandle<DiagnosticsWindow>, controls: Controls, action: Action, cx: &mut App) {
        diag.update(cx, |diag, window, cx| diag.activate_receipt(controls, action, window, cx)).unwrap();
    }

    fn clipboard(cx: &App) -> String {
        cx.read_from_clipboard().unwrap().text().unwrap()
    }

    #[::core::prelude::v1::test]
    fn receipt_subject_is_between_disclosure_and_start_in_tab_order() {
        with_test_workspace_using(
            module_path!(),
            "receipt_subject_is_between_disclosure_and_start_in_tab_order",
            true,
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
                ws.update(cx, |ws, _, _| ws.rt = rt.handle().clone()).unwrap();
                let diag = show(ws, cx);
                render_ticket(diag, cx);
                let (disclosure, subject) = diag
                    .update(cx, |diag, window, cx| {
                        let disclosure = diag.receipt.focus.clone();
                        disclosure.focus(window, cx);
                        (disclosure, diag.receipt.subject_focus.clone())
                    })
                    .unwrap();
                let press = |key: &str, shift, cx: &mut App| {
                    cx.update_window(diag.into(), |_, window, cx| {
                        window.draw(cx).clear(cx);
                        let keystroke = Keystroke {
                            key: key.into(),
                            modifiers: Modifiers { shift, ..Default::default() },
                            key_char: None,
                        };
                        window.dispatch_event(
                            KeyDownEvent {
                                keystroke: keystroke.clone(),
                                is_held: false,
                                prefer_character_input: false,
                            }
                            .to_platform_input(),
                            cx,
                        );
                        window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
                        window.focused(cx)
                    })
                    .unwrap()
                };
                assert_eq!(press("tab", false, cx), Some(subject.clone()));
                press("tab", false, cx);
                assert_eq!(press("tab", true, cx), Some(subject));
                assert_eq!(press("tab", true, cx), Some(disclosure));
                press("tab", false, cx);
                press("tab", false, cx);
                press("enter", false, cx);
                assert!(ws.read(cx).unwrap().receipt_stamp().armed);
            },
        );
    }

    #[::core::prelude::v1::test]
    fn receipt_buttons_recheck_same_label_selection_and_capture_generation() {
        with_test_workspace_using(
            module_path!(),
            "receipt_buttons_recheck_same_label_selection_and_capture_generation",
            true,
            |a, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
                a.update(cx, |ws, _, _| ws.rt = rt.handle().clone()).unwrap();
                let b = open_test_workspace(rt.handle(), cx);
                assert_eq!(
                    super::super::workspace_target(a, cx).unwrap().1.label,
                    super::super::workspace_target(b, cx).unwrap().1.label
                );
                let diag = show(a, cx);
                let inactive_a = render_ticket(diag, cx);
                activate(diag, inactive_a, Action::Start, cx);
                let old_a = render_ticket(diag, cx);
                assert!(old_a.stamp.armed);

                assert_eq!(show(b, cx), diag);
                assert!(a.read(cx).unwrap().copy_receipt().is_none());
                let inactive_b = render_ticket(diag, cx);
                assert_ne!(inactive_b.ticket.destination, old_a.ticket.destination);
                assert_eq!(show(a, cx), diag);
                let new_a = render_ticket(diag, cx);
                assert!(!new_a.stamp.armed);
                assert_ne!(new_a.ticket, old_a.ticket);
                activate(diag, new_a, Action::Start, cx);
                let armed_a = render_ticket(diag, cx);

                let sentinel = "untouched clipboard".to_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(sentinel.clone()));
                activate(diag, old_a, Action::Copy, cx);
                assert_eq!(clipboard(cx), sentinel);
                activate(diag, armed_a, Action::Clear, cx);
                let inactive = render_ticket(diag, cx);
                activate(diag, inactive, Action::Start, cx);
                activate(diag, armed_a, Action::Copy, cx);
                assert_eq!(clipboard(cx), sentinel);
                let current = render_ticket(diag, cx);
                diag.update(cx, |diag, window, cx| {
                    let at = std::time::UNIX_EPOCH;
                    let elapsed = std::time::Duration::ZERO;
                    diag.api.payload_input.update(cx, |input, cx| {
                        input.set_value(r#"{"payload":"rx922-request-canary"}"#, window, cx);
                    });
                    diag.selection.log.error(
                        "rx922-request-canary",
                        at,
                        elapsed,
                        "rx922-error-canary\n0 connected C654",
                    );
                    diag.selection.log.reply(
                        "rx922-request-canary",
                        at,
                        elapsed,
                        &serde_json::json!({
                            "reply": "rx922-reply-canary\n1 control lost C1",
                            "command": ["rx922-command-canary", "rx922-resume-canary"],
                            "env": {"FIXTURE": "rx922-env-canary"},
                            "question": "rx922-question-canary \\\"\\\"",
                            "block_id": "rx922-wire-id-canary",
                            "title": "rx922-pane-canary",
                        }),
                    );
                })
                .unwrap();
                activate(diag, current, Action::Copy, cx);
                assert!(clipboard(cx) == "receipt v1\nW1 H1\n0 connecting\n", "receipt included console fields");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn receipt_start_press_does_not_follow_a_replaced_root_after_redraw() {
        with_test_workspace_using(
            module_path!(),
            "receipt_start_press_does_not_follow_a_replaced_root_after_redraw",
            true,
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                ws.update(cx, |ws, _, _| ws.rt = rt.handle().clone()).unwrap();
                let diag = show(ws, cx);
                let before = render_ticket(diag, cx).ticket;
                let draw_start = |cx: &mut App| {
                    cx.update_window(diag.into(), |view, window, cx| {
                        let center =
                            view.downcast::<DiagnosticsWindow>().unwrap().read(cx).receipt.start_center.clone();
                        center.set(None);
                        window.draw(cx).clear(cx);
                        center.get().expect("Start drawn")
                    })
                    .unwrap()
                };
                let position = draw_start(cx);
                let send = |event, cx: &mut App| {
                    cx.update_window(diag.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
                };
                let down = MouseDownEvent { position, button: MouseButton::Left, click_count: 1, ..Default::default() };
                let up = MouseUpEvent { position, button: MouseButton::Left, click_count: 1, ..Default::default() };
                send(MouseMoveEvent { position, ..Default::default() }.to_platform_input(), cx);
                send(down.clone().to_platform_input(), cx);

                ws.update(cx, |_, window, cx| {
                    window.replace_root(cx, |window, cx| test_workspace_root(rt.handle(), window, cx));
                })
                .unwrap();
                diag.update(cx, |diag, window, cx| diag.sync_targets(window, cx)).unwrap();
                let after = render_ticket(diag, cx).ticket;
                assert_eq!(before.destination.workspace.window, after.destination.workspace.window);
                assert_ne!(before, after);
                assert_eq!(draw_start(cx), position);
                send(up.clone().to_platform_input(), cx);
                assert!(!ws.read(cx).unwrap().receipt_stamp().armed);

                send(down.to_platform_input(), cx);
                send(up.to_platform_input(), cx);
                assert!(ws.read(cx).unwrap().receipt_stamp().armed, "a fresh click must still start recording");
            },
        );
    }

    #[::core::prelude::v1::test]
    fn leased_workspace_is_busy_but_closed_workspace_erases_its_receipt() {
        with_test_workspace_using(
            module_path!(),
            "leased_workspace_is_busy_but_closed_workspace_erases_its_receipt",
            true,
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
                ws.update(cx, |ws, _, _| ws.rt = rt.handle().clone()).unwrap();
                let diag = show(ws, cx);
                let inactive = render_ticket(diag, cx);
                activate(diag, inactive, Action::Start, cx);
                let armed = render_ticket(diag, cx);
                let root = ws.entity(cx).unwrap();
                let sentinel = "untouched clipboard".to_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(sentinel.clone()));
                ws.update(cx, |_, _, cx| {
                    assert!(matches!(live_destination(armed.ticket.destination, cx), Err(Unavailable::Busy)));
                    activate(diag, armed, Action::Copy, cx);
                })
                .unwrap();
                assert_eq!(clipboard(cx), sentinel);
                assert!(root.read(cx).receipt_stamp().armed);
                ws.update(cx, |_, window, _| window.remove_window()).unwrap();
                assert!(matches!(live_destination(armed.ticket.destination, cx), Err(Unavailable::Gone)));
                assert!(root.read(cx).copy_receipt().is_none());
                activate(diag, armed, Action::Copy, cx);
                assert_eq!(clipboard(cx), sentinel);
            },
        );
    }
}
