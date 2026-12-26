//! Settings window chrome: left search + categorized sidebar, right detail
//! pane with Back/Forward toolbar, window controls, scrollable body, and CSD
//! rounded frame matching Rex's main window.

use std::time::{Duration, Instant};

use gpui_kit::{component::input::Input, prelude::*, *};

use super::{
    ScrollId, SettingsWindow, kit,
    model::{Page, Section},
    page_list::{PageOption, navigation_focus_style},
    scrollbars, search,
};
use crate::{
    a11y::Control,
    chrome::{WINDOW_BORDER, client_frame_insets, frame_corner_radii},
    icons::{IconName, compact, icon},
    theme::{Theme, alpha, color},
};

pub const SIDEBAR_W: f32 = 216.0;
const HEADER_H: f32 = 48.0;
const CONTENT_MAX_W: f32 = 580.0;
const TOAST_TTL: Duration = Duration::from_millis(2600);

pub(super) const WINDOW_SHADOW: f32 = 20.0;
const RESIZE_OUTER: f32 = 6.0;
const RESIZE_INNER: f32 = 4.0;

impl SettingsWindow {
    pub fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        self.navigate_with_host_refresh(page, true, cx);
    }

    pub(crate) fn navigate_with_host_refresh(&mut self, page: Page, refresh_hosts: bool, cx: &mut Context<Self>) {
        self.cancel_search_landing(cx);
        self.open_menu = None;
        self.host_menu = None;
        self.theme_menu = None;
        self.recording_shortcut = None;
        self.nav.push(page);
        super::model::remember_page(page);
        if page == Page::Section(Section::Server) {
            self.maybe_refresh_server_status(cx);
        } else if page == Page::Section(Section::Developer) {
            self.refresh_developer_cli_path();
        } else if page == Page::Section(Section::Integrations) {
            self.maybe_refresh_agent_status(cx);
        } else if page == Page::Section(Section::RemoteHosts) && refresh_hosts {
            self.refresh_remote_host_statuses(cx);
            self.check_ssh_agent(cx);
        } else if page == Page::Section(Section::Themes) {
            self.theme_tile_cursor = Default::default();
            self.scroll_to_saved_theme_tiles();
        }
        self.sync_server_uptime_timer(cx);
        cx.notify();
    }

    pub fn nav_back(&mut self, cx: &mut Context<Self>) {
        self.cancel_search_landing(cx);
        if self.nav.back().is_some() {
            self.theme_menu = None;
            super::model::remember_page(self.nav.current());
            self.open_menu = None;
            self.host_menu = None;
            self.recording_shortcut = None;
            match self.nav.current() {
                Page::Section(Section::Server) => self.maybe_refresh_server_status(cx),
                Page::Section(Section::Developer) => self.refresh_developer_cli_path(),
                Page::Section(Section::Integrations) => self.maybe_refresh_agent_status(cx),
                Page::Section(Section::RemoteHosts) => self.refresh_remote_host_statuses(cx),
                _ => {}
            }
            self.sync_server_uptime_timer(cx);
            cx.notify();
        }
    }

    pub fn nav_forward(&mut self, cx: &mut Context<Self>) {
        self.cancel_search_landing(cx);
        if self.nav.forward().is_some() {
            self.theme_menu = None;
            super::model::remember_page(self.nav.current());
            self.open_menu = None;
            self.host_menu = None;
            self.recording_shortcut = None;
            match self.nav.current() {
                Page::Section(Section::Server) => self.maybe_refresh_server_status(cx),
                Page::Section(Section::Developer) => self.refresh_developer_cli_path(),
                Page::Section(Section::Integrations) => self.maybe_refresh_agent_status(cx),
                Page::Section(Section::RemoteHosts) => self.refresh_remote_host_statuses(cx),
                _ => {}
            }
            self.sync_server_uptime_timer(cx);
            cx.notify();
        }
    }

    pub fn toggle_menu(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.open_menu = (!self.menu_is_open(id)).then_some(super::option_menu::OpenMenu::Other(id));
        self.host_menu = None;
        cx.notify();
    }

    pub fn toast(&mut self, msg: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_toast(crate::keycaps::Message::plain(msg.into()), cx);
    }

    pub(super) fn show_toast(&mut self, msg: crate::keycaps::Message, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.toast = Some((msg, now));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_TTL).await;
            let _ = this.update(cx, |sw, cx| {
                if sw.toast.as_ref().is_some_and(|(_, at)| *at == now) {
                    sw.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn render_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let now = Instant::now();
        if self.toast.as_ref().is_some_and(|(_, at)| now.duration_since(*at) >= TOAST_TTL) {
            self.toast = None;
        }
        let modal_open = self.modal.is_some() || self.pending_theme_write.is_some();
        if modal_open && !self.modal_was_open {
            self.enter_modal_focus(window, cx);
        } else if !modal_open && std::mem::take(&mut self.modal_was_open) {
            self.modal_prior_focus.take().unwrap_or_else(|| self.focus.clone()).focus(window, cx);
        }
        let theme_confirmation_open = self.discard_theme_confirm || self.pending_theme_write.is_some();
        if !std::mem::replace(&mut self.theme_confirmation_was_open, theme_confirmation_open) && theme_confirmation_open
        {
            self.modal_focus.focus(window, cx);
        }
        let interface = self.interface_theme();
        let decorations = window.window_decorations();
        let [left_buttons, right_buttons] = crate::chrome::window_buttons(window, cx, false);
        let insets = client_frame_insets(decorations);
        let radii = frame_corner_radii(decorations);
        // Keep the scroll tracks clear of the resize hitboxes inside the frame.
        let mut resize_right = px(0.0);
        let mut resize_bottom = px(0.0);
        if let Decorations::Client { tiling } = decorations {
            if !tiling.right {
                resize_right = px(RESIZE_INNER);
            }
            if !tiling.bottom {
                resize_bottom = px(RESIZE_INNER);
            }
        }

        let page = self.nav.current();
        let searching = self.searching();
        let shortcuts_visible = !searching && page == Page::Section(Section::Shortcuts);
        let themes_visible = !searching && page == Page::Section(Section::Themes);
        if !std::mem::replace(&mut self.themes_page_visible, themes_visible) && themes_visible {
            self.refresh_theme_tiles(None, cx);
        }
        let title = if searching { "Search" } else { page.title() };
        let heading = div()
            .id("settings-page-heading")
            .role(Role::Heading)
            .aria_label(title.to_owned())
            .track_focus(&self.page_heading)
            .child(title.to_owned())
            .when_some(self.landing_notice(), |d, (message, inline)| {
                d.aria_description(message.to_owned()).when(inline, |d| {
                    d.child(div().text_size(px(11.0)).text_color(color(interface.muted)).child(message.to_owned()))
                })
            });
        self.begin_option_menu_frame();
        let header_action = (!searching).then(|| self.header_action(&page, &interface, cx)).flatten();
        let shown = if searching { ScrollId::Search } else { ScrollId::Page(page) };
        let detail_id = ElementId::from(format!("settings-detail-scroll-{shown:?}"));
        let detail_scroll = self.detail_scroll(shown);
        self.prepare_search_frame(window, cx);
        if searching && self.search_scroll_pending {
            self.search_results_anchor = ScrollAnchor::for_handle(detail_scroll.clone());
        }
        if let Some(reveal) = &self.detail_tab_reveal {
            reveal.begin_frame();
        }
        let body = if searching {
            self.render_search_results(&interface, cx)
        } else {
            self.render_page(&page, &interface, crate::toolbar::stack_step(window), cx)
        };
        if std::mem::take(&mut self.search_scroll_pending) {
            self.search_results_anchor.scroll_to(window, cx);
        }
        let veil = self.search_veil(detail_scroll.clone(), px(HEADER_H), radii, &interface, cx);
        let tab_reveal = self.reveal_detail_tab(detail_scroll.clone(), cx);
        let detail_bar = scrollbars::vertical(&detail_scroll, &interface)
            .id((detail_id.clone(), "thumb"))
            .on_press(cx.listener(Self::dismiss_menus_on_press));
        let modal = self.render_modal(&interface, window, cx);
        let theme_menu = self.render_theme_menu(&interface, cx);
        let toast_el = self.render_toast(&interface, modal.is_some());
        self.dismiss_unrendered_option_menu(window, cx);

        let root = div()
            .id("settings-window")
            .key_context("RexSettings")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_capture_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::dismiss_menus_on_press))
            // Host rows and theme tiles stop right presses before they reach the window.
            .on_mouse_down(MouseButton::Right, cx.listener(Self::dismiss_menus_on_press))
            .relative()
            .overflow_hidden()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_br(radii.bottom_right)
            .rounded_bl(radii.bottom_left)
            .size_full()
            .flex()
            .flex_row()
            .bg(kit::content_bg(&interface))
            .text_color(color(interface.text))
            .font_family(".SystemUIFont")
            .text_size(px(13.0))
            .child(self.render_sidebar(&interface, decorations, left_buttons, resize_bottom, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .relative()
                    .child(render_header(self, heading, &interface, right_buttons, header_action, window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .flex()
                            .flex_col()
                            .when(shortcuts_visible, |d| {
                                d.child(
                                    div().flex_shrink_0().px(px(28.0)).pt(px(16.0)).pb(px(4.0)).child(
                                        div()
                                            .w_full()
                                            .max_w(px(CONTENT_MAX_W))
                                            .child(self.render_shortcut_filter(&interface)),
                                    ),
                                )
                            })
                            .child(
                                div()
                                    // Give each destination its own offset, including Search.
                                    .id(detail_id)
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .track_scroll(&detail_scroll)
                                    .mr(resize_right)
                                    .mb(resize_bottom)
                                    .pl(px(28.0))
                                    .pr(px(28.0) - resize_right)
                                    .py(px(16.0))
                                    .when(shortcuts_visible, |d| d.pt(px(0.0)))
                                    .child(div().w_full().max_w(px(CONTENT_MAX_W)).pb(px(24.0)).child(body))
                                    .map(|d| crate::kinetic::list(d, &detail_scroll)),
                            )
                            .child(detail_bar)
                            .children(tab_reveal),
                    ),
            )
            .children(veil)
            .children(theme_menu)
            .children(modal)
            .children(toast_el)
            .child(self.search_input_observer(cx));

        settings_window_frame(crate::bounds::frames(root), &interface, decorations, insets, window)
    }

    pub(super) fn dismiss_menus_on_press(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismiss_open_menu(window, cx) | self.host_menu.take().is_some() | self.theme_menu.take().is_some() {
            cx.notify();
        }
    }

    fn header_action(&self, page: &Page, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        match page {
            Page::Section(Section::Shortcuts) => {
                let open = self.menu_is_open("sc-more");
                let items: Vec<(&str, bool)> =
                    SettingsWindow::SHORTCUTS_MENU.iter().map(|label| (*label, false)).collect();
                let menu = open.then(|| {
                    kit::popup_menu(
                        "sc-more",
                        &kit::popup_entries(&items),
                        None,
                        theme,
                        cx.listener(|sw, interaction, window, cx| {
                            if let kit::PopupInteraction::Pick(index) = *interaction {
                                sw.shortcuts_menu_pick(index, window, cx);
                            }
                        }),
                    )
                });
                Some(
                    kit::dropdown(
                        self.secondary_element(
                            kit::more_button(
                                "sc-more-btn",
                                "Shortcuts menu",
                                open,
                                theme,
                                cx.listener(|sw, _, _, cx| sw.toggle_menu("sc-more", cx)),
                            ),
                            cx,
                        ),
                        menu,
                    )
                    .into_any_element(),
                )
            }
            _ => None,
        }
    }

    fn render_sidebar(
        &self,
        theme: &Theme,
        decorations: Decorations,
        buttons: crate::chrome::ButtonGroup,
        resize_bottom: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let icons = self.icons(theme);
        let searching = self.searching();
        let counts = searching
            .then(|| search::page_counts(&self.search_query, &self.data.shortcuts, self.download_default.is_some()));
        let selected_page = self.nav.current().parent_section();
        let selected = if searching {
            self.search_filter.map_or(PageOption::All, PageOption::Section)
        } else {
            PageOption::Section(selected_page)
        };
        let tab_stop = self.page_list.tab_stop(selected, counts.as_ref(), window);
        let neutral_dark = theme.untinted && theme.dark;
        let list = || {
            div()
                .id("settings-sidebar-scroll")
                .role(Role::ListBox)
                .aria_label("Settings pages")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.page_list.scroll)
                .mb(resize_bottom)
                .px(px(8.0))
                .pb(px(12.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
        };
        let list_el = if let Some(counts) = counts {
            // The results page's pages, which double as its filter: a page
            // with no result is dimmed, and choosing the page showing narrows
            // nothing again.
            let hover_bg = kit::control_bg(theme);
            let sel_bg = if neutral_dark { kit::card_bg(theme) } else { kit::control_hover(theme) };
            let none = self.search_filter.is_none();
            let total: usize = counts.values().sum();
            let mut col = list().child(
                div()
                    .id("settings-search-all")
                    .role(Role::ListBoxOption)
                    .aria_label("All Settings")
                    .aria_selected(none)
                    .map(|row| self.page_list.track(row, PageOption::All, tab_stop, theme))
                    .h(px(32.0))
                    .flex_shrink_0()
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .when(none, |d| d.bg(sel_bg))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(|sw, ev: &ClickEvent, window, cx| {
                        sw.choose_page_scope(None, cx);
                        if !ev.is_keyboard() {
                            sw.search_input.update(cx, |s, cx| s.focus(window, cx));
                        }
                    }))
                    .child(search_tile(theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .when(none, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .text_color(color(theme.text))
                                    .child("All Settings"),
                            )
                            .child(div().text_size(px(10.5)).text_color(color(theme.muted)).child(total.to_string())),
                    ),
            );
            let mut last_group = 0u8;
            for section in Section::ALL {
                let new_group = section.group() != last_group;
                last_group = section.group();
                let count = counts.get(&section).copied().unwrap_or(0);
                let selected = self.search_filter == Some(section);
                let mut row = div()
                    .id(SharedString::from(format!("settings-filter-{}", section.slug())))
                    .role(Role::ListBoxOption)
                    .aria_label(section.label())
                    .aria_selected(selected)
                    .when(new_group, |d| d.mt(px(12.0)))
                    .h(px(32.0))
                    .flex_shrink_0()
                    .px(px(10.0))
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when(selected, |d| d.bg(sel_bg))
                    .child(kit::section_tile(section, &icons))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .text_color(color(theme.text))
                                    .child(section.label()),
                            )
                            .children((count > 0).then(|| {
                                div().text_size(px(10.5)).text_color(color(theme.muted)).child(count.to_string())
                            })),
                    );
                row = if count > 0 {
                    self.page_list
                        .track(row, PageOption::Section(section), tab_stop, theme)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |sw, ev: &ClickEvent, window, cx| {
                            sw.choose_page_scope(Some(section), cx);
                            if !ev.is_keyboard() {
                                sw.search_input.update(cx, |s, cx| s.focus(window, cx));
                            }
                        }))
                } else {
                    row.opacity(0.4)
                };
                col = col.child(Control::new(row, count > 0));
            }
            col
        } else {
            let hover_bg = kit::control_bg(theme);
            let sel_bg = if neutral_dark {
                kit::card_bg(theme)
            } else if theme.dark {
                alpha(0xffffff, 0.10)
            } else {
                alpha(0x000000, 0.08)
            };
            let mut col = list();
            let mut last_group = 0u8;
            for section in Section::ALL {
                let new_group = section.group() != last_group;
                last_group = section.group();
                let selected = selected_page == section;
                let subtitle = (section == Section::Server).then(|| self.server_state.load.label());
                let row_h = if subtitle.is_some() { 40.0 } else { 32.0 };
                col = col.child(
                    div()
                        .id(SharedString::from(format!("settings-nav-{}", section.slug())))
                        .role(Role::ListBoxOption)
                        .aria_label(section.label())
                        .aria_selected(selected)
                        .map(|row| self.page_list.track(row, PageOption::Section(section), tab_stop, theme))
                        .when_some(subtitle, |d, subtitle| d.aria_description(subtitle))
                        .when(new_group, |d| d.mt(px(12.0)))
                        .h(px(row_h))
                        .flex_shrink_0()
                        .px(px(10.0))
                        .rounded(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(sel_bg))
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |sw, _, _, cx| sw.navigate(Page::Section(section), cx)))
                        .when(section == Section::RemoteHosts, |d| {
                            crate::bounds::watching(d, "settings-nav-remote-hosts")
                        })
                        .child(kit::section_tile(section, &icons))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .when(selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                                        .text_color(color(theme.text))
                                        .child(section.label()),
                                )
                                .children(
                                    subtitle.map(|s| div().text_size(px(10.5)).text_color(color(theme.muted)).child(s)),
                                ),
                        ),
                );
            }
            col
        };

        kit::window_sidebar(px(SIDEBAR_W), theme, decorations)
            .relative()
            .child(
                div()
                    .h(px(HEADER_H))
                    .flex_shrink_0()
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, cx.listener(|sw, _, _, _| sw.title_press = true))
                    .on_mouse_move(cx.listener(|sw, _, window, _| {
                        if std::mem::take(&mut sw.title_press) {
                            window.start_window_move();
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|sw, _, _, _| sw.title_press = false))
                    .on_mouse_down(MouseButton::Right, |ev, window, _| crate::chrome::window_menu(window, ev))
                    .children(buttons.render(true, theme, window))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme.muted))
                            .child("Settings"),
                    ),
            )
            .child(
                div().px(px(10.0)).pb(px(10.0)).child(
                    div()
                        .h(px(30.0))
                        .px(px(9.0))
                        .rounded(px(8.0))
                        .bg(if neutral_dark { color(0x272727) } else { kit::control_bg(theme) })
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon(IconName::Search).text_color(color(theme.muted)))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.search_input)
                                    .role(Role::SearchInput)
                                    .aria_label("Search Settings")
                                    .appearance(false)
                                    .bordered(false)
                                    .h(px(26.0)),
                            ),
                        )
                        .when(!self.search_query.is_empty(), |frame| {
                            frame.child(
                                div()
                                    .id("clear-settings-search")
                                    .role(Role::Button)
                                    .aria_label("Clear Settings search")
                                    .size(px(18.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .text_color(color(theme.muted))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(kit::control_hover(theme)).text_color(color(theme.text)))
                                    .child(compact(IconName::X))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(|sw, _, window, cx| {
                                        sw.search_filter = None;
                                        sw.search_input.update(cx, |input, cx| {
                                            input.replace_all("", window, cx);
                                            input.focus(window, cx);
                                        });
                                    })),
                            )
                        })
                        .map(|frame| {
                            crate::text_field_chrome::field_frame(
                                frame,
                                self.search_input.clone(),
                                px(8.0),
                                theme,
                                kit::sidebar_rgb(theme),
                                true,
                            )
                        }),
                ),
            )
            .child(crate::kinetic::list(list_el, &self.page_list.scroll))
            .child(
                scrollbars::vertical(&self.page_list.scroll, theme).on_press(cx.listener(Self::dismiss_menus_on_press)),
            )
    }

    /// The results page: the count, then one row per result, each with its
    /// breadcrumb, title, description and a chevron.
    fn render_search_results(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let hits = self.search_hits();
        let count = format!("{} result{}", hits.len(), if hits.len() == 1 { "" } else { "s" });
        let scope = self.search_filter.map_or_else(|| "All Settings".to_owned(), |s| s.label().to_owned());

        let col = div().flex().flex_col().gap(px(10.0)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(theme.text))
                        .child(scope.clone()),
                )
                .child(div().text_size(px(11.5)).text_color(color(theme.muted)).child(count)),
        );

        if hits.is_empty() {
            return col
                .child(
                    div()
                        .mt(px(10.0))
                        .p(px(20.0))
                        .rounded(px(10.0))
                        .bg(kit::card_bg(theme))
                        .border_1()
                        .border_color(kit::hairline(theme))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(color(theme.text))
                                .child(format!("No settings match “{}”.", self.search_query.trim())),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(color(theme.muted))
                                .child("Try another word, or the name of a page in the sidebar."),
                        ),
                )
                .into_any_element();
        }

        let hover_bg = kit::control_bg(theme);
        let sel_bg = kit::control_hover(theme);
        let mut rows = Vec::with_capacity(hits.len());
        for (idx, hit) in hits.into_iter().enumerate() {
            let selected = idx == self.search_selected;
            let chosen = hit.clone();
            let breadcrumb = hit.breadcrumb();
            let (description, detail) = if hit.bindings.is_empty() {
                (
                    breadcrumb.clone(),
                    div()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(color(theme.muted))
                        .child(hit.detail)
                        .into_any_element(),
                )
            } else {
                let description = format!("{breadcrumb}. {}", hit.bindings.join(" or "));
                (description, crate::keycaps::detail_line(hit.bindings, color(theme.muted)).into_any_element())
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("settings-search-result-{idx}")))
                    .role(Role::ListBoxOption)
                    .aria_label(hit.title.clone())
                    .aria_description(description)
                    .aria_selected(selected)
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .when(selected, |d| d.bg(sel_bg).anchor_scroll(Some(self.search_results_anchor.clone())))
                    .hover(move |s| s.bg(hover_bg))
                    .cursor_pointer()
                    .on_click(cx.listener(move |sw, _, window, cx| {
                        sw.choose_search_result(&chosen, window, cx);
                    }))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div().truncate().text_size(px(10.5)).text_color(color(theme.muted)).child(breadcrumb),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color(theme.text))
                                    .child(hit.title.clone()),
                            )
                            .child(detail),
                    )
                    .child(crate::icons::compact(IconName::ChevronRight).text_color(color(theme.muted)))
                    .into_any_element(),
            );
        }
        col.child(kit::card(theme, rows).id("settings-search-results").role(Role::ListBox).aria_label(scope))
            .into_any_element()
    }

    fn render_toast(&self, theme: &Theme, over_sheet: bool) -> Option<AnyElement> {
        let (msg, _) = self.toast.as_ref()?;
        Some(
            div()
                .absolute()
                .bottom(px(18.0))
                .left(px(SIDEBAR_W))
                .right_0()
                .px(px(18.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        // A toast over a sheet must not pass clicks to its dismissible backdrop.
                        .when(over_sheet, |pill| pill.occlude())
                        .px(px(14.0))
                        .py(px(7.0))
                        .rounded(px(9.0))
                        .bg(kit::card_bg(theme))
                        .border_1()
                        .border_color(alpha(theme.accent, 0.45))
                        .text_size(px(12.0))
                        .text_color(color(theme.text))
                        .shadow(vec![BoxShadow {
                            color: alpha(0x000000, 0.35),
                            offset: point(px(0.0), px(6.0)),
                            blur_radius: px(16.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .child(msg.clone().draw("shortcut-toast", color(theme.text))),
                )
                .into_any_element(),
        )
    }
}

/// The magnifier beside the results page's All Settings row, the size of a
/// page's tile.
fn search_tile(theme: &Theme) -> Div {
    div()
        .size(px(20.0))
        .flex_shrink_0()
        .rounded(px(5.0))
        .bg(color(theme.accent))
        .flex()
        .items_center()
        .justify_center()
        .child(crate::icons::compact(IconName::Search).text_color(theme.on_accent()))
}

fn render_header(
    settings: &SettingsWindow,
    heading: Stateful<Div>,
    theme: &Theme,
    buttons: crate::chrome::ButtonGroup,
    action: Option<AnyElement>,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> impl IntoElement {
    let hover = kit::control_hover(theme);
    let can_back = settings.nav.can_back();
    let can_fwd = settings.nav.can_forward();
    let nav_btn = |id: &'static str, label: &'static str, glyph: IconName, enabled: bool, focus: &FocusHandle| {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .w(px(26.0))
            .h(px(24.0))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(color(if enabled { theme.text } else { theme.faint }))
            .when(enabled, |d| {
                navigation_focus_style(d.track_focus(focus), theme)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    // Pointer clicks still navigate, but should not interrupt typing in Search Settings.
                    .when(settings.searching(), |d| d.capture_any_mouse_down(|_, window, _| window.prevent_default()))
            })
            .child(icon(glyph))
    };
    div()
        .id("settings-header")
        .h(px(HEADER_H))
        .flex_shrink_0()
        .px(px(16.0))
        .border_b_1()
        .border_color(kit::hairline(theme))
        .flex()
        .items_center()
        .gap(px(12.0))
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, cx.listener(|sw, _, _, _| sw.title_press = true))
        .on_mouse_move(cx.listener(|sw, _, window, _| {
            if std::mem::take(&mut sw.title_press) {
                window.start_window_move();
            }
        }))
        .on_mouse_up(MouseButton::Left, cx.listener(|sw, _, _, _| sw.title_press = false))
        .on_mouse_down(MouseButton::Right, |ev, window, _| crate::chrome::window_menu(window, ev))
        .child(
            div()
                .rounded_full()
                .bg(kit::control_bg(theme))
                .border_1()
                .border_color(kit::hairline(theme))
                .overflow_hidden()
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Control::new(
                    nav_btn("settings-nav-back", "Back", IconName::ChevronLeft, can_back, &settings.back_focus).when(
                        can_back,
                        |d| {
                            d.on_click(cx.listener(|sw, ev: &ClickEvent, window, cx| {
                                if !ev.is_keyboard() && !sw.searching() {
                                    sw.focus.focus(window, cx);
                                }
                                sw.nav_back(cx);
                                if sw.back_focus.is_focused(window) && !sw.nav.can_back() {
                                    sw.forward_focus.focus(window, cx);
                                }
                            }))
                        },
                    ),
                    can_back,
                ))
                .child(div().w(px(1.0)).h(px(14.0)).bg(kit::hairline(theme)))
                .child(Control::new(
                    nav_btn(
                        "settings-nav-forward",
                        "Forward",
                        IconName::ChevronRight,
                        can_fwd,
                        &settings.forward_focus,
                    )
                    .when(can_fwd, |d| {
                        d.on_click(cx.listener(|sw, ev: &ClickEvent, window, cx| {
                            if !ev.is_keyboard() && !sw.searching() {
                                sw.focus.focus(window, cx);
                            }
                            sw.nav_forward(cx);
                            if sw.forward_focus.is_focused(window) && !sw.nav.can_forward() {
                                sw.back_focus.focus(window, cx);
                            }
                        }))
                    }),
                    can_fwd,
                )),
        )
        .child(
            heading
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(theme.text)),
        )
        .children(action)
        .children(buttons.render(false, theme, window))
}

fn settings_window_frame(
    content: Stateful<Div>,
    theme: &Theme,
    decorations: Decorations,
    insets: Edges<Pixels>,
    window: &mut Window,
) -> AnyElement {
    let content = content.child(crate::kinetic::interruptions());
    let Decorations::Client { tiling } = decorations else {
        return content.into_any_element();
    };
    window.set_client_inset(px(WINDOW_SHADOW));
    let border_color = if theme.dark { alpha(0xffffff, 0.08) } else { alpha(0x000000, 0.12) };
    let content = content
        .border_color(border_color)
        .when(!tiling.top, |d| d.border_t(px(WINDOW_BORDER)))
        .when(!tiling.bottom, |d| d.border_b(px(WINDOW_BORDER)))
        .when(!tiling.left, |d| d.border_l(px(WINDOW_BORDER)))
        .when(!tiling.right, |d| d.border_r(px(WINDOW_BORDER)))
        .when(!tiling.is_tiled(), |d| {
            let active = if window.is_window_active() { 1.0 } else { 0.6 };
            d.shadow(vec![
                BoxShadow {
                    color: alpha(0x000000, 0.24 * active),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(12.0),
                    spread_radius: px(-1.0),
                    inset: false,
                },
                BoxShadow {
                    color: alpha(0x000000, 0.20 * active),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ])
        });

    let out = px(RESIZE_OUTER);
    let inn = px(RESIZE_INNER);
    let band = out + inn;
    let corner_out = px(RESIZE_OUTER + 2.0);
    let corner_inn = px(RESIZE_INNER);
    let corner_sz = corner_out + corner_inn;
    let edge = |id: &'static str, which: ResizeEdge, cursor: CursorStyle| {
        div().id(id).absolute().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            window.start_window_resize(which);
        })
    };
    let (top, bottom, left, right) = (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right);
    div()
        .id("settings-window-backdrop")
        .size_full()
        .relative()
        .flex()
        .flex_col()
        .bg(transparent_black())
        .pt(insets.top)
        .pb(insets.bottom)
        .pl(insets.left)
        .pr(insets.right)
        .child(content)
        .when(top, |d| {
            d.child(
                edge("settings-edge-t", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .top(insets.top - out)
                    .left(insets.left + corner_inn)
                    .right(insets.right + corner_inn)
                    .h(band),
            )
        })
        .when(bottom, |d| {
            d.child(
                edge("settings-edge-b", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                    .bottom(insets.bottom - out)
                    .left(insets.left + corner_inn)
                    .right(insets.right + corner_inn)
                    .h(band),
            )
        })
        .when(left, |d| {
            d.child(
                edge("settings-edge-l", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                    .left(insets.left - out)
                    .top(insets.top + corner_inn)
                    .bottom(insets.bottom + corner_inn)
                    .w(band),
            )
        })
        .when(right, |d| {
            d.child(
                edge("settings-edge-r", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                    .right(insets.right - out)
                    .top(insets.top + corner_inn)
                    .bottom(insets.bottom + corner_inn)
                    .w(band),
            )
        })
        .when(top && left, |d| {
            d.child(
                edge("settings-edge-tl", ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight)
                    .top(insets.top - corner_out)
                    .left(insets.left - corner_out)
                    .size(corner_sz),
            )
        })
        .when(top && right, |d| {
            d.child(
                edge("settings-edge-tr", ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft)
                    .top(insets.top - corner_out)
                    .right(insets.right - corner_out)
                    .size(corner_sz),
            )
        })
        .when(bottom && left, |d| {
            d.child(
                edge("settings-edge-bl", ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft)
                    .bottom(insets.bottom - corner_out)
                    .left(insets.left - corner_out)
                    .size(corner_sz),
            )
        })
        .when(bottom && right, |d| {
            d.child(
                edge("settings-edge-br", ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
                    .bottom(insets.bottom - corner_out)
                    .right(insets.right - corner_out)
                    .size(corner_sz),
            )
        })
        .into_any_element()
}
