use super::*;
use crate::{
    icons::{IconName, compact, sized},
    theme::{Theme, alpha, color},
    workspace::write_explicit_clipboard,
};

#[derive(PartialEq, Eq, Debug)]
pub(super) enum DownloadAction {
    Reveal,
    Copy,
}

pub(super) const FADE: Duration = Duration::from_millis(350);

pub(super) fn phase_label(direction: Direction, p: Progress) -> String {
    match p.phase {
        Phase::Preparing => "Preparing…".to_owned(),
        Phase::Copying => format!("Copying {} of {}", size_label(p.done), size_label(p.total)),
        Phase::Finishing => match direction {
            Direction::Upload | Direction::Drop => "Finishing on the server…".to_owned(),
            Direction::Download => "Finishing…".to_owned(),
        },
    }
}

impl Workspace {
    fn dismiss_transfer_card(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.file_transfer.job.as_ref().is_some_and(|job| job.id == id) && self.file_transfer.dismiss_ended() {
            cx.notify();
        }
    }

    fn reveal_download<F: Future<Output = bool> + 'static>(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
        reveal: impl FnOnce(&App, &Path) -> F,
    ) {
        let Some(path) = self.file_transfer.download_path(id, Instant::now()) else { return };
        let result = reveal(cx, path);
        cx.spawn(async move |this, cx| {
            if !result.await {
                let _ = this.update(cx, |ws, cx| {
                    ws.toast("Couldn't open the folder. Use Copy Path instead.", true);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn copy_download_path(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(text) = self.file_transfer.download_path_text(id, Instant::now()) {
            write_explicit_clipboard(text.clone(), cx);
            self.copied_toast("Copied", text);
            cx.notify();
        }
    }

    /// The running or just-finished job, as a card where toasts appear.
    pub(crate) fn transfer_card(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        max_w: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let job = self.file_transfer.job.as_ref()?;
        if self.file_transfer.quiet == Some(job.id) && matches!(job.state, State::Running { .. }) {
            return None;
        }
        let finishing_upload = job.finishing_upload();
        let (lead, text, detail, tone, shown, running): (AnyElement, String, Option<String>, u32, f32, bool) =
            match &job.state {
                State::Running { seen, .. } => {
                    let seen = if finishing_upload { Progress { phase: Phase::Finishing, ..*seen } } else { *seen };
                    let fraction = match seen.phase {
                        Phase::Preparing => 0.0,
                        Phase::Copying if seen.total > 0 => seen.done as f32 / seen.total as f32,
                        Phase::Copying => 0.0,
                        Phase::Finishing => 1.0,
                    };
                    (
                        crate::chrome::progress_pie(fraction, color(theme.accent)),
                        job.label.running(),
                        Some(job.label.progress(seen)),
                        theme.accent,
                        1.0,
                        true,
                    )
                }
                State::Ended { ended, at, .. } => {
                    let age = now.duration_since(*at);
                    let lasting = ended.tone == Tone::Failed;
                    if !lasting && age >= ENDED {
                        return None;
                    }
                    let shown = if !lasting && age >= ENDED - FADE && self.motion != crate::motion::Style::Off {
                        *animating = true;
                        1.0 - crate::motion::ease_out_cubic((age - (ENDED - FADE)).as_secs_f32() / FADE.as_secs_f32())
                    } else {
                        1.0
                    };
                    let (lead, tone) = match ended.tone {
                        Tone::Done => (
                            sized(IconName::Check, 15.0).text_color(alpha(theme.ok, shown)).into_any_element(),
                            theme.ok,
                        ),
                        Tone::Plain => (dot(alpha(theme.muted, shown)), theme.muted),
                        Tone::Failed => (dot(alpha(theme.danger, shown)), theme.danger),
                    };
                    (lead, ended.text.clone(), ended.detail.clone(), tone, shown, false)
                }
            };
        let id = job.id;
        let title = div().id(("transfer-status", id as usize)).truncate().child(text);
        let (title, skipped_note) = match &job.state {
            State::Ended { ended, .. } => {
                (crate::a11y::notice_status(title, ended.accessible_message), ended.skipped_note.clone())
            }
            _ => (title, None),
        };
        let download_button = |key: &'static str, label: &'static str| {
            div()
                .id((key, id as usize))
                .role(Role::Button)
                .flex_shrink_0()
                .h(px(22.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .text_size(px(12.0))
                .whitespace_nowrap()
                .cursor_pointer()
                .bg(alpha(theme.faint, 0.2 * shown))
                .hover(|d| d.bg(alpha(theme.faint, 0.34 * shown)))
                .child(label)
        };
        let actions = job.download_actions(now, folder_reveal::available());
        let reveal = actions.contains(&DownloadAction::Reveal).then(|| {
            let key = "transfer-show-in-folder";
            let button = download_button(key, "Show in Folder").on_click(cx.listener(move |ws, _, _, cx| {
                ws.reveal_download(id, cx, gpui_linux::reveal_path_with_result);
            }));
            crate::bounds::watching(button, key)
        });
        let copy = actions.contains(&DownloadAction::Copy).then(|| {
            let key = "transfer-copy-path";
            let button = download_button(key, "Copy Path")
                .on_click(cx.listener(move |ws, _, _, cx| ws.copy_download_path(id, cx)));
            crate::bounds::watching(button, key)
        });
        let button = if running && !finishing_upload && !job.settling() {
            let button = div()
                .id("transfer-cancel")
                .flex_shrink_0()
                .h(px(22.0))
                .px(px(9.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .text_size(px(12.0))
                .cursor_pointer()
                .bg(alpha(theme.faint, 0.2))
                .hover(|d| d.bg(alpha(theme.faint, 0.34)))
                .on_click(cx.listener(move |ws, _, _, cx| ws.cancel_transfer(id, cx)))
                .child("Cancel");
            Some(crate::bounds::watching(button, "transfer-cancel"))
        } else if !running {
            let button = div()
                .id("transfer-close")
                .role(Role::Button)
                .aria_label("Dismiss Notice")
                .on_a11y_action(accesskit::Action::Click, {
                    let workspace = cx.weak_entity();
                    move |_, _, cx| {
                        let _ = workspace.update(cx, |ws, cx| ws.dismiss_transfer_card(id, cx));
                    }
                })
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .size(px(18.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .hover(|d| d.bg(alpha(theme.muted, 0.16 * shown)))
                .on_click(cx.listener(move |ws, _, _, cx| ws.dismiss_transfer_card(id, cx)))
                .child(compact(IconName::X).text_color(alpha(theme.muted, shown)));
            Some(crate::bounds::watching(button, "transfer-close"))
        } else {
            None
        };
        Some(
            div()
                .id("transfer")
                .occlude()
                .max_w(px(max_w.min(460.0)))
                .flex()
                .items_center()
                .gap(px(10.0))
                .px(px(14.0))
                .py(px(8.0))
                .rounded(px(10.0))
                .bg(alpha(theme.raised, 0.97 * shown))
                .border_1()
                .border_color(alpha(tone, 0.45 * shown))
                .text_color(alpha(theme.text, shown))
                .shadow(vec![BoxShadow {
                    color: alpha(0x000000, 0.3 * shown),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(20.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(div().flex_shrink_0().child(lead))
                .child(div().min_w_0().flex().flex_col().gap(px(1.0)).child(title).children(detail.map(|detail| {
                    let line = div().text_size(px(11.5)).text_color(alpha(theme.muted, shown));
                    if let Some(note) = skipped_note {
                        // Clamping a long destination must not hide the count.
                        line.flex()
                            .flex_wrap()
                            .gap_x(px(3.0))
                            .child(div().min_w_0().line_clamp(2).child(detail))
                            .child(div().child(note))
                    } else {
                        // A failure's reason is worth more than one line.
                        line.map(|d| if running { d.truncate() } else { d.line_clamp(3) }).child(detail)
                    }
                })))
                .children(reveal)
                .children(copy)
                .children(button)
                .map(|d| crate::bounds::watching(d, "transfer"))
                .into_any_element(),
        )
    }
}

fn dot(ink: Hsla) -> AnyElement {
    div().size(px(7.0)).rounded_full().bg(ink).into_any_element()
}

#[cfg(test)]
mod tests;
