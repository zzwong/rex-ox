//! Settings > Integrations: the agent integration cards and their status refresh.

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    kit::{self, ButtonStyle},
};
use crate::{
    integrations::{
        ActionKind, ActionOutput, HarnessStatus, InstallRequest, RollupTone, StatusLoad, agent_program, harness_meta,
        integration_logo_ids,
    },
    stage::FONT_FAMILY,
    theme::{Theme, alpha, color},
    themes::mix,
    workspace::write_explicit_clipboard,
};

pub(crate) fn status_pill(label: &str, tone: RollupTone, theme: &Theme) -> Div {
    let ink = |tone| color(theme.legible(tone, [mix(theme.raised, tone, 0.14)]));
    let (bg, border, fg) = match tone {
        RollupTone::Ok => (alpha(theme.ok, 0.14), alpha(theme.ok, 0.35), color(theme.ok)),
        RollupTone::Warn => (alpha(theme.accent, 0.14), alpha(theme.accent, 0.35), ink(theme.accent)),
        RollupTone::Error => (alpha(theme.danger, 0.14), alpha(theme.danger, 0.35), ink(theme.danger)),
        RollupTone::Muted => (kit::control_bg(theme), kit::hairline(theme), color(theme.muted)),
    };
    div()
        .px(px(8.0))
        .py(px(2.5))
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label.to_owned())
}

/// The mark tiles the Integrations card draws: 24 px, the small tile's side,
/// with the 4 px margin the mark has inside the sidebar's 20 px tab icon.
const AGENT_TILE: f32 = 24.0;
const AGENT_MARK: f32 = 16.0;

/// An agent's mark in the tile the sidebar's tab icon uses: the card's ground,
/// a hairline, and the mark tinted against it. An agent `marks` has no
/// artwork for keeps the neutral letter tile.
pub(crate) fn agent_tile(id: &str, theme: &Theme, icons: &kit::IconFinish) -> AnyElement {
    match agent_program(id) {
        Some(program) => div()
            .size(px(AGENT_TILE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(color(theme.bg))
            .border_1()
            .border_color(alpha(theme.text, 0.12))
            .child(
                crate::marks::icon(program, AGENT_MARK).text_color(color(crate::marks::tint(program, theme, theme.bg))),
            )
            .into_any_element(),
        None => {
            let meta = harness_meta(id);
            kit::letter_tile(meta.color_hex, meta.glyph, icons).into_any_element()
        }
    }
}

fn render_agent_row(harness: &HarnessStatus, home: Option<&str>, theme: &Theme, icons: &kit::IconFinish) -> AnyElement {
    let name = harness.display_name();
    let detail = harness.detail_line(home);
    let (tone, badge) = harness.rollup();

    div()
        .min_h(px(46.0))
        .px(px(14.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(agent_tile(&harness.id, theme, icons))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(div().text_size(px(13.0)).text_color(color(theme.text)).child(name))
                        .child(div().text_size(px(11.0)).text_color(color(theme.muted)).child(detail)),
                ),
        )
        .child(div().flex_shrink_0().child(status_pill(badge, tone, theme)))
        .into_any_element()
}

impl SettingsWindow {
    pub fn maybe_refresh_agent_status(&mut self, cx: &mut Context<Self>) {
        if self.agents.busy.is_none() {
            self.refresh_agent_status(cx);
        }
    }

    pub fn refresh_agent_status(&mut self, cx: &mut Context<Self>) {
        if self.agents.busy.is_some() {
            return;
        }
        self.agents.op_seq += 1;
        let seq = self.agents.op_seq;
        self.agents.busy = Some(ActionKind::Refresh);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::integrations::probe_status() }).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.agents.op_seq != seq {
                    return;
                }
                if let Some(setup) = sw.agents.finish_refresh(result, &sw.data) {
                    sw.setup_agents(setup.session_naming, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn install_agents(&mut self, request: InstallRequest, cx: &mut Context<Self>) {
        if self.agents.queue_install(request) {
            self.refresh_agent_status(cx);
        }
    }

    fn setup_agents(&mut self, session_naming: Option<bool>, cx: &mut Context<Self>) {
        self.agents.op_seq += 1;
        let seq = self.agents.op_seq;
        self.agents.busy = Some(ActionKind::Setup);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (action, status) =
                cx.background_executor().spawn(async move { crate::integrations::run_setup(session_naming) }).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.agents.op_seq != seq {
                    return;
                }
                sw.agents.busy = None;
                let succeeded = action.succeeded;
                sw.agents.last_action = Some(action);
                sw.agents.status = match status {
                    Ok(st) => StatusLoad::Ready(st),
                    Err(err) => StatusLoad::Failed(err),
                };
                sw.toast(if succeeded { "Rex agent integration installed" } else { "Agent setup failed" }, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn remove_agents(&mut self, cx: &mut Context<Self>) {
        if self.agents.busy.is_some() {
            return;
        }
        self.agents.op_seq += 1;
        let seq = self.agents.op_seq;
        self.agents.busy = Some(ActionKind::Remove);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (action, status) =
                cx.background_executor().spawn(async move { crate::integrations::run_remove() }).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.agents.op_seq != seq {
                    return;
                }
                sw.agents.busy = None;
                let succeeded = action.succeeded;
                sw.agents.last_action = Some(action);
                sw.agents.status = match status {
                    Ok(st) => StatusLoad::Ready(st),
                    Err(err) => StatusLoad::Failed(err),
                };
                sw.toast(if succeeded { "Rex agent integration removed" } else { "Agent removal failed" }, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_integrations_page(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.agents.busy;
        let idle = busy.is_none();
        // The installed skill is the switch's state; before a status arrives
        // it reads off, and an operation in flight keeps it disabled.
        let integrated = self.agents.has_installed();
        let home = std::env::var("HOME").ok();

        // The marks of the agents the status reports, or of the four the
        // skill teaches before it loads, above the switch row with no
        // divider between the two.
        let icons = self.icons(theme);
        let mut logos = div().flex().items_center().gap(px(10.0));
        for id in integration_logo_ids(&self.agents.status) {
            logos = logos.child(agent_tile(id, theme, &icons));
        }

        let switch_enabled = idle && !matches!(self.agents.status, StatusLoad::Loading);
        if !switch_enabled {
            let value = if integrated { "On" } else { "Off" };
            let reason = busy.map_or("Checking available agents…", ActionKind::busy_label);
            self.search_summary("Integrate with available agents", &format!("{value}. {reason}"));
        }
        let mut card_rows: Vec<AnyElement> = vec![
            div()
                .flex()
                .flex_col()
                .child(div().px(px(14.0)).pt(px(12.0)).child(logos))
                .child(self.row(
                    "Integrate with available agents",
                    Some("Installs a Rex skill and session hooks for supported agents."),
                    div().when(!switch_enabled, |d| d.opacity(0.45)).child(self.primary_control(
                        "Integrate with available agents",
                        kit::toggle_switch_when(
                            "agents-integrate",
                            "Integrate with available agents",
                            integrated,
                            switch_enabled,
                            theme,
                            cx.listener(move |sw, _, _, cx| {
                                if !switch_enabled {
                                    return;
                                }
                                if integrated {
                                    sw.remove_agents(cx);
                                } else {
                                    sw.install_agents(InstallRequest::Default, cx);
                                }
                            }),
                        ),
                        cx,
                    )),
                    theme,
                ))
                .into_any_element(),
        ];

        if let (StatusLoad::Failed(err), None) = (&self.agents.status, busy) {
            card_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .text_size(px(12.0))
                    .text_color(kit::error_ink(theme))
                    .child(format!("Could not check coding agents: {err}"))
                    .into_any_element(),
            );
        }

        // Everything about single agents stays behind Details, closed by
        // default, with Refresh to read the agents again.
        card_rows.push(
            self.disclosure_row(
                "Details",
                "agents-details",
                None,
                None,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| {
                    sw.agents_details_open = !sw.agents_details_open;
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
        if self.agents_details_open {
            let refresh_btn = self.secondary_button(
                "agents-refresh",
                "Refresh",
                ButtonStyle::Neutral,
                idle,
                theme,
                cx,
                cx.listener(|sw, _, _, cx| sw.refresh_agent_status(cx)),
            );
            card_rows.push(
                div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(div().flex_1().min_w_0().text_size(px(12.0)).text_color(color(theme.muted)).child(
                        match (&self.agents.status, busy) {
                            (_, Some(kind)) => kind.busy_label().to_owned(),
                            (StatusLoad::Loading, None) => "Checking coding agents…".to_owned(),
                            (StatusLoad::Failed(_), None) => "Status unavailable".to_owned(),
                            (StatusLoad::Ready(status), None) => status.summary_lines().0,
                        },
                    ))
                    .child(refresh_btn)
                    .into_any_element(),
            );
            if let StatusLoad::Ready(status) = &self.agents.status {
                for harness in &status.harnesses {
                    card_rows.push(render_agent_row(harness, home.as_deref(), theme, &icons));
                }
            }
        }

        // The installed skill decides what agents do, so the toggle shows that
        // once a status has been read, and the saved choice only before.
        let naming_shown = self.agents.installed_naming().unwrap_or(self.data.agents_name_sessions);
        if let Some(action) = busy {
            let value = if naming_shown { "On" } else { "Off" };
            self.search_summary("Let agents name sessions", &format!("{value}. {}", action.busy_label()));
        }
        let mut col = div()
            .flex()
            .flex_col()
            .child(kit::section_heading("Coding Agents", false, theme))
            .child(kit::card(theme, card_rows))
            .child(kit::footnote("Teach Claude Code, Codex, OpenCode and Pi how to use Rex.", theme));

        if integrated {
            col = col
                .child(kit::section_heading("Agent Behavior", true, theme))
                .child(kit::card(
                    theme,
                    vec![
                        self.row(
                            "Let agents name sessions",
                            Some("Agents label the session after the task they're working on."),
                            div().when(!idle, |d| d.opacity(0.45)).child(self.primary_control(
                                "Let agents name sessions",
                                kit::toggle_switch_when(
                                    "agents-name-sessions",
                                    "Let agents name sessions",
                                    naming_shown,
                                    idle,
                                    theme,
                                    cx.listener(move |sw, _, _, cx| {
                                        if !idle || sw.agents.busy.is_some() {
                                            return;
                                        }
                                        sw.data.agents_name_sessions = !naming_shown;
                                        let next = sw.data.agents_name_sessions;
                                        sw.save_and_notify(cx);
                                        if sw.agents.has_installed() {
                                            sw.install_agents(InstallRequest::SetNaming(next), cx);
                                        }
                                    }),
                                ),
                                cx,
                            )),
                            theme,
                        )
                        .into_any_element(),
                    ],
                ))
                .child(kit::footnote(
                    "Applies on install or update, and updates existing skills immediately when toggled.",
                    theme,
                ));
        }

        if let Some(action) = &self.agents.last_action {
            col = col.child(self.render_agent_output_section(action, theme, cx));
        }

        col.into_any_element()
    }

    fn render_agent_output_section(&self, action: &ActionOutput, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let badge = action.status_badge();
        let tone = if action.succeeded { RollupTone::Ok } else { RollupTone::Error };
        let copy_text = action.output.clone();
        let copy_btn = self
            .secondary_button(
                "agents-copy-output",
                "Copy Output",
                ButtonStyle::Neutral,
                !copy_text.is_empty(),
                theme,
                cx,
                cx.listener(move |sw, _, _, cx| {
                    write_explicit_clipboard(copy_text.clone(), cx);
                    sw.toast("Copied command output", cx);
                }),
            )
            .into_any_element();

        let header = div()
            .px(px(14.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(FONT_FAMILY)
                    .text_size(px(11.5))
                    .text_color(color(theme.muted))
                    .child(format!("$ {}", action.command_line)),
            )
            .child(div().flex_shrink_0().child(status_pill(&badge, tone, theme)))
            .into_any_element();

        let mut lines_col = div().flex().flex_col().gap(px(2.0));
        for line in action.output.lines() {
            lines_col = lines_col.child(
                div()
                    .w_full()
                    .font_family(FONT_FAMILY)
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(if action.succeeded { color(theme.text) } else { kit::error_ink(theme) })
                    .child(if line.is_empty() { " ".to_owned() } else { line.to_owned() }),
            );
        }

        let output_box = div()
            .id("agents-output-scroll")
            .max_h(px(220.0))
            .overflow_y_scroll()
            .px(px(14.0))
            .py(px(10.0))
            .bg(kit::well_bg(theme))
            .child(lines_col);

        div()
            .flex()
            .flex_col()
            .child(kit::section_heading_with_action("Command Output", None, copy_btn, true, theme))
            .child(kit::card(
                theme,
                vec![
                    header,
                    super::scrollbars::region(output_box, theme, cx.listener(Self::dismiss_menus_on_press))
                        .into_any_element(),
                ],
            ))
            .into_any_element()
    }
}
