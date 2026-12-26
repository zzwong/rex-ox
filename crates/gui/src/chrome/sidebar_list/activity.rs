use super::*;

impl Workspace {
    pub(super) fn activity_section(
        &mut self,
        theme: &Theme,
        now: Instant,
        step: Pixels,
        width: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.sidebar_activity.expanded;
        let frame = frame_resize_clearance(window.window_decorations());
        let right = if self.settings.toolbar_layout.is_right() { frame.right } else { sidebar_resize::BAND_WIDTH };
        let hosts = self.sidebar_hosts();
        let title = hosts
            .iter()
            .find(|host| hosts.len() > 1 && host.is_current)
            .map_or_else(|| "Activity".to_owned(), |host| format!("Activity · {}", host.name));
        let (resize, symbol) =
            if expanded { ("Show Sessions", IconName::Minimize2) } else { ("Expand Activity", IconName::Maximize2) };
        let toggle = icon_button("activity-height", theme)
            .role(Role::Button)
            .aria_label(resize)
            .child(compact(symbol))
            .on_click(cx.listener(|ws, _, window, cx| ws.toggle_activity_height(window, cx)));
        let close = icon_button("activity-collapse", theme)
            .role(Role::Button)
            .aria_label("Hide Activity")
            .child(compact(IconName::ChevronDown))
            .on_click(cx.listener(|ws, _, window, cx| ws.close_activity(window, cx)));
        let heading = div()
            .h(px(32.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px(px(SIDE_INSET))
            .border_t_1()
            .border_color(theme.interface_edge(alpha(theme.text, 0.12)))
            .child(hint_tip(close, "activity-collapse", "Hide Activity", None, false, theme))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(theme.muted))
                    .child(title.clone()),
            )
            .child(hint_tip(toggle, "activity-height", resize, Some("Ctrl+Enter".into()), false, theme));
        let rows = self.sidebar_activity_rows(theme, now, step, window, cx);
        let scroll = self.sidebar_activity.scroll.clone();
        let list = div()
            .id("sidebar-activity-list")
            .role(Role::ListBox)
            .aria_label(title)
            .track_focus(&self.activity_focus)
            .on_key_down(cx.listener(Self::sidebar_activity_key))
            .relative()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .pb(px(SIDE_INSET))
            .children(rows)
            .map(|d| crate::kinetic::list(d, &scroll));
        div()
            .w(width)
            .when(expanded, |d| d.flex_1().mb(frame.bottom))
            .when(!expanded, |d| d.h(relative(0.42)).flex_shrink_0())
            .min_h_0()
            .flex()
            .flex_col()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(heading)
            .child(crate::bounds::watching(
                div()
                    .relative()
                    .w(width - right)
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(scrollbars::vertical(&scroll, theme).thumb_only(!self.settings.toolbar_layout.is_right())),
                "sidebar-activity",
            ))
            .into_any_element()
    }
}
