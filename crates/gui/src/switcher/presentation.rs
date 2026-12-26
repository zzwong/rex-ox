use std::time::Instant;

use gpui_kit::{component::input::Input, prelude::*, *};

mod accessibility;
#[cfg(test)]
mod legible_tests;

use accessibility::picker_option;
pub(crate) use accessibility::{PickerLabels, PickerSpeech, duplicate_session_suffixes};

use crate::{
    icons::{COMPACT, IconName, compact, icon, sized},
    popover, scrollbar_style,
    theme::{Theme, alpha, color},
    toolbar::PAD_X,
    workspace::{Command, Workspace},
};

use super::{
    Entry, PickerSurface, Switcher,
    entries::seed_selection,
    shortcuts::{SESSION_KEYS, session_shortcut_hint, session_shortcuts, shortcut_bindings},
};

const WIDTH: f32 = 340.0;
const MIN_WIDTH: f32 = 220.0;
pub(super) const ROW_H: f32 = 28.0;
pub(super) const HEADER_H: f32 = 24.0;
const PAD: f32 = 5.0;
const FIELD_H: f32 = 30.0;
/// Between the field and the first row.
const FIELD_GAP: f32 = 5.0;
pub(super) const MAX_LIST_H: f32 = 420.0;

/// Returns `(row_tops, content_height)`.
pub fn row_layout(entries: &[Entry]) -> (Vec<f32>, f32) {
    let mut y = 0.0;
    let mut tops = Vec::with_capacity(entries.len());
    for entry in entries {
        tops.push(y);
        y += entry.height();
    }
    (tops, y)
}

fn keep_selection_in_view(entries: &[Entry], tops: &[f32], selected: usize, scroll_y: f32, view_h: f32) -> f32 {
    if selected >= entries.len() || view_h <= 0.0 {
        return 0.0;
    }
    // Pull a preceding group header into view when landing on its first item.
    let top = if selected > 0
        && !matches!(entries[selected], Entry::HostHeader { .. })
        && matches!(entries[selected - 1], Entry::HostHeader { .. })
    {
        tops[selected - 1]
    } else {
        tops[selected]
    };
    let bottom = tops[selected] + entries[selected].height();
    if top < scroll_y {
        top
    } else if bottom > scroll_y + view_h {
        (bottom - view_h).max(0.0)
    } else {
        scroll_y
    }
}

fn thumb_geometry(content_h: f32, scroll_y: f32, view_h: f32) -> Option<(f32, f32)> {
    if content_h <= view_h + scrollbar_style::OVERFLOW_TOLERANCE || view_h <= 0.0 {
        return None;
    }
    let h = (view_h * (view_h / content_h)).max(scrollbar_style::MIN_LENGTH).min(view_h);
    let max_scroll = (content_h - view_h).max(1.0);
    let progress = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let top = ((view_h - h) * progress).max(0.0);
    Some((top, h))
}

fn highlighted_runs(text: &str, positions: &[usize], base: Hsla, hit_color: Hsla, weight: FontWeight) -> Div {
    if positions.is_empty() {
        return div().min_w_0().truncate().font_weight(weight).text_color(base).child(text.to_owned());
    }
    let mut runs = Vec::new();
    let mut run = String::new();
    let mut on = false;
    for (i, ch) in text.chars().enumerate() {
        let hit = positions.contains(&i);
        if hit != on && !run.is_empty() {
            runs.push((std::mem::take(&mut run), on));
        }
        on = hit;
        run.push(ch);
    }
    if !run.is_empty() {
        runs.push((run, on));
    }
    div().min_w_0().overflow_hidden().whitespace_nowrap().flex().flex_row().font_weight(weight).children(
        runs.into_iter().map(move |(chunk, hit)| {
            div()
                .text_color(if hit { hit_color } else { base })
                .when(hit, |d| d.font_weight(FontWeight::BOLD))
                .child(chunk)
        }),
    )
}

fn shortcut_label(hint: String, ink: Hsla) -> Div {
    crate::keycaps::keycaps(&hint, ink)
}

#[cfg(test)]
thread_local! {
    pub(crate) static LAID_OUT_NEW_SESSION_HINT: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

fn interactive_row(
    entry: &Entry,
    ink: Hsla,
    lit: bool,
    label: Option<&str>,
    surface: Option<PickerSurface>,
    cx: &mut Context<Workspace>,
    build: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> AnyElement {
    let row = div().relative().h(px(ROW_H)).mx(px(PAD)).px(px(8.0)).flex().items_center().gap(px(6.0)).text_color(ink);
    interactive_target(row, entry, lit, label, surface, cx, build)
}

fn interactive_target(
    row: Div,
    entry: &Entry,
    lit: bool,
    label: Option<&str>,
    surface: Option<PickerSurface>,
    cx: &mut Context<Workspace>,
    build: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
) -> AnyElement {
    let key = entry.selection_key().expect("interactive picker target");
    // Keep a press in progress attached to its target when rows move.
    let row = build(row.id(format!("switcher-{key:?}")));
    let Some(surface) = surface else { return row.into_any_element() };
    if matches!(entry, Entry::Session { offline: true, .. }) {
        return picker_option(row, entry, lit, label).into_any_element();
    }
    let hover_key = key.clone();
    let workspace = cx.weak_entity();
    let activate = move |window: &mut Window, cx: &mut App| {
        let _ = workspace.update(cx, |ws, cx| match surface {
            PickerSurface::Popover => ws.switcher_activate(&key, window, cx),
            PickerSurface::Palette => ws.palette_session_activate(&key, window, cx),
        });
    };
    let accessible_activate = activate.clone();
    let row = row
        .cursor_pointer()
        .on_mouse_move(cx.listener(move |ws, ev: &MouseMoveEvent, _, cx| {
            if surface == PickerSurface::Palette {
                ws.palette_session_hover(&hover_key, ev.position, cx);
                return;
            }
            if let Some(s) = ws.switcher.as_mut().filter(|s| !s.reveal.closing)
                && s.keyboard_pointer != Some(ev.position)
            {
                s.keyboard_pointer = None;
                if s.selected_key.as_ref() != Some(&hover_key) {
                    s.selected_key = Some(hover_key.clone());
                    cx.notify();
                }
            }
        }))
        .on_click(move |_, window, cx| activate(window, cx))
        // A clipped row has no safe pointer position for a synthesized click.
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| accessible_activate(window, cx));
    picker_option(row, entry, lit, label).into_any_element()
}

impl Switcher {
    pub(super) fn update_list_layout(&mut self, entries: &[Entry], selected: Option<usize>) {
        let (tops, content_h) = row_layout(entries);
        self.content_h = content_h;
        if let Some(i) = selected {
            self.scroll_y = keep_selection_in_view(entries, &tops, i, self.scroll_y, self.view_h);
        }
    }
}

impl Workspace {
    /// The switcher hanging under the session chip, which is `bar_h` down the
    /// window: the toolbar's bottom edge.
    pub fn switcher_overlay(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        hang: popover::Hang,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.switcher.as_ref()?;
        let entries = self.switcher_entries(cx);
        let query = self.switcher_query(cx);
        let bar_h = hang.depth();
        let style = self.motion;
        let activity: Vec<_> = entries
            .iter()
            .map(|e| match e {
                Entry::Session { is_current_host: true, id, .. } => self.session_summary(id),
                Entry::Session { host_canonical, id, .. } => self.host_session_summary(host_canonical, id),
                _ => None,
            })
            .collect();
        let contexts: Vec<_> = entries
            .iter()
            .map(|entry| match entry {
                Entry::Session { is_current_host: true, id, .. } => self.session_context(id, true, false),
                _ => None,
            })
            .collect();
        let toolbar_lead = self.bar_pads()[0] - PAD_X + self.toolbar.window_buttons[0].width();
        let s = self.switcher.as_mut()?;
        let open = s.reveal.step(style, now, animating);
        if s.reveal.gone() {
            self.switcher = None;
            return None;
        }
        let new_keys = self.keys.hint(&Command::NewSession);

        seed_selection(&entries, &query, &mut s.selected_key);
        let selected = s.selection_index(&entries);
        let labels = PickerLabels::new(&entries);
        if !s.reveal.closing {
            s.speech.observe(labels.selected(&entries, selected), PickerSurface::Popover, s.input.entity_id(), cx);
        }
        let (tops, content_h) = row_layout(&entries);
        let max_list_h =
            (viewport.height.as_f32() - bar_h - PAD - FIELD_H - FIELD_GAP - PAD - 16.0).clamp(ROW_H * 3.0, MAX_LIST_H);
        let view_h = content_h.min(max_list_h);
        if s.view_h != view_h
            && let Some(i) = selected
        {
            s.scroll_y = keep_selection_in_view(&entries, &tops, i, s.scroll_y, view_h);
        }
        s.view_h = view_h;
        s.content_h = content_h;
        let max_scroll = (content_h - view_h).max(0.0);
        if s.reveal.closing || !self.surface.window_active {
            s.flick.stop();
        }
        let delta = s.flick.step(cx);
        s.scroll_y = (s.scroll_y - delta).clamp(0.0, max_scroll);
        if delta != 0. && (s.scroll_y == 0. || s.scroll_y == max_scroll) {
            s.flick.stop();
        }
        *animating |= s.flick.running();
        let scroll_y = s.scroll_y;
        let card_w = (viewport.width.as_f32() - 2.0 * PAD_X).clamp(MIN_WIDTH, WIDTH);
        let layout = self.settings.toolbar_layout;
        let left_anchor = crate::toolbar::chip_left(layout, self.settings.show_back_forward_buttons)
            + if layout.has_sidebar() { 0.0 } else { toolbar_lead };
        let card_left = left_anchor.min((viewport.width.as_f32() - card_w - PAD_X).max(PAD_X));
        // The toolbar's chip is taller than the title row's, so the card
        // tucks further under it.
        let overlap = if layout.has_sidebar() { 2.0 } else { 8.0 };

        let height = PAD + FIELD_H + FIELD_GAP + view_h + PAD;
        let (w, h) = popover::revealed(card_w, height, open);
        let mut numbered = session_shortcuts(&entries).peekable();
        let bindings = shortcut_bindings(&entries);
        let new_keys = new_keys.as_deref().filter(|k| {
            !bindings.iter().zip(SESSION_KEYS).any(|(key, digit)| key.is_some() && *k == session_shortcut_hint(digit))
        });
        let surface = (!s.reveal.closing).then_some(PickerSurface::Popover);
        let list: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let number_hint = numbered.next_if(|(row, _)| *row == i).map(|(_, digit)| session_shortcut_hint(digit));
                PickerRow {
                    theme,
                    lit: selected == Some(i),
                    surface,
                    number_hint,
                    new_keys,
                    mark: activity[i],
                    context: contexts[i].as_deref(),
                }
                .render(entry, labels.get(i), cx)
            })
            .collect();

        s.shortcuts.note_drawn(bindings);
        let thumb = thumb_geometry(content_h, scroll_y, view_h);
        if s.thumb_y != scroll_y {
            s.thumb_y = scroll_y;
            s.thumb.moved(now);
        }
        let thumb_opacity = s.thumb.step(now, style == crate::motion::Style::Off, animating, cx);
        let input = s.input.clone();
        Some(
            hang.inset(overlap)
                .place(div().absolute().left(px(card_left)), open)
                .child(
                    crate::bounds::watching(popover::card(theme, open), "switcher")
                        .id("switcher")
                        .occlude()
                        .w(px(w))
                        .h(px(h))
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .child(
                            popover::field_box(theme)
                                .mx(px(PAD))
                                .mt(px(PAD))
                                .mb(px(FIELD_GAP))
                                .child(icon(IconName::Search).text_color(color(theme.muted)))
                                .child(
                                    div().flex_1().min_w_0().child(
                                        Input::new(&input)
                                            .appearance(false)
                                            .bordered(false)
                                            .h(px(28.0))
                                            .px(px(0.0))
                                            .text_size(px(13.0)),
                                    ),
                                )
                                .when(!query.is_empty(), |frame| {
                                    frame.child(
                                        div()
                                            .id("clear-session-search")
                                            .role(Role::Button)
                                            .aria_label("Clear session search")
                                            .size(px(18.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.0))
                                            .text_color(color(theme.muted))
                                            .cursor_pointer()
                                            .hover(|d| d.bg(alpha(theme.text, 0.1)).text_color(color(theme.text)))
                                            .child(compact(IconName::X))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_click(cx.listener(|ws, _, window, cx| {
                                                if let Some(s) = ws.switcher.as_ref().filter(|s| !s.reveal.closing) {
                                                    s.input.update(cx, |input, cx| {
                                                        input.replace_all("", window, cx);
                                                        input.focus(window, cx);
                                                    });
                                                }
                                            })),
                                    )
                                })
                                .map(|frame| {
                                    crate::text_field_chrome::field_frame(
                                        frame,
                                        input.clone(),
                                        crate::popover::FIELD_RADIUS,
                                        theme,
                                        theme.raised,
                                        true,
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id("switcher-list")
                                .debug_selector(|| "switcher-list".into())
                                .when(surface.is_some(), |list| list.role(Role::List).aria_label("Session results"))
                                .relative()
                                .h(px(view_h))
                                .overflow_hidden()
                                .on_scroll(cx.listener(move |ws, ev: &ScrollEvent, _, cx| {
                                    let dy = ev.delta.pixel_delta(px(ROW_H)).y.as_f32();
                                    if let Some(s) = ws.switcher.as_mut() {
                                        let max = (s.content_h - s.view_h).max(0.0);
                                        s.scroll_y = (s.scroll_y - dy).clamp(0.0, max);
                                        s.flick.input(ev, dy, cx);
                                    }
                                    cx.notify();
                                }))
                                .children(
                                    selected
                                        .map(|i| popover::highlight(theme, tops[i] - scroll_y, entries[i].height())),
                                )
                                .child(div().absolute().top(px(-scroll_y)).left_0().right_0().children(list))
                                .children(thumb.filter(|_| thumb_opacity > 0.0).map(|(ty, th)| {
                                    div()
                                        .absolute()
                                        .top(px(ty))
                                        .right(px(2.0))
                                        .w(scrollbar_style::WIDTH)
                                        .h(px(th))
                                        .rounded(scrollbar_style::RADIUS)
                                        .bg(scrollbar_style::thumb_color(theme))
                                        .opacity(thumb_opacity)
                                })),
                        )
                        .children(surface.map(|_| s.speech.status())),
                )
                .into_any_element(),
        )
    }
}

pub(crate) struct PickerRow<'a> {
    pub theme: &'a Theme,
    pub lit: bool,
    pub surface: Option<PickerSurface>,
    pub number_hint: Option<String>,
    pub new_keys: Option<&'a str>,
    /// The session's summary mark, if it has one; see `activity::summary_mark`.
    pub mark: Option<crate::activity::SummaryMark>,
    pub context: Option<&'a str>,
}

impl PickerRow<'_> {
    pub(crate) fn render(self, entry: &Entry, label: Option<&str>, cx: &mut Context<Workspace>) -> AnyElement {
        let Self { theme, lit, surface, number_hint, new_keys, mark, context } = self;
        let on_accent = theme.on_accent();
        let hint_on_accent = |opacity| if theme.high_contrast { on_accent } else { on_accent.opacity(opacity) };
        let hovered = crate::themes::mix(theme.raised, theme.text, 0.1);
        let accent_c = color(theme.legible(theme.accent, [theme.raised, hovered]));
        match entry {
            Entry::Separator => popover::separator(theme).into_any_element(),
            Entry::HostHeader { host_canonical, host_name, host_icon, online, reconnect, status, .. } => {
                let ink = if lit { on_accent } else { color(theme.muted) };
                let hint = if lit { on_accent } else { accent_c };
                let button = div()
                    .w(px(24.0))
                    .h(px(22.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .child(compact(crate::icons::NEW_SESSION).text_color(if *online { ink } else { ink.opacity(0.4) }));
                let action = if *online {
                    interactive_target(button, entry, lit, label, surface, cx, |button| {
                        button
                            .hover(|d| d.bg(if lit { on_accent.opacity(0.18) } else { alpha(theme.text, 0.1) }))
                            .tooltip(crate::settings_window::kit::text_tooltip(
                                format!("New Session on {host_name}").into(),
                                theme,
                            ))
                    })
                } else if *reconnect {
                    // The header is the target; this names what it does.
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hint)
                        .child(compact(IconName::RotateCcw))
                        .child("Reconnect")
                        .into_any_element()
                } else {
                    button.into_any_element()
                };
                let row = div()
                    .h(px(HEADER_H))
                    .mx(px(PAD))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .rounded(px(5.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink)
                    .child(sized(*host_icon, 13.0).text_color(ink))
                    .child(div().flex_1().min_w_0().truncate().child(host_name.clone()).map(|name| {
                        if surface.is_some() && !*reconnect {
                            let label =
                                status.map_or_else(|| host_name.clone(), |status| format!("{host_name}, {status}"));
                            name.id(format!("switcher-host-{host_canonical}"))
                                .role(Role::Heading)
                                .aria_label(label)
                                .into_any_element()
                        } else {
                            name.into_any_element()
                        }
                    }))
                    .children(status.map(|st| div().flex_shrink_0().text_size(px(10.5)).child(st)))
                    .child(action);
                if *reconnect {
                    interactive_target(row, entry, lit, label, surface, cx, |row| {
                        row.hover(|d| d.bg(if lit { on_accent.opacity(0.18) } else { alpha(theme.text, 0.1) }))
                    })
                } else {
                    row.into_any_element()
                }
            }
            Entry::Notice { text } => div()
                .h(px(ROW_H))
                .mx(px(PAD))
                .px(px(10.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(color(popover::secondary_text(theme)))
                .child(div().truncate().child(text.clone()))
                .id(format!("switcher-notice-{text}"))
                .when(surface.is_some(), |row| row.role(Role::Label).aria_label(text.clone()))
                .into_any_element(),
            Entry::Session { offline, label: name, current, label_matches, is_current_host, id, .. } => {
                let ink = if lit { on_accent } else { color(theme.text) };
                let hit = if lit { on_accent } else { accent_c };
                let hint_ink = if lit || theme.high_contrast { ink } else { color(theme.muted) };
                // The session menu acts through this window's connection,
                // so only this host's live sessions offer it.
                let menu = (*is_current_host && !*offline && surface == Some(PickerSurface::Popover)).then(|| {
                    let id = id.clone();
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        ws.open_session_menu(&id, ev.position, window, cx);
                    })
                });
                interactive_row(entry, ink, lit, label, surface, cx, |row| {
                    row.when(*offline, |row| row.opacity(0.45))
                        .when_some(menu, |row, open| row.on_mouse_down(MouseButton::Right, open))
                        .child(if *current {
                            compact(IconName::Check).into_any_element()
                        } else {
                            // Keep every session label on the same column as the
                            // current session's checkmark.
                            div().w(px(COMPACT)).flex_shrink_0().into_any_element()
                        })
                        // The badge sits against the name,
                        // and the rest of the row keeps its columns.
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(highlighted_runs(name, label_matches, ink, hit, FontWeight::MEDIUM))
                                .children(mark.map(|mark| crate::tab_status::status_badge(mark, theme)))
                                .children(context.map(|context| {
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(hint_ink)
                                        .child(context.to_owned())
                                })),
                        )
                        .when_some(number_hint.as_ref(), |d, hint| d.aria_description(hint.clone()))
                        .children(number_hint.map(|hint| shortcut_label(hint, hint_ink)))
                })
            }
            Entry::RetryHost { host_name, reason, show_host, .. } => {
                let ink = if lit { on_accent } else { color(theme.muted) };
                let hint = if lit { hint_on_accent(0.9) } else { accent_c };
                let text = if *show_host { format!("{host_name}: {reason}") } else { (*reason).to_owned() };
                interactive_row(entry, ink, lit, label, surface, cx, |row| {
                    row.child(compact(IconName::CircleAlert).text_color(if lit {
                        on_accent
                    } else {
                        color(theme.legible(theme.danger, [theme.raised]))
                    }))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.0)).child(text))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hint)
                            .child("Retry"),
                    )
                })
            }
            Entry::ResumeHost { .. } => {
                let ink = if lit { on_accent } else { color(theme.muted) };
                let hint = if lit { hint_on_accent(0.9) } else { accent_c };
                interactive_row(entry, ink, lit, label, surface, cx, |row| {
                    row.child(compact(IconName::Play).text_color(if lit { on_accent } else { color(theme.muted) }))
                        .child(div().flex_1().min_w_0().truncate().text_size(px(12.0)).child("Paused"))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hint)
                                .child("Resume"),
                        )
                })
            }
            Entry::Create { query: typed, host_name, multi_host, .. } => {
                let ink = if lit { on_accent } else { color(theme.text) };
                let text = if *multi_host {
                    format!("Create “{typed}” on {host_name}")
                } else {
                    format!("Create “{typed}”")
                };
                interactive_row(entry, ink, lit, label, surface, cx, |row| {
                    row.child(compact(crate::icons::NEW_SESSION))
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(text))
                })
            }
            Entry::NewSession { host_name, is_current_host, query, .. } => {
                let ink = if lit { on_accent } else { color(theme.text) };
                let hint = if lit || theme.high_contrast { ink } else { color(popover::secondary_text(theme)) };
                let text = match (is_current_host, query.as_deref()) {
                    (true, Some(name)) => format!("New Session “{name}”"),
                    (true, None) => "New Session".into(),
                    (false, _) => format!("New Session on {host_name}"),
                };
                let keys = new_keys.filter(|_| *is_current_host);
                interactive_row(entry, ink, lit, label, surface, cx, |row| {
                    row.child(compact(crate::icons::NEW_SESSION))
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(text))
                        .when_some(keys, |d, k| d.aria_description(k.to_owned()))
                        .children(keys.map(|k| {
                            let label = shortcut_label(k.to_owned(), hint);
                            #[cfg(test)]
                            let label = {
                                use gpui_kit::base::ElementExt as _;

                                let key = k.to_owned();
                                label.on_prepaint(move |_, _, _| {
                                    LAID_OUT_NEW_SESSION_HINT.set(Some(key.clone()));
                                })
                            };
                            label
                        }))
                })
            }
            Entry::AddRemoteHost => {
                let ink = if lit { on_accent } else { color(theme.text) };
                interactive_row(entry, ink, lit, label, surface, cx, |row| {
                    row.child(compact(IconName::Globe))
                        .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child("Add Remote Host…"))
                })
            }
        }
    }
}
