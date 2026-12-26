//! ssh's questions, such as a key's passphrase or an account's password,
//! asked in the window. ssh runs rex-gui itself as its askpass program; that
//! copy relays the question over a private socket to this one, which shows
//! it and sends the answer straight back. Answers are never kept or logged.

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gpui_kit::{
    component::input::{Input, InputEvent, InputState},
    prelude::*,
    *,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::{
    popover,
    theme::{Theme, alpha, color},
    workspace::Workspace,
};

const CHECK_CONTEXT: &str = "check:";
const QUIET_CONTEXT: &str = "restore:";

// A restored connection can need a fresh forward long after startup. A
// question belongs to one setup, not to every future login in this window.
pub(crate) struct RestoredConnection {
    active: tokio::sync::watch::Receiver<Option<u64>>,
    pub(crate) revealed: bool,
}

impl RestoredConnection {
    pub(crate) fn new(window: WindowId) -> (Self, rex_core::ssh::ConnectionPrompts) {
        let (prompts, active) = rex_core::ssh::ConnectionPrompts::new(format!("{QUIET_CONTEXT}{}", window.as_u64()));
        (Self { active, revealed: false }, prompts)
    }
}

type Checks = std::sync::Mutex<std::collections::HashMap<u64, oneshot::Sender<()>>>;

fn checks() -> &'static Checks {
    static CHECKS: std::sync::OnceLock<Checks> = std::sync::OnceLock::new();
    CHECKS.get_or_init(Default::default)
}

/// Tags a check that must not open a dialog. ssh's question gets a cancel,
/// and the check learns that the host wanted to ask.
pub(crate) struct Unprompted {
    id: u64,
    asked: oneshot::Receiver<()>,
}

impl Unprompted {
    /// The tracker and the context to run the check's ssh under.
    pub(crate) fn new() -> (Self, String) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (tx, asked) = oneshot::channel();
        checks().lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        (Self { id, asked }, format!("{CHECK_CONTEXT}{id}"))
    }

    /// Resolves once ssh asks a question during the check.
    pub(crate) async fn asked(&mut self) -> bool {
        (&mut self.asked).await.is_ok()
    }
}

impl Drop for Unprompted {
    fn drop(&mut self) {
        checks().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.id);
    }
}

fn check_asked(context: &str) {
    let Some(id) = context.strip_prefix(CHECK_CONTEXT).and_then(|id| id.parse::<u64>().ok()) else { return };
    if let Some(tx) = checks().lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
        let _ = tx.send(());
    }
}

/// A question from ssh and where its answer goes.
pub struct AskRequest {
    prompt: String,
    reply: oneshot::Sender<Option<String>>,
    destination: Destination,
}

#[derive(Clone, Copy)]
enum Destination {
    Active,
    Probe(ProbeAsk),
    Restore { window: u64, attempt: u64 },
}

impl Destination {
    fn parse(context: Option<&str>) -> Option<Self> {
        let Some(context) = context else { return Some(Self::Active) };
        if let Some(restored) = context.strip_prefix(QUIET_CONTEXT) {
            let (window, attempt) = restored.split_once(':')?;
            return Some(Self::Restore { window: window.parse().ok()?, attempt: attempt.parse().ok()? });
        }
        ProbeAsk::parse(context).map(Self::Probe)
    }
}

#[derive(Clone, Copy)]
struct ProbeAsk {
    window: u64,
    request: u64,
}

impl ProbeAsk {
    fn parse(context: &str) -> Option<Self> {
        let (window, request) = context.split_once(':')?;
        Some(Self { window: window.parse().ok()?, request: request.parse().ok()? })
    }
}

/// The question on screen.
pub struct Ask {
    prompt: String,
    input: Entity<InputState>,
    focus: FocusHandle,
    prior_focus: Option<FocusHandle>,
    reply: Option<oneshot::Sender<Option<String>>>,
    destination: Destination,
    _expiry: Option<Task<()>>,
    _subscription: Subscription,
}

/// What ssh shows, without control characters and kept to a line or two.
fn tidy(prompt: &str) -> String {
    let flat: String = prompt.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let flat = flat.trim();
    if flat.chars().count() > 200 { flat.chars().take(200).collect::<String>() + "…" } else { flat.to_owned() }
}

/// Starts answering ssh's questions: registers this program as ssh's
/// askpass and listens for the questions it relays. They arrive on the
/// returned channel.
pub fn listen(rt: &tokio::runtime::Handle) -> Option<mpsc::UnboundedReceiver<AskRequest>> {
    let dir = rex_core::ssh::socket_dir().ok()?;
    // The pid prefix lets a later run sweep it once this process is gone.
    let socket = dir.join(format!("{}-askpass.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let listener = {
        let _guard = rt.enter();
        tokio::net::UnixListener::bind(&socket).ok()?
    };
    rex_core::ssh::set_askpass(std::env::current_exe().ok()?, socket);
    let (tx, rx) = mpsc::unbounded();
    rt.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                if BufReader::new(read).read_line(&mut line).await.is_err() {
                    return;
                }
                let Ok(request) = serde_json::from_str::<serde_json::Value>(&line) else { return };
                let Some(prompt) = request["prompt"].as_str().map(tidy) else { return };
                let context = request["context"].as_str();
                if let Some(check) = context.filter(|s| s.starts_with(CHECK_CONTEXT)) {
                    return check_asked(check);
                }
                let Some(destination) = Destination::parse(context) else { return };
                let (reply, answer) = oneshot::channel();
                if tx.unbounded_send(AskRequest { prompt, reply, destination }).is_err() {
                    return;
                }
                let msg = match answer.await {
                    Ok(Some(a)) => serde_json::json!({"answer": a}),
                    _ => serde_json::json!({"cancel": true}),
                };
                let _ = write.write_all(format!("{msg}\n").as_bytes()).await;
            });
        }
    });
    Some(rx)
}

/// Hands each question to the active workspace window, else the first one;
/// with no window to ask in, the question is cancelled.
pub fn route(mut rx: mpsc::UnboundedReceiver<AskRequest>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(req) = rx.next().await {
            cx.update(|cx| {
                let windows = crate::workspace::workspace_windows(cx);
                let target = match req.destination {
                    Destination::Probe(ProbeAsk { window, .. }) | Destination::Restore { window, .. } => {
                        windows.into_iter().find(|w| w.window_id().as_u64() == window)
                    }
                    Destination::Active => {
                        cx.active_window().and_then(|w| w.downcast::<Workspace>()).or_else(|| windows.first().copied())
                    }
                };
                match target {
                    Some(w) => {
                        let mut req = Some(req);
                        let _ = w.update(cx, |ws, window, cx| {
                            ws.with_palette_focus_change(window, cx, |ws, window, cx| {
                                ws.ask_ssh(req.take().unwrap(), window, cx);
                            });
                        });
                        if let Some(req) = req {
                            let _ = req.reply.send(None);
                        }
                    }
                    None => {
                        let _ = req.reply.send(None);
                    }
                }
            });
        }
    })
    .detach();
}

impl Workspace {
    /// Shows ssh's question. One question shows at a time; a second one
    /// while the first is up is cancelled, and ssh asks again.
    fn ask_ssh(&mut self, req: AskRequest, window: &mut Window, cx: &mut Context<Self>) {
        // An earlier expiry notification can still be queued when a new
        // attempt asks. Never let it cancel the newer question.
        self.settle_ssh_ask(window, cx);
        if self.ssh_ask.is_some() || !self.ssh_question_current(req.destination) {
            let _ = req.reply.send(None);
            return;
        }
        let (quiet, expiry) = if let Destination::Restore { attempt, .. } = req.destination {
            let Some(route) = &self.restored_ssh else { return };
            let mut active = route.active.clone();
            let expiry = cx.spawn_in(window, async move |this, cx| {
                let _ = active.wait_for(|id| *id != Some(attempt)).await;
                let _ = this.update_in(cx, |ws, window, cx| ws.settle_ssh_ask(window, cx));
            });
            (!route.revealed, Some(expiry))
        } else {
            (false, None)
        };
        let prior_focus = window.focused(cx);
        let focus = cx.focus_handle();
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = Self::subscribe_field(&input, window, cx, |ws, _, ev, window, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                ws.answer_ssh(true, window, cx);
            }
        });
        self.ssh_ask = Some(Ask {
            prompt: req.prompt,
            input,
            focus,
            prior_focus,
            reply: Some(req.reply),
            destination: req.destination,
            _expiry: expiry,
            _subscription: sub,
        });
        if !quiet {
            window.activate_window();
        }
        cx.notify();
    }

    fn ssh_question_current(&self, destination: Destination) -> bool {
        match destination {
            Destination::Active => true,
            Destination::Probe(probe) => self.host_sessions.probe_is_active(probe.request),
            Destination::Restore { attempt, .. } => {
                self.restored_ssh.as_ref().is_some_and(|route| *route.active.borrow() == Some(attempt))
            }
        }
    }

    pub(crate) fn settle_ssh_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ssh_ask.as_ref().is_some_and(|ask| !self.ssh_question_current(ask.destination)) {
            self.answer_ssh(false, window, cx);
        }
    }

    /// Sends the answer, or a cancel, and clears the field.
    pub fn answer_ssh(&mut self, give: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut ask) = self.ssh_ask.take() else { return };
        let answer =
            (give && self.ssh_question_current(ask.destination)).then(|| ask.input.read(cx).value().to_string());
        ask.input.update(cx, |i, cx| i.set_value("", window, cx));
        if let Some(reply) = ask.reply.take() {
            let _ = reply.send(answer);
        }
        if ask.focus.contains_focused(window, cx) || ask.input.read(cx).focus_handle(cx).is_focused(window) {
            ask.prior_focus.as_ref().unwrap_or(&self.surface.focus).focus(window, cx);
        }
        cx.notify();
    }

    pub fn ssh_ask_overlay(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.ssh_ask.as_ref()?;
        let title = "ssh is asking";
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .focusable()
                .tab_stop(true)
                .h(px(28.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .text_size(px(12.5))
                .cursor_pointer()
                .when(primary, |d| d.bg(color(theme.accent)).text_color(theme.on_accent()))
                .when(!primary, |d| d.bg(alpha(theme.faint, 0.2)).text_color(color(theme.text)))
                .child(label)
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(alpha(0x000000, 0.35))
                .occlude()
                .child(
                    popover::card(theme, 1.0)
                        .id("ssh-ask")
                        .role(Role::Dialog)
                        .aria_label(title)
                        .aria_description(ask.prompt.clone())
                        .track_focus(&ask.focus)
                        .w(px(420.0))
                        .p(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .capture_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                ws.answer_ssh(false, window, cx);
                                cx.stop_propagation();
                            } else if let Some(ask) = &ws.ssh_ask {
                                crate::a11y::dialog_tab(ev, &ask.focus, window, cx);
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(theme.text))
                                .child(title),
                        )
                        .child(div().text_size(px(12.5)).text_color(color(theme.muted)).child(ask.prompt.clone()))
                        .child(
                            popover::field_box(theme)
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&ask.input)
                                            .text_color(color(theme.text))
                                            .aria_label(ask.prompt.clone())
                                            .appearance(false)
                                            .bordered(false)
                                            .h(px(28.0))
                                            .px(px(0.0))
                                            .text_size(px(13.0)),
                                    ),
                                )
                                .map(|frame| {
                                    crate::text_field_chrome::field_frame(
                                        frame,
                                        ask.input.clone(),
                                        popover::FIELD_RADIUS,
                                        theme,
                                        theme.raised,
                                        true,
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.0))
                                .child(
                                    button("ssh-ask-cancel", "Cancel", false)
                                        .on_click(cx.listener(|ws, _, window, cx| ws.answer_ssh(false, window, cx))),
                                )
                                .child(
                                    button("ssh-ask-ok", "OK", true)
                                        .on_click(cx.listener(|ws, _, window, cx| ws.answer_ssh(true, window, cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
impl Workspace {
    pub(crate) fn show_test_ssh_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (reply, _) = oneshot::channel();
        let prompt = "Enter passphrase for key '/lab/key':".to_owned();
        self.ask_ssh(AskRequest { prompt, reply, destination: Destination::Active }, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::tidy;

    #[::core::prelude::v1::test]
    fn prompts_lose_control_characters_and_length() {
        assert_eq!(tidy("Enter passphrase for key '/k':\r\n"), "Enter passphrase for key '/k':");
        assert_eq!(tidy("a\x1b[31mb"), "a [31mb");
        assert_eq!(tidy(&"x".repeat(300)).chars().count(), 201);
    }
}
