//! Settings > Terminal: typography, colors, cursor, new sessions and the startup command.

use gpui_kit::{
    component::{
        ActiveTheme,
        input::{IndentInline, OutdentInline, Textarea},
    },
    prelude::*,
    *,
};

use super::{
    SettingsWindow,
    default_folder::{DEFAULT_FOLDER_BUTTON, DEFAULT_FOLDER_CAPTION},
    font_picker::current_face,
    kit::{self, ButtonStyle},
    model::{BlinkSpeed, Page, TerminalCursorStyle, weight_stepper},
    option_menu::enum_dropdown,
};
use crate::icons::{IconName, compact};

use crate::{
    settings::{
        BoldBright, FONT_SIZE_STEP, FONT_SIZES, FontFace, FontStyle, LINE_HEIGHT_PCT, LINE_HEIGHT_STEP,
        SERVER_DEFAULT_FOLDER_LABEL,
    },
    shell_command::parse_startup_command,
    stage::FONT_FAMILY,
    theme::{Theme, color},
};

const STARTUP_COMMAND_APPLY: &str = "term-startup-command-apply";

impl SettingsWindow {
    pub fn render_terminal_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let terminal = self.displayed_theme();
        let family = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        let installed = |name: &str| self.installed_fonts.iter().any(|f| f.eq_ignore_ascii_case(name));
        let family_label = if installed(&family) { family.clone() } else { format!("{family} (not installed)") };
        // Drawn as the terminal draws it.
        let drawn_family = crate::stage::usable_family(&self.installed_fonts, &family);
        let font_size = self.data.font_size.unwrap_or(crate::stage::FONT_SIZE);
        let family_open = self.menu_is_open("font-picker");
        let cursor_open = self.menu_is_open("term-cursor-style");
        let style_open = self.menu_is_open("term-font-style");
        let blink_open = self.menu_is_open("term-blink-speed");
        let bold_bright_open = self.menu_is_open("term-bold-bright");

        let family_menu = family_open.then(|| self.font_picker_menu(theme, cx));
        // A family with faces of its own is chosen among them; one with a
        // variable weight axis, or one fontconfig can't describe, keeps the
        // four styles and the Weight stepper.
        let faces = self.font_faces.clone();
        let style_menu = style_open.then(|| match &faces {
            Some(list) => {
                let current = current_face(&self.data, list).map(|face| face.style.to_lowercase());
                let rows: Vec<(String, bool)> = list.iter().map(|face| (face.style.clone(), face.italic)).collect();
                let items: Vec<(&str, bool)> = rows
                    .iter()
                    .map(|(style, _)| (style.as_str(), current.as_deref() == Some(style.to_lowercase().as_str())))
                    .collect();
                let chosen_family = family.clone();
                let picked = rows.clone();
                let pick = move |sw: &mut Self, idx: usize, _: &mut Window, cx: &mut Context<Self>| {
                    let Some((style, italic)) = picked.get(idx) else { return };
                    sw.data.font_face = Some(FontFace { family: chosen_family.clone(), style: style.clone() });
                    // The face leaves its own slant behind for another
                    // family, so its Regular is not drawn italic.
                    sw.data.font_style = if *italic { FontStyle::Italic } else { FontStyle::Regular };
                    sw.save_and_notify(cx);
                };
                self.render_option_menu("term-font-style-menu", &items, theme, cx, pick)
            }
            None => {
                enum_dropdown(self, "term-font-style-menu", FontStyle::ALL, self.data.font_style, theme, cx, |sw, v| {
                    sw.data.font_style = v;
                    sw.data.font_face = None;
                })
            }
        });
        let style_label = match &faces {
            Some(list) => current_face(&self.data, list)
                .map_or_else(|| self.data.font_style.label().to_owned(), |face| face.style),
            None => self.data.font_style.label().to_owned(),
        };
        let cursor_menu = cursor_open.then(|| {
            enum_dropdown(
                self,
                "term-cursor-menu",
                TerminalCursorStyle::ALL,
                self.data.cursor_style,
                theme,
                cx,
                |sw, v| {
                    sw.data.cursor_style = v;
                },
            )
        });
        let blink_menu = blink_open.then(|| {
            enum_dropdown(self, "term-blink-menu", BlinkSpeed::ALL, self.data.blink_speed, theme, cx, |sw, v| {
                sw.data.blink_speed = v;
            })
        });
        let bold_bright_menu = bold_bright_open.then(|| {
            enum_dropdown(self, "term-bold-bright-menu", BoldBright::ALL, self.data.bold_bright, theme, cx, |sw, v| {
                sw.data.bold_bright = v;
            })
        });

        let mut typo_rows = vec![
            self.row(
                "Terminal font",
                None,
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family(drawn_family.clone())
                            .text_size(px(13.0))
                            .text_color(color(theme.text))
                            .child(family_label),
                    )
                    .child(kit::dropdown(
                        self.primary_button(
                            "Terminal font",
                            "term-font-choose",
                            "Choose",
                            ButtonStyle::Neutral,
                            true,
                            theme,
                            cx,
                            cx.listener(|sw, _, window, cx| {
                                sw.open_font_picker(super::FontPickerTarget::Terminal, window, cx);
                            }),
                        ),
                        family_menu,
                    )),
                theme,
            )
            .into_any_element(),
        ];

        let weight = self.data.font_weight;
        let (weight_min, weight_max, weight_enabled) = weight_stepper(self.font_weight_axis, weight);
        // A static family's faces set the weight, so the stepper reports the
        // saved one without changing it.
        let weight_enabled = weight_enabled && faces.is_none();
        let weight_value = format!("{weight}");
        let weight_cell = if weight_enabled {
            kit::stepper(
                "term-weight",
                "Weight",
                weight_value,
                "",
                weight > weight_min,
                weight < weight_max,
                theme,
                Some(&self.primary_focus("Weight", "term-weight", cx)),
                cx.listener(move |sw, _, _, cx| {
                    let next = sw.data.font_weight.saturating_sub(100).clamp(weight_min, weight_max);
                    sw.data.font_weight = next;
                    sw.save_adjustment(cx);
                }),
                cx.listener(move |sw, _, _, cx| {
                    let next = sw.data.font_weight.saturating_add(100).clamp(weight_min, weight_max);
                    sw.data.font_weight = next;
                    sw.save_adjustment(cx);
                }),
            )
            .into_any_element()
        } else {
            self.search_summary("Weight", &format!("{weight}. Weight adjustment requires a variable-weight font."));
            div()
                .opacity(0.48)
                .child(kit::stepper(
                    "term-weight",
                    "Weight",
                    weight_value,
                    "",
                    false,
                    false,
                    theme,
                    None,
                    |_, _, _| {},
                    |_, _, _| {},
                ))
                .into_any_element()
        };
        let cell = |label: &'static str| {
            div()
                .flex_1()
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.0))
                .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(label))
        };
        let style = self.control_cell(
            "Font style",
            theme,
            cell("Font style").child(kit::dropdown(
                self.popup_trigger("term-font-style-btn", "Font style", &style_label, "term-font-style", theme, cx),
                style_menu,
            )),
        );
        let size = self.control_cell(
            "Font size",
            theme,
            cell("Font size").child(kit::stepper(
                "term-font-size",
                "Font size",
                format!("{font_size:.0}"),
                "pt",
                font_size > *FONT_SIZES.start(),
                font_size < *FONT_SIZES.end(),
                theme,
                Some(&self.primary_focus("Font size", "term-font-size", cx)),
                cx.listener(|sw, _, _, cx| {
                    let cur = sw.data.font_size.unwrap_or(crate::stage::FONT_SIZE);
                    let next = (cur - FONT_SIZE_STEP).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
                    sw.data.font_size = (next != crate::stage::FONT_SIZE).then_some(next);
                    sw.save_adjustment(cx);
                }),
                cx.listener(|sw, _, _, cx| {
                    let cur = sw.data.font_size.unwrap_or(crate::stage::FONT_SIZE);
                    let next = (cur + FONT_SIZE_STEP).clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
                    sw.data.font_size = (next != crate::stage::FONT_SIZE).then_some(next);
                    sw.save_adjustment(cx);
                }),
            )),
        );
        let weight = self.control_cell("Weight", theme, cell("Weight").child(weight_cell));
        let height = self.control_cell(
            "Line height",
            theme,
            cell("Line height").child(kit::stepper(
                "term-line-h",
                "Line height",
                format!("{}", self.data.line_height_pct),
                "%",
                self.data.line_height_pct > *LINE_HEIGHT_PCT.start(),
                self.data.line_height_pct < *LINE_HEIGHT_PCT.end(),
                theme,
                Some(&self.primary_focus("Line height", "term-line-h", cx)),
                cx.listener(|sw, _, _, cx| {
                    sw.data.line_height_pct = (sw.data.line_height_pct - LINE_HEIGHT_STEP)
                        .clamp(*LINE_HEIGHT_PCT.start(), *LINE_HEIGHT_PCT.end());
                    sw.save_adjustment(cx);
                }),
                cx.listener(|sw, _, _, cx| {
                    sw.data.line_height_pct = (sw.data.line_height_pct + LINE_HEIGHT_STEP)
                        .clamp(*LINE_HEIGHT_PCT.start(), *LINE_HEIGHT_PCT.end());
                    sw.save_adjustment(cx);
                }),
            )),
        );

        // Wrap whole pairs so the divider stays between controls and the
        // installed face name can determine how much room the first pair needs.
        let pair = |left: Stateful<Div>, right: Stateful<Div>| {
            div()
                .flex_auto()
                .flex()
                .items_start()
                .child(left)
                .child(div().w(px(1.0)).h(px(44.0)).bg(kit::hairline(theme)))
                .child(right)
        };
        let strip = div()
            .debug_selector(|| "term-font-controls".into())
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .child(pair(style, size))
            .child(pair(weight, height))
            .into_any_element();
        typo_rows.push(strip);
        if !weight_enabled && faces.is_none() {
            typo_rows.push(
                div()
                    .px(px(14.0))
                    .pb(px(10.0))
                    .text_size(px(11.0))
                    .text_color(color(theme.muted))
                    .child("Weight needs a font with a variable weight axis.")
                    .into_any_element(),
            );
        }

        // The same preview shows on the page and on Advanced Font Settings.
        typo_rows.push(self.font_preview(terminal, cx));

        let mut col = div().flex().flex_col();
        col = col
            .child(kit::section_heading("Typography", false, theme))
            .child(kit::card(theme, typo_rows))
            .child(div().h(px(10.0)))
            .child(kit::card(
                theme,
                vec![
                    self.disclosure_row(
                        "Advanced font settings",
                        "term-adv-font",
                        None,
                        None,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| sw.navigate(Page::AdvancedFont, cx)),
                    )
                    .into_any_element(),
                ],
            ));

        // Colors card
        col = col.child(kit::section_heading("Colors", true, theme)).child(kit::card(
            theme,
            vec![
                self.row(
                    "Improve text contrast",
                    Some("Adjust unreadable text against its background."),
                    self.toggle_switch(
                        "term-improve-contrast",
                        "Improve text contrast",
                        self.data.improve_text_contrast,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.improve_text_contrast = !sw.data.improve_text_contrast;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Force theme palette for text",
                    Some("Map text colors to the nearest theme color."),
                    self.toggle_switch(
                        "term-force-palette",
                        "Force theme palette for text",
                        self.data.force_theme_palette,
                        theme,
                        cx,
                        cx.listener(|sw, _, _, cx| {
                            sw.data.force_theme_palette = !sw.data.force_theme_palette;
                            sw.save_and_notify(cx);
                        }),
                    ),
                    theme,
                )
                .into_any_element(),
                self.row(
                    "Bold text uses bright colors",
                    Some("Draw bold text in the theme's bright ANSI colors always, or for light or dark themes."),
                    kit::dropdown(
                        self.popup_trigger(
                            "term-bold-bright-btn",
                            "Bold text uses bright colors",
                            self.data.bold_bright.label(),
                            "term-bold-bright",
                            theme,
                            cx,
                        ),
                        bold_bright_menu,
                    ),
                    theme,
                )
                .into_any_element(),
            ],
        ));

        // Cursor card with live cursor shape preview
        let cursor_glyph = match self.data.cursor_style {
            TerminalCursorStyle::Block => div().w(px(9.0)).h(px(17.0)).bg(color(terminal.cursor)),
            TerminalCursorStyle::Bar => div().w(px(2.5)).h(px(17.0)).bg(color(terminal.cursor)),
            TerminalCursorStyle::Underline => div().w(px(9.0)).h(px(3.0)).mt(px(13.0)).bg(color(terminal.cursor)),
        };
        let mut cursor_rows = vec![
            div()
                .px(px(14.0))
                .pt(px(12.0))
                .pb(px(6.0))
                .child(
                    div()
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(color(terminal.bg))
                        .border_1()
                        .border_color(kit::hairline(terminal))
                        .font_family(family)
                        .text_size(px(13.0))
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(div().text_color(color(terminal.fg)).child("~/rex $ "))
                        .child(cursor_glyph),
                )
                .into_any_element(),
            self.row(
                "Cursor style",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "term-cursor-style-btn",
                        "Cursor style",
                        self.data.cursor_style.label(),
                        "term-cursor-style",
                        theme,
                        cx,
                    ),
                    cursor_menu,
                ),
                theme,
            )
            .into_any_element(),
        ];
        cursor_rows.push(
            self.row(
                "Blink speed",
                None,
                kit::dropdown(
                    self.popup_trigger(
                        "term-blink-btn",
                        "Blink speed",
                        self.data.blink_speed.label(),
                        "term-blink-speed",
                        theme,
                        cx,
                    ),
                    blink_menu,
                ),
                theme,
            )
            .into_any_element(),
        );
        cursor_rows.extend(self.blink_interval_row(theme, cx));
        cursor_rows.push(
            self.row(
                "Force style",
                Some("Ignore application requests to change cursor shape."),
                self.toggle_switch(
                    "term-force-cursor",
                    "Force style",
                    self.data.force_cursor_style,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.force_cursor_style = !sw.data.force_cursor_style;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        cursor_rows.push(
            div()
                .px(px(14.0))
                .pt(px(12.0))
                .pb(px(6.0))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(color(terminal.bg))
                        .border_1()
                        .border_color(kit::hairline(terminal))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(drawn_family.clone())
                                .text_size(px(13.0))
                                .text_color(color(terminal.fg))
                                .child("# Cursor trails"),
                        )
                        .child(
                            div()
                                .font_family(drawn_family.clone())
                                .text_size(px(12.0))
                                .text_color(color(terminal.muted))
                                .child("Click anywhere to move the cursor."),
                        ),
                )
                .into_any_element(),
        );
        cursor_rows.push(
            self.row(
                "Cursor shaders",
                None,
                self.toggle_switch(
                    "term-cursor-shaders",
                    "Cursor shaders",
                    self.data.cursor_trail,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.cursor_trail = !sw.data.cursor_trail;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        );
        self.search_summary("Shader", &format!("Warp. {}", kit::NOT_ON_LINUX));
        cursor_rows.push(
            self.disabled_row("Shader", None, kit::disabled_popup("term-shader", "Shader", "Warp", theme), theme)
                .into_any_element(),
        );
        col = col.child(kit::section_heading("Cursor", true, theme)).child(kit::card(theme, cursor_rows));

        // Keyboard card
        let kb_rows = vec![
            self.row(
                "Show key sequence hints",
                None,
                self.toggle_switch(
                    "term-key-hints",
                    "Show key sequence hints",
                    self.data.show_key_hints,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.show_key_hints = !sw.data.show_key_hints;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Keyboard", true, theme)).child(kit::card(theme, kb_rows));

        let scrolling_rows = vec![
            self.row(
                "Smooth scrolling",
                Some(
                    "Scroll terminal history by pixels on a trackpad or other precise scrolling device. Programs that handle scrolling themselves, and scrolling while Find is open, still move by whole lines.",
                ),
                self.toggle_switch(
                    "term-smooth-scrolling",
                    "Smooth scrolling",
                    self.data.smooth_scrolling,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.smooth_scrolling = !sw.data.smooth_scrolling;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
            self.row(
                "Touchpad momentum",
                Some("Flick to glide through lists and terminal history. Faster flicks travel farther. Terminal history also needs Smooth scrolling. Reduced Motion stops the glide."),
                self.toggle_switch(
                    "term-scroll-momentum",
                    "Touchpad momentum",
                    self.data.scroll_momentum,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.scroll_momentum = !sw.data.scroll_momentum;
                        crate::kinetic::configure(sw.data.scroll_momentum, cx);
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Scrolling", true, theme)).child(kit::card(theme, scrolling_rows));

        let resizing_rows = vec![
            self.row(
                "Smooth terminal resizing",
                Some("Reflow text on the frame a pane changes size, without waiting for the server."),
                self.toggle_switch(
                    "term-smooth-resizing",
                    "Smooth terminal resizing",
                    self.data.smooth_terminal_resizing,
                    theme,
                    cx,
                    cx.listener(|sw, _, _, cx| {
                        sw.data.smooth_terminal_resizing = !sw.data.smooth_terminal_resizing;
                        sw.save_and_notify(cx);
                    }),
                ),
                theme,
            )
            .into_any_element(),
        ];
        col = col.child(kit::section_heading("Resizing", true, theme)).child(kit::card(theme, resizing_rows));
        col.child(self.selection_and_paths_sections(terminal, theme, cx))
            .child(self.startup_command_section(theme, cx))
            .child(self.new_sessions_section(theme, cx))
            .into_any_element()
    }

    fn new_sessions_section(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.data.new_session_default_folder.as_str();
        let shown = if path.is_empty() { SERVER_DEFAULT_FOLDER_LABEL } else { path };
        let hover = kit::control_hover(theme);
        let picker = div()
            .id(DEFAULT_FOLDER_BUTTON)
            .role(Role::Button)
            .aria_label("Default folder")
            .aria_description(shown.to_owned())
            .max_w(px(244.0))
            .h(px(26.0))
            .px(px(12.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(kit::hairline(theme))
            .bg(kit::control_bg(theme))
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|sw, _, window, cx| sw.open_default_folder(window, cx)))
            .child(div().flex_shrink_0().child(compact(IconName::Folder)))
            .child(
                div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(shown.to_owned()),
            );
        let row = self.row("Default folder", None, self.primary_element("Default folder", picker, cx), theme);
        div()
            .child(kit::section_heading("New Sessions", true, theme))
            .child(kit::card(theme, vec![row.into_any_element()]))
            .child(kit::footnote(DEFAULT_FOLDER_CAPTION, theme))
    }

    pub(super) fn revert_startup_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.startup_command_input.update(cx, |input, cx| input.set_value(&self.data.startup_command, window, cx));
        cx.notify();
    }

    pub(super) fn sync_startup_command_input(
        &mut self,
        previous_command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.data.startup_command == previous_command {
            return;
        }
        let input = self.startup_command_input.read(cx);
        let draft = input.value();
        // Follow the saved value only when there are no local edits.
        if draft.as_ref() == previous_command {
            self.revert_startup_command(window, cx);
        } else if draft.as_ref() == self.data.startup_command
            && self.control_focus(STARTUP_COMMAND_APPLY, cx).is_focused(window)
        {
            // A matching workspace save removes Apply from the tab order.
            input.focus_handle(cx).focus(window, cx);
        }
    }

    pub(super) fn commit_startup_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.startup_command_input.read(cx).value();
        if parse_startup_command(draft.as_ref()).is_err() {
            return;
        }
        let command = draft.trim();
        if command != self.data.startup_command {
            self.data.startup_command = command.to_owned();
            if !self.save_and_notify(cx) {
                return;
            }
        }
        if draft.as_ref() != self.data.startup_command {
            self.revert_startup_command(window, cx);
        }
    }

    fn tab_from_startup_command(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let previous = window.focused(cx);
        if backwards {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        let next = window.focused(cx);
        if next != previous {
            self.detail_tab_reveal = next.map(super::detail_focus::TabReveal::new);
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn startup_command_section(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.search_primary("Startup command", self.startup_command_input.read(cx).focus_handle(cx));
        let draft = self.startup_command_input.read(cx).value();
        let error = parse_startup_command(draft.as_ref()).err();
        let enabled = error.is_none() && draft.as_ref() != self.data.startup_command;
        let radius = cx.theme().radius;
        let apply = kit::button(
            STARTUP_COMMAND_APPLY,
            "Apply",
            ButtonStyle::Primary,
            enabled,
            theme,
            cx.listener(|sw, _, window, cx| {
                sw.commit_startup_command(window, cx);
                // Apply drops out of the tab order once the draft is saved.
                sw.startup_command_input.read(cx).focus_handle(cx).focus(window, cx);
            }),
        );
        let mut apply_frame = div().flex();
        let apply = if enabled {
            let focus = self.control_focus(STARTUP_COMMAND_APPLY, cx);
            // Reveal the frame so the button's border is included in its bounds.
            apply_frame = self.detail_focus(focus.clone()).with_bounds(apply_frame);
            let border = theme.on_accent();
            apply.map_element(|d| d.track_focus(&focus).focus_visible(move |s| s.border_color(border)))
        } else {
            apply
        };
        let command_control = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(crate::text_field_chrome::field_frame(
                        self.detail_focus(focus)
                            .with_bounds(div().w(px(326.0)))
                            // GPUI dispatches the textarea's Tab actions before raw key handlers.
                            .capture_action(cx.listener(|sw, _: &IndentInline, window, cx| {
                                sw.tab_from_startup_command(false, window, cx);
                            }))
                            .capture_action(cx.listener(|sw, _: &OutdentInline, window, cx| {
                                sw.tab_from_startup_command(true, window, cx);
                            }))
                            .child(
                                // Keep the resting border without the component's focus border.
                                Textarea::new(&self.startup_command_input)
                                    .bordered(false)
                                    .border_1()
                                    .border_color(cx.theme().input)
                                    .h(px(56.0))
                                    .aria_label("Startup command")
                                    .accessibility_id("term-startup-command-input"),
                            ),
                        self.startup_command_input.clone(),
                        radius,
                        theme,
                        self.row_surface("Startup command", theme),
                        true,
                    ))
                    .child(apply_frame.child(apply)),
            )
            .children(
                error.map(|err| div().text_size(px(11.0)).text_color(kit::error_ink(theme)).child(err.to_string())),
            );
        div()
            .child(kit::section_heading("Shell", true, theme))
            .child(kit::card(theme, vec![self.row("Startup command", None, command_control, theme).into_any_element()]))
            .child(
                div().px(px(14.0)).pt(px(7.0)).text_size(px(11.0)).text_color(color(theme.muted)).child(
                    "Enter an executable and use quotes to group arguments. This applies to new terminals on This Computer. Remote hosts use their default shell. New tabs, splits and floating panes use the source terminal’s directory when available.",
                ),
            )
    }
}
