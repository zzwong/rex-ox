use std::{
    cell::Cell,
    hash::{BuildHasher, BuildHasherDefault, DefaultHasher},
    rc::Rc,
    time::Instant,
};

use gpui_kit::{
    Role as AccessibleRole,
    base::ElementExt as _,
    component::input::{Backspace, Input, MoveLeft, MoveRight, Paste},
    prelude::*,
    *,
};
use rex_core::prompt;

use super::{
    Action, CARD_PAD, ClosedLine, FIELD_GAP, FIELD_H, FOOTER_H, Glyph, Item, LIST_PAD, Line, Mode, ROW_H, RenderedRow,
    SECTION_H, SLIDE,
    captions::empty_footer,
    card_width,
    layout::{card_top_for, row_height, thumb_geometry},
};
use crate::{
    a11y::Control,
    dirs::Step,
    fuzzy::Match,
    icons::{IconName, compact, icon},
    scrollbar_style,
    switcher::{Entry as PickerEntry, PickerLabels, PickerRow, PickerSurface},
    theme::{Theme, alpha, color},
    workspace::{Command, Workspace, file_transfer::Page},
};

/// The selection pill's inset from the card's sides.
const INSET: f32 = 8.0;

const LIFT: f32 = 6.0;

#[derive(Clone, Debug)]
pub(super) struct Footer {
    hints: Vec<(SharedString, &'static str)>,
    dimmed: bool,
}

fn slide_opacity(slide: f32) -> f32 {
    1.0 - (slide.abs() / SLIDE).min(1.0) * 0.7
}

impl super::Palette {
    fn glyphs(&self) -> bool {
        if self.mode == Mode::Commands {
            return card_width(self.viewport) >= 400.0;
        }
        self.mode != Mode::Sessions && self.shown.iter().any(|(i, _)| self.items[*i].glyph != Glyph::None)
    }

    fn footer(&self, submitting: bool, query: &str) -> Option<Footer> {
        let mut hints = if submitting { Vec::new() } else { self.footer_hints(self.availability) };
        let dimmed = empty_footer(&self.mode, &mut hints, self.lines.is_empty());
        if self.mode == Mode::AddHost {
            if self.host_save.action(query).is_some() {
                hints.push(("Save".into(), "↩"));
            } else if self.chosen().is_none() {
                return None;
            }
        }
        Some(Footer { hints, dimmed })
    }

    pub(super) fn snapshot(&mut self, keys: Option<String>, submitting: bool, cx: &App) -> super::ClosedPalette {
        let rows = self.visible();
        let selected = (self.selected < self.shown.len())
            .then(|| self.line_of(self.selected))
            .and_then(|line| line.checked_sub(self.first))
            .filter(|&i| i < rows);
        self.reveal.close();
        let query = self.query(cx);
        let mut snapshot = super::ClosedPalette {
            footer: self.footer(submitting, &query),
            query,
            placeholder: self.placeholder.clone(),
            section: self.section(),
            chip: self.chip(),
            lines: Vec::with_capacity(rows),
            new_session_keys: keys,
            list_height: self.list_layout().viewport_height(),
            list_message: self.list_message(cx),
            glyphs: self.glyphs(),
            reveal: self.reveal,
            slide: self.slide.value(),
            empty_text: self.empty_text(cx),
            selected,
            width: card_width(self.viewport),
            top: card_top_for(self.viewport.height.as_f32()),
        };
        // Only the painted rows survive dismissal. Move their contents so
        // closing never clones the actions or their arguments.
        for line in self.lines.iter().skip(self.first).take(rows) {
            let take = |item: &mut Item| Box::new(std::mem::replace(item, Item::new("", Action::Back)));
            snapshot.lines.push(match *line {
                Line::Heading(title) => ClosedLine::Heading(title.to_owned()),
                Line::Row(n) => {
                    let (i, m) = &self.shown[n];
                    let item = take(&mut self.step.items[*i]);
                    let reason = self.availability.why(&item.action);
                    ClosedLine::Row(item, m.clone(), reason, false)
                }
                Line::Picker(i) => ClosedLine::Picker(self.sessions.entries[i].clone()),
                Line::DisabledHost(i) => ClosedLine::Row(
                    take(&mut self.step.items[i]),
                    Match { score: 0, positions: Vec::new() },
                    None,
                    true,
                ),
            });
        }
        snapshot
    }
}

fn palette_listener<E: 'static>(
    cx: &Context<Workspace>,
    handle: impl Fn(&mut Workspace, &E, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl Fn(&E, &mut Window, &mut App) + 'static {
    cx.listener(move |ws, event, window, cx| {
        ws.palette_event(window, cx, |ws, window, cx| handle(ws, event, window, cx));
    })
}

impl Workspace {
    /// Draws the palette, sized to fit `viewport` down to the smallest window.
    pub fn palette_overlay_in(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.palette.is_some() {
            if self.surface.key.allows_stage_input() {
                self.palette_snapshot = None;
            }
            return self.palette_card(theme, now, animating, viewport, window, cx);
        }
        self.palette_fade(theme, now, animating, cx)
    }

    fn palette_fade(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.palette_snapshot.as_ref()?;
        let mut look = crate::anything::Look::of(self, now);
        look.show_artwork = false;
        let snapshot = self.palette_snapshot.as_mut()?;
        let open = snapshot.reveal.step(self.motion, now, animating);
        if snapshot.reveal.gone() {
            self.palette_snapshot = None;
            return None;
        }
        let rows: Vec<AnyElement> = snapshot
            .lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let selected = snapshot.selected == Some(i);
                match line {
                    ClosedLine::Heading(title) => section(title.clone().into(), theme).into_any_element(),
                    ClosedLine::Row(item, m, reason, disabled) => {
                        row(item, m, selected, snapshot.glyphs || *disabled, theme, &look, *reason)
                            .when(*disabled, |d| d.opacity(0.55))
                            .into_any_element()
                    }
                    ClosedLine::Picker(entry) => palette_picker_row(
                        entry,
                        selected,
                        None,
                        snapshot.new_session_keys.as_deref(),
                        (None, None),
                        theme,
                        cx,
                    ),
                }
            })
            .collect();
        let empty = snapshot.lines.is_empty();
        let header_empty = snapshot.query.is_empty();
        let header_text: SharedString =
            if header_empty { snapshot.placeholder.clone() } else { snapshot.query.clone().into() };
        let field = div()
            .h(px(FIELD_H))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .rounded(px(8.0))
            .bg(field_fill(theme))
            .child(field_lead(snapshot.chip.clone(), theme))
            .child(
                div()
                    .text_color(color(if header_empty { placeholder_ink(theme) } else { theme.text }))
                    .truncate()
                    .child(header_text),
            );
        let body = div()
            .relative()
            .left(px(snapshot.slide))
            .opacity(slide_opacity(snapshot.slide))
            .pt(px(FIELD_GAP))
            .pb(px(LIST_PAD))
            .children(snapshot.section.clone().map(|s| section(s, theme)))
            .child(div().h(px(snapshot.list_height)).children(rows))
            .children(snapshot.list_message.clone().map(|text| host_message(text, false, theme)))
            .when(empty && snapshot.list_message.is_none(), |d| d.child(empty_row(snapshot.empty_text, theme)));
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .top(px(snapshot.top - LIFT * (1.0 - open)))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .opacity(open)
                        .child(
                            card(theme, snapshot.width)
                                .child(div().p(px(CARD_PAD)).pb_0().child(field))
                                .child(body)
                                .children(snapshot.footer.as_ref().map(|f| footer(&f.hints, f.dimmed, theme))),
                        ),
                )
                .into_any_element(),
        )
    }

    fn palette_card(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        viewport: Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.refresh_palette_sessions(cx);
        self.refresh_tab_session_picker(cx);
        self.sync_forward_picker(cx);
        self.sync_rename_step(cx);
        let style = self.motion;
        let flash = self.palette_flash.map(|t| now.duration_since(t).as_secs_f32());
        self.refresh_anything_items(cx);
        let mut look = crate::anything::Look::of(self, now);
        let availability = self.palette_availability();
        let heading = self.palette.as_ref()?.section_in(self, |prefix| {
            crate::toolbar::text_width(window, prefix, 11.0, FontWeight::SEMIBOLD) + 2.0 * (SECTION_INSET + 1.0)
                <= card_width(viewport)
        });
        let reply_notice = self.script_question_reply_notice();
        let submitting = self.script_question_submitting();
        let context_ids: Vec<_> = self
            .palette
            .as_ref()?
            .sessions
            .entries
            .iter()
            .map(|entry| match entry {
                PickerEntry::Session { is_current_host: true, id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let contexts: Vec<_> =
            context_ids.iter().map(|id| id.as_deref().and_then(|id| self.session_context(id, true, false))).collect();
        let p = self.palette.as_mut()?;
        p.stale = false;
        p.fit_view(viewport, availability);
        if submitting || !window.is_window_active() {
            p.flick.stop();
        }
        let delta = p.flick.step(cx);
        let selected = p.selected;
        p.scroll_pixels(-delta, p.flick_y);
        *animating |= p.flick.running();
        if selected != p.selected {
            self.preview_selected(cx);
        }
        let p = self.palette.as_mut()?;
        let layout = p.list_layout();
        let list_viewport_h = p.list_height;
        let clip = p.clip_top;
        let (visible, max_first) = (layout.visible(p.first), layout.max_first());
        let painted = p.visible();
        let top = card_top_for(viewport.height.as_f32());
        let enter = p.reveal.step(style, now, animating);
        let first = p.first;
        let slide = p.slide.step(style, now);
        let body_opacity = slide_opacity(slide);
        look.show_artwork = enter >= 1.0 && body_opacity >= 1.0;
        *animating |= !p.slide.settled() || flash.is_some_and(|f| f < 0.2);

        let commands = p.mode == Mode::Commands;
        let keybindings = matches!(p.mode, Mode::Keybinding { .. });
        let sessions = p.mode == Mode::Sessions;
        let session_labels = sessions.then(|| PickerLabels::new(&p.sessions.entries));
        if let Some(labels) = &session_labels {
            let selected = p.shown.get(p.selected).map(|(i, _)| *i);
            let target = labels.selected(&p.sessions.entries, selected);
            p.session_speech.observe(target, PickerSurface::Palette, p.input.entity_id(), cx);
        }
        let transfer_browser = matches!(p.mode, Mode::Dirs(purpose) if purpose.transfers());
        let transfer_choices =
            matches!(p.mode, Mode::Transfer(Page::Source { .. } | Page::Confirm(_) | Page::Leave { .. }));
        let dialog_title = if transfer_choices { p.chip() } else { p.dialog_title() };
        // A new sheet must not inherit the previous sheet's announcement nodes.
        let card_id: SharedString = if transfer_browser || transfer_choices {
            format!("palette-transfer-{:?}", p.input.entity_id()).into()
        } else {
            "palette-card".into()
        };
        let transfer_detail = match &p.mode {
            Mode::Transfer(page) => page.detail(),
            _ => None,
        };
        let transfer_summary = transfer_detail.as_ref().map(|(lines, note)| transfer_summary(lines, note));
        let mut transfer_announcement = None;
        let mut pin_announcement = None;
        let question_picks = p.prompt.as_ref().is_some_and(|a| a.prompt.kind != prompt::Kind::Input);
        let glyphs = p.glyphs();
        let new_session_keys = sessions.then(|| self.keys.hint(&Command::NewSession)).flatten();
        let mut status_moving = false;
        let query = p.input.read(cx).value();
        let visible_lines = p.lines.iter().skip(first).take(painted);
        let rows: Vec<AnyElement> = visible_lines
            .map(|line| {
                let n = match line {
                    Line::Heading(title) => return section((*title).into(), theme).into_any_element(),
                    Line::Picker(i) => {
                        return palette_picker_row(
                            &p.sessions.entries[*i],
                            p.picker_row_index(*i) == Some(p.selected),
                            Some(PickerSurface::Palette),
                            new_session_keys.as_deref(),
                            (session_labels.as_ref().and_then(|labels| labels.get(*i)), contexts[*i].as_deref()),
                            theme,
                            cx,
                        );
                    }
                    Line::DisabledHost(i) => {
                        return row(
                            &p.items[*i],
                            &Match { score: 0, positions: Vec::new() },
                            false,
                            true,
                            theme,
                            &look,
                            None,
                        )
                        .id("palette-row")
                        .opacity(0.55)
                        .into_any_element();
                    }
                    Line::Row(n) => *n,
                };
                let (i, m) = &p.shown[n];
                let item = &p.items[*i];
                // The row that Enter will open is the only row highlighted,
                // including when wrapping or scrolling to another page.
                let lit = n == p.selected;
                #[cfg(feature = "terminal-bench")]
                crate::anything::bench_row(item, n, lit);
                let flashing = lit && flash.is_some_and(|f| f < 0.2);
                status_moving |= look.moving && item.place.as_ref().is_some_and(|p| p.animates(look.each));
                let rendered = Rc::new(RenderedRow::new(p, query.clone(), n, item));
                let hovered = rendered.clone();
                let pressed = rendered.clone();
                let transfer_action = (transfer_browser || transfer_choices).then(|| rendered.clone());
                // Keep the element ID stable when filtering moves a source row.
                let browser_id = transfer_browser.then(|| transfer_browser_row_id(&item.action)).flatten();
                let id = if let Some(id) = browser_id {
                    id
                } else if p.mode == Mode::Modes {
                    mode_row_id(item).into()
                } else if matches!(item.action, Action::ChooseTailnetPeer { .. }) {
                    format!("palette-tailnet-{:?}-{}-{i}", rendered.input, p.tailnet_request).into()
                } else {
                    format!("palette-row-{:?}-{i}", rendered.input).into()
                };
                let unavailable = availability.why(&item.action);
                let row = row(item, m, lit, glyphs, theme, &look, unavailable)
                    .id(id)
                    .when(matches!(item.action, Action::Tick(_)), |d| {
                        d.aria_toggled(if item.current { Toggled::True } else { Toggled::False })
                    })
                    .when(dialog_title.is_some() && !question_picks && !transfer_choices, |d| {
                        d.role(AccessibleRole::Button).aria_label(item.title.clone())
                    })
                    .when(flashing, |d| d.opacity(0.85))
                    .when(submitting, |d| d.cursor(CursorStyle::Arrow))
                    .when(!submitting, |d| {
                        d.on_mouse_move(palette_listener(cx, move |ws, ev: &MouseMoveEvent, _, cx| {
                            if let Some(p) = ws.palette_input(cx)
                                && p.keyboard_pointer != Some(ev.position)
                                && p.matches_rendered_row(&hovered, cx)
                            {
                                p.keyboard_pointer = None;
                                if p.selected != n {
                                    p.selected = n;
                                    ws.preview_selected(cx);
                                    cx.notify();
                                }
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            palette_listener(cx, move |ws, _, _, cx| {
                                if let Some(p) = ws.palette_input(cx) {
                                    p.pressed_row = p.matches_rendered_row(&pressed, cx).then(|| pressed.clone());
                                }
                            }),
                        )
                        .on_click(palette_listener(cx, move |ws, _, window, cx| {
                            let pressed = ws.palette_input(cx).and_then(|p| p.pressed_row.take());
                            if pressed.is_some_and(|row| {
                                row.input == rendered.input
                                    && row.mode == rendered.mode
                                    && row.action == rendered.action
                            }) {
                                ws.accept_rendered_palette_row(&rendered, window, cx);
                            }
                        }))
                    })
                    .map(|d| {
                        if crate::bounds::enabled() {
                            crate::bounds::watching(d, format!("palette-row-{n}"))
                        } else {
                            d
                        }
                    });
                if let Some(rendered) = transfer_action {
                    if lit {
                        transfer_announcement = Some(if transfer_choices {
                            let choice = format!("Enter: {}", item.title);
                            // Screen readers may coalesce same-frame announcements. Read
                            // the warning with the first choice instead of competing with it.
                            match &transfer_summary {
                                Some(summary) if *i == 0 => format!("{summary} {choice}"),
                                _ => choice,
                            }
                        } else {
                            transfer_highlight(item)
                        });
                    }
                    let workspace = cx.weak_entity();
                    transfer_row(row, item, lit, transfer_browser)
                        .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                            let _ =
                                workspace.update(cx, |ws, cx| ws.accept_rendered_palette_row(&rendered, window, cx));
                        })
                        .into_any_element()
                } else if let Some(place) = item.place.as_deref()
                    && let Some(pin) = &place.pin
                {
                    if lit {
                        // Keep terminal titles and host details out of the live region.
                        pin_announcement =
                            Some(format!("Result {} of {}. {}", n + 1, p.shown.len(), pin.description()));
                    }
                    let name = if place.detail.is_empty() {
                        item.title.clone()
                    } else {
                        format!("{} · {}", item.title, place.detail)
                    };
                    result_option(
                        row,
                        name.into(),
                        Some(pin.description()),
                        lit,
                        None,
                        !submitting && unavailable.is_none(),
                    )
                    .into_any_element()
                } else if commands || keybindings || question_picks {
                    result_option(row, item.title.clone().into(), item.keys.as_deref(), lit, unavailable, !submitting)
                        .into_any_element()
                } else if submitting {
                    Control::new(row, false).into_any_element()
                } else {
                    row.into_any_element()
                }
            })
            .collect();
        let empty = p.lines.is_empty();
        let empty_text = p.empty_text(cx);
        let (message, message_is_error) = match reply_notice {
            Some((text, error)) => (Some(crate::keycaps::Message::plain(text.into())), error),
            None => (p.list_message(cx), p.message_is_error()),
        };
        let position = first as f32 + p.lines.get(first).map_or(0., |line| clip / p.line_height(line));
        let thumb = thumb_geometry(p.lines.len(), position, visible, max_first, list_viewport_h);
        if p.thumb_first != position {
            p.thumb_first = position;
            p.thumb.moved(now);
        }
        let thumb_opacity = p.thumb.step(now, style == crate::motion::Style::Off, animating, cx);
        let card_w = card_width(viewport);
        let foot = p.footer(submitting, &query);
        let browsing = p.browse.is_some();
        let startup_command = matches!(p.mode, Mode::Setting(crate::setting_actions::STARTUP_COMMAND_ACTION));
        let has_text = !query.is_empty();
        let radius = px(8.0);
        let field_label = if transfer_browser { p.section() } else { dialog_title.clone() };
        let field = div()
            .h(px(FIELD_H))
            .flex()
            .items_center()
            .gap(px(2.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .rounded(radius)
            .bg(field_fill(theme))
            .child(field_lead(p.chip(), theme))
            .child(div().flex_1().min_w_0().map(|d| {
                if submitting {
                    // Keep the focus ID, but leave the editor off the dispatch path. Read-only
                    // editors still handle selection, whether it comes from keys or the pointer.
                    return d
                        .track_focus(&p.input.read(cx).focus_handle(cx))
                        .px(px(4.0))
                        .text_size(px(13.0))
                        .text_color(color(if has_text { theme.text } else { placeholder_ink(theme) }))
                        .truncate()
                        .child(if has_text { query.clone() } else { p.placeholder.clone() });
                }
                d.child(
                    Input::new(&p.input)
                        .when_some(field_label, |input, title| input.aria_label(title))
                        .appearance(false)
                        .bordered(false)
                        .text_color(color(theme.text))
                        .text_size(px(13.0))
                        .h(px(FIELD_H))
                        .px(px(4.0)),
                )
            }))
            .when(browsing && has_text, |d| {
                d.child(
                    div()
                        .id("palette-clear")
                        .size(px(16.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(alpha(theme.muted, 0.55))
                        .hover(|d| d.bg(color(theme.muted)))
                        .active(|d| d.opacity(0.7))
                        .cursor_pointer()
                        .text_size(px(10.0))
                        .text_color(color(theme.raised))
                        .child(compact(IconName::X))
                        .on_click(cx.listener(|ws, _, window, cx| ws.browse_field(String::new(), window, cx))),
                )
            })
            .map(|frame| {
                crate::text_field_chrome::field_frame(frame, p.input.clone(), radius, theme, theme.raised, true)
            });
        let list_top = Rc::new(Cell::new(Pixels::ZERO));
        let list = div()
            .id("palette-list")
            .when(commands, |d| d.role(AccessibleRole::ListBox).aria_label("Command results"))
            .when(keybindings, |d| d.role(AccessibleRole::ListBox).aria_label("Choose a Key to Remove It"))
            .when(sessions, |d| d.role(AccessibleRole::List).aria_label("Session results"))
            .when(question_picks, |d| d.role(AccessibleRole::ListBox))
            .when(transfer_browser, |d| d.role(AccessibleRole::ListBox).aria_label("Transfer results"))
            .when(transfer_choices, |d| d.role(AccessibleRole::Group))
            .relative()
            .h(px(list_viewport_h))
            .overflow_hidden()
            .on_prepaint({
                let list_top = Rc::clone(&list_top);
                move |bounds, _, _| list_top.set(bounds.origin.y)
            })
            .on_scroll(palette_listener(cx, move |ws, ev: &ScrollEvent, _, cx| {
                let dy = ev.delta.pixel_delta(px(ROW_H)).y.as_f32();
                let y = (ev.position.y - list_top.get()).as_f32();
                let Some(p) = ws.palette_input(cx) else { return };
                let moved = if crate::kinetic::finger(ev) {
                    p.flick_y = y;
                    let launched = p.flick.input(ev, dy, cx);
                    if launched {
                        cx.notify();
                    }
                    p.scroll_pixels(-dy, y)
                } else {
                    p.wheel(-dy / ROW_H, y)
                };
                if moved {
                    ws.preview_selected(cx);
                    cx.notify();
                }
            }))
            .child(div().absolute().top(px(-clip)).left_0().right_0().children(rows))
            .children(thumb.filter(|_| thumb_opacity > 0.0).map(|(y, h)| {
                div()
                    .absolute()
                    .top(px(y))
                    .right(px(1.0))
                    .w(scrollbar_style::WIDTH)
                    .h(px(h))
                    .rounded(scrollbar_style::RADIUS)
                    .bg(scrollbar_style::thumb_color(theme))
                    .opacity(thumb_opacity)
            }));
        let body = div()
            .relative()
            .left(px(slide))
            .opacity(body_opacity)
            .pt(px(FIELD_GAP))
            .pb(px(LIST_PAD))
            .children(heading.map(|s| section(s, theme)))
            .children(p.browse_hint.map(|hint| section(hint.into(), theme)))
            .when_some(
                match &p.mode {
                    Mode::RestartServer(target) => Some(target),
                    _ => None,
                },
                |d, target| {
                    d.child(
                        div()
                            .px(px(12.0))
                            .py(px(7.0))
                            .text_center()
                            .text_size(px(12.0))
                            .text_color(color(theme.text))
                            .child(target.warning())
                            .child(div().mt(px(4.0)).text_color(color(theme.muted)).child(target.unit().to_owned())),
                    )
                },
            )
            .when_some(transfer_detail.zip(transfer_summary), |d, ((lines, note), spoken)| {
                d.child(
                    transfer_review_label(spoken)
                        .px(px(12.0))
                        .py(px(7.0))
                        .text_center()
                        .text_size(px(12.0))
                        .text_color(color(theme.text))
                        .children(lines.into_iter().map(|line| div().child(line)))
                        .child(div().mt(px(4.0)).text_color(color(theme.muted)).child(note)),
                )
            })
            .child(list)
            .children(sessions.then(|| p.session_speech.status()))
            .when(empty && message.is_none(), |d| {
                let row = empty_row(empty_text, theme);
                if transfer_browser || transfer_choices {
                    d.child(palette_status(row, "transfer-empty", empty_text))
                } else {
                    d.child(row)
                }
            })
            .children(message.map(|text| host_message(text, message_is_error, theme)));
        if status_moving {
            self.status_tick();
        }

        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .id("palette-dismiss-layer")
                .occlude()
                .on_any_mouse_down(palette_listener(cx, |ws, _, window, cx| {
                    cx.stop_propagation();
                    ws.dismiss_palette(window, cx);
                }))
                .child(
                    div()
                        .id("palette")
                        .absolute()
                        .top(px(top - LIFT * (1.0 - enter)))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .opacity(enter)
                        .child(
                            card(theme, card_w)
                                .id(card_id)
                                .when_some(dialog_title, |d, title| d.role(AccessibleRole::Dialog).aria_label(title))
                                .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                                .capture_key_down(palette_listener(cx, Self::palette_key))
                                .when(startup_command, |card| {
                                    card.capture_action(cx.listener(|ws, _: &Paste, window, cx| {
                                        // Paste exactly the text checked here, not a second read of
                                        // the clipboard through the input's normal Paste handler.
                                        cx.stop_propagation();
                                        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                                            return;
                                        };
                                        if let Some(error) = startup_paste_error(&text) {
                                            ws.after_palette_closed(window, cx, |ws, _, cx| {
                                                ws.toast(error, true);
                                                cx.notify();
                                            });
                                        } else if let Some(p) = ws.palette_input(cx) {
                                            p.input.clone().update(cx, |input, cx| input.replace(text, window, cx));
                                        }
                                    }))
                                })
                                .capture_action(palette_listener(cx, |ws, _: &Backspace, window, cx| {
                                    ws.palette_edit("backspace", window, cx);
                                }))
                                .capture_action(palette_listener(cx, |ws, _: &MoveLeft, window, cx| {
                                    ws.palette_edit("left", window, cx);
                                }))
                                .capture_action(palette_listener(cx, |ws, _: &MoveRight, window, cx| {
                                    ws.palette_edit("right", window, cx);
                                }))
                                .child(div().p(px(CARD_PAD)).pb_0().child(field))
                                .child(body)
                                .when_some(foot, |d, foot| {
                                    let footer = footer(&foot.hints, foot.dimmed, theme);
                                    // Keep keyboard focus in the field, but announce the painted row
                                    // whose action the key hints describe.
                                    match (transfer_announcement, pin_announcement) {
                                        (Some(text), _) => d.child(palette_status(footer, "transfer-highlight", text)),
                                        (_, Some(text)) => d.child(palette_status(footer, "pin-highlight", text)),
                                        _ => d.child(footer),
                                    }
                                }),
                        )
                        .map(|d| crate::bounds::watching(d, "palette")),
                )
                .into_any_element(),
        )
    }
}

fn mode_row_id(item: &Item) -> SharedString {
    if item.action == Action::Run(Command::CopyMode) {
        "palette-mode-builtin-copy".into()
    } else {
        format!("palette-mode-server-{}", item.title).into()
    }
}

fn palette_picker_row(
    entry: &PickerEntry,
    lit: bool,
    surface: Option<PickerSurface>,
    new_keys: Option<&str>,
    (label, context): (Option<&str>, Option<&str>),
    theme: &Theme,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let row =
        PickerRow { theme, lit, surface, number_hint: None, new_keys, mark: None, context }.render(entry, label, cx);
    div()
        .relative()
        .h(px(entry.height()))
        .flex_shrink_0()
        .when(lit, |d| d.child(crate::popover::highlight(theme, 0.0, entry.height())))
        .child(row)
        .into_any_element()
}

fn startup_paste_error(text: &str) -> Option<&'static str> {
    if text.contains('\0') {
        Some("A startup command cannot contain a NUL character.")
    } else if text.contains(['\r', '\n']) {
        Some("Paste the startup command on one line.")
    } else if text.contains('\t') {
        Some("Use Terminal › Shell in Settings to enter a startup command with tabs.")
    } else {
        None
    }
}

fn field_lead(chip: Option<SharedString>, theme: &Theme) -> AnyElement {
    if let Some(chip) = chip {
        div()
            .px(px(6.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .bg(alpha(theme.text, 0.12))
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(theme.text))
            .child(chip)
            .into_any_element()
    } else {
        icon(IconName::Search).text_color(color(theme.muted)).into_any_element()
    }
}

fn host_message(text: crate::keycaps::Message, error: bool, theme: &Theme) -> Div {
    let ink = match error {
        true => crate::keycaps::legible_ink(theme, theme.danger, theme.raised),
        false => color(theme.muted).into(),
    };
    div()
        .px(px(12.0))
        .py(px(7.0))
        .text_center()
        .text_size(px(12.0))
        .text_color(ink.text)
        .child(text.draw("palette-shortcut-message", ink))
}

/// The search field's fill: a step off the card, either way.
fn field_fill(theme: &Theme) -> Hsla {
    alpha(theme.text, if theme.dark { 0.09 } else { 0.06 })
}

fn placeholder_ink(theme: &Theme) -> u32 {
    theme.legible(theme.muted, [crate::themes::mix(theme.raised, theme.text, field_fill(theme).a)])
}

fn card(theme: &Theme, width: f32) -> Div {
    div()
        .w(px(width))
        .overflow_hidden()
        .rounded(px(12.0))
        .bg(color(theme.raised))
        .border_1()
        .border_color(theme.interface_edge(alpha(theme.text, if theme.dark { 0.12 } else { 0.16 })))
        .shadow(crate::popover::shadow(theme, 1.0))
}

const SECTION_INSET: f32 = INSET + 10.0;

fn section(title: SharedString, theme: &Theme) -> impl IntoElement {
    div()
        .h(px(SECTION_H))
        .px(px(SECTION_INSET))
        .flex()
        .items_center()
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme.muted))
        .child(div().min_w_0().truncate().child(title))
}

fn empty_row(text: &'static str, theme: &Theme) -> Div {
    div()
        .h(px(ROW_H))
        .px(px(INSET + 10.0))
        .flex()
        .items_center()
        .text_color(color(crate::popover::secondary_text(theme)))
        .child(text)
}

fn footer(hints: &[(SharedString, &'static str)], dimmed: bool, theme: &Theme) -> Div {
    div()
        .when(dimmed, |d| d.opacity(0.5))
        .h(px(FOOTER_H))
        .px(px(12.0))
        .border_t_1()
        .border_color(theme.interface_edge(alpha(theme.text, if theme.dark { 0.08 } else { 0.1 })))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(14.0))
        .text_size(px(11.0))
        // Cancel can offer Back on both Escape and Enter.
        .children(hints.iter().enumerate().map(|(index, (label, key))| {
            div()
                .id(("palette-footer-hint", index))
                .role(AccessibleRole::Label)
                .aria_value(format!("{label} {key}"))
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_color(color(theme.muted))
                .child(label.clone())
                .child(crate::keycaps::spaced(key, color(theme.muted)))
        }))
}

fn transfer_browser_row_id(action: &Action) -> Option<ElementId> {
    // The parent card identifies this sheet. A row's ID must follow its
    // action when filtering or adding the download row moves its position.
    let key = BuildHasherDefault::<DefaultHasher>::default();
    let (kind, hash) = match action {
        Action::Dir(Step::Open(path)) => ("transfer-open", key.hash_one(path)),
        Action::Dir(Step::UploadTo(path)) => ("transfer-upload-to", key.hash_one(path)),
        Action::Dir(Step::Pick { path, dir }) => ("transfer-pick", key.hash_one((path, dir))),
        Action::Dir(Step::Download { dir, names }) => ("transfer-download", key.hash_one((dir, names))),
        _ => return None,
    };
    Some((kind, hash).into())
}

fn transfer_check(item: &Item) -> Option<bool> {
    matches!(item.action, Action::Dir(Step::Pick { .. })).then_some(item.current)
}

fn transfer_row(row: Stateful<Div>, item: &Item, highlighted: bool, browser: bool) -> Stateful<Div> {
    row.role(if browser { AccessibleRole::ListBoxOption } else { AccessibleRole::Button })
        .aria_label(item.title.clone())
        .aria_selected(highlighted)
        .when_some(transfer_check(item), |row, checked| {
            row.aria_toggled(if checked { Toggled::True } else { Toggled::False })
        })
}

fn transfer_highlight(item: &Item) -> String {
    match transfer_check(item) {
        Some(checked) => format!("{}: {}", item.title, if checked { "checked" } else { "not checked" }),
        None => item.title.clone(),
    }
}

fn transfer_summary(lines: &[String], note: &str) -> String {
    lines.iter().map(String::as_str).chain([note]).collect::<Vec<_>>().join(". ")
}

fn transfer_review_label(text: String) -> Stateful<Div> {
    div().id("transfer-review-details").role(AccessibleRole::Label).aria_value(text)
}

fn palette_status(row: Div, id: &'static str, text: impl Into<SharedString>) -> Stateful<Div> {
    row.id(id).role(AccessibleRole::Status).aria_label(text).a11y_synthetic_children(|tree| {
        tree.parent_node().set_live(accesskit::Live::Polite);
    })
}

fn result_option(
    row: Stateful<Div>,
    title: SharedString,
    hint: Option<&str>,
    selected: bool,
    unavailable: Option<&str>,
    interactive: bool,
) -> Control {
    let row = row
        .role(AccessibleRole::ListBoxOption)
        .aria_label(title)
        .aria_selected(selected)
        .when_some(unavailable.or(hint), |row, text| row.aria_description(text.to_owned()));
    Control::new(row, interactive && unavailable.is_none())
}

/// One row. The selected row owns both the highlight and its ink.
fn row(
    item: &Item,
    m: &Match,
    lit: bool,
    glyph_column: bool,
    theme: &Theme,
    look: &crate::anything::Look,
    unavailable: Option<&str>,
) -> Div {
    let place = item.place.as_deref();
    let ink = theme.on_accent();
    let reason_line = reason_line(item, unavailable);
    let accented = lit && reason_line.is_none();
    let soft = |c: u32, a: f32| {
        if accented {
            Hsla { a: if theme.high_contrast && unavailable.is_none() { 1.0 } else { a }, ..ink }
        } else {
            color(c)
        }
    };
    let title = if matches!(item.action, Action::ClearShortcut(..)) {
        crate::keycaps::keycaps(&item.title, soft(theme.text, 1.0)).into_any_element()
    } else {
        highlighted(&item.title, m, theme, accented).into_any_element()
    };
    let title = match reason_line.or(item.sub.as_deref()) {
        None => title,
        Some(sub) => div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(1.0))
            .child(title)
            .child(div().text_size(px(11.0)).text_color(soft(theme.muted, 0.85)).truncate().child(sub.to_owned()))
            .into_any_element(),
    };
    div()
        .h(px(row_height(item, unavailable)))
        .mx(px(INSET))
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .rounded(px(7.0))
        .when(unavailable.is_none(), |d| d.cursor_pointer())
        .when(accented, |d| d.bg(color(theme.accent)))
        .when(lit && reason_line.is_some(), |d| d.bg(alpha(theme.accent, 0.15)))
        .when(glyph_column, |d| match place {
            Some(p) => {
                let plain_ink = if lit { ink } else { color(theme.muted) };
                d.child(crate::anything::lead(p, plain_ink, theme, look))
            }
            None => d.child(glyph(item.glyph, accented, theme)),
        })
        .children(item.theme_swatch.map(|colors| {
            let mut dots = div().flex().items_center();
            for color_value in colors {
                dots = dots.child(div().size(px(9.0)).rounded_full().bg(color(color_value)));
            }
            dots
        }))
        .child(title)
        // The detail fills the spacer's remaining width instead of competing with the title.
        .child(div().flex_1().min_w_0().when_some(item.detail.as_deref(), |d, detail| {
            d.text_size(px(12.0))
                .text_color(soft(theme.legible(theme.faint, [theme.raised]), 0.7))
                .truncate()
                .child(detail.to_owned())
        }))
        .children(unavailable.filter(|_| reason_line.is_none()).or(item.tail.as_deref()).map(|t| {
            let size = if unavailable.is_some() { 11.0 } else { 12.0 };
            div().text_size(px(size)).text_color(soft(theme.muted, 0.8)).child(t.to_owned())
        }))
        .children(place.and_then(|p| crate::anything::trail(p, lit, theme, look)))
        .children(
            item.keys.as_deref().filter(|_| unavailable.is_none()).map(|k| {
                crate::keycaps::keycaps(k, soft(if theme.high_contrast { theme.text } else { theme.muted }, 1.0))
            }),
        )
        .when(item.current, |d| d.child(compact(IconName::Check).text_color(soft(theme.text, 1.0))))
        .when(item.action.opens_step(), |d| d.child(compact(IconName::ChevronRight).text_color(soft(theme.muted, 0.9))))
}

/// The reason a row can't run, where it is a sentence that needs a line of
/// its own under the title.
pub(super) fn reason_line<'a>(item: &Item, unavailable: Option<&'a str>) -> Option<&'a str> {
    unavailable.filter(|_| {
        matches!(
            item.action,
            Action::Run(
                Command::FloatTab(None)
                    | Command::MoveTabToNewWindow
                    | Command::MoveTabToSession(_)
                    | Command::MoveTabToChosenSession
                    | Command::ShowPaneWindow
                    | Command::RestartServer
                    | Command::UploadToPane
                    | Command::DownloadFromPane
            )
        )
    })
}

fn glyph(g: Glyph, lit: bool, theme: &Theme) -> impl IntoElement {
    let (name, tone) = match g {
        Glyph::None => (None, theme.muted),
        Glyph::Icon(name) => (Some(name), theme.muted),
        Glyph::Folder => (Some(IconName::Folder), theme.legible(theme.accent, [theme.raised])),
        Glyph::Here => (Some(IconName::FolderOpen), theme.legible(theme.accent, [theme.raised])),
        Glyph::File => (Some(IconName::File), theme.muted),
    };
    let ink = if lit { theme.on_accent() } else { color(tone) };
    div().w(px(crate::icons::REGULAR)).flex_shrink_0().children(name.map(|name| icon(name).text_color(ink)))
}

/// The title with the matched letters lit.
fn highlighted(title: &str, m: &Match, theme: &Theme, lit: bool) -> impl IntoElement {
    let base = if lit { theme.on_accent() } else { color(theme.text) };
    let hit_color = if lit { theme.on_accent() } else { color(theme.legible(theme.accent, [theme.raised])) };
    let mut ranges: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    let weight = if m.positions.is_empty() {
        FontWeight::MEDIUM
    } else {
        let hit = HighlightStyle { color: Some(hit_color), font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let plain = HighlightStyle { font_weight: Some(FontWeight::MEDIUM), ..Default::default() };
        for (i, (start, ch)) in title.char_indices().enumerate() {
            let style = if m.positions.contains(&i) { hit } else { plain };
            let end = start + ch.len_utf8();
            if let Some((range, previous)) = ranges.last_mut()
                && *previous == style
            {
                range.end = end;
            } else {
                ranges.push((start..end, style));
            }
        }
        // The truncator budgets with the base font. Account for wider bold glyphs so they don't clip the ellipsis.
        FontWeight::BOLD
    };
    // Shape one line so the ellipsis applies to the title, not to each highlighted run.
    div()
        .min_w_0()
        .truncate()
        .font_weight(weight)
        .text_color(base)
        .child(StyledText::new(title.to_owned()).with_highlights(ranges))
}

#[cfg(test)]
mod tests;
