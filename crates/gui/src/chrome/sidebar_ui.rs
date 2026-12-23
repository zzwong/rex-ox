use std::{collections::HashSet, rc::Rc, time::SystemTime};

use super::{
    sidebar_list::{CHEVRON_ICON, ROW_GAP, ROW_PAD, TAB_CLOSE_SIDE, sidebar_row_h, sidebar_row_insets},
    *,
};
use crate::{
    activity_panel,
    contextmenu::Entry,
    host_picker::HostVerb,
    icons::{IconName, compact, sized},
    motion::loop_seconds,
    sidebar::{FilteredSession, HostFilter, MatchedTab, SidebarTree},
    sidebar_hosts::SidebarHost,
};

pub(super) struct SidebarGroup {
    pub host: SidebarHost,
    pub tree: SidebarTree,
}

impl SidebarGroup {
    pub fn navigable(&self) -> impl Iterator<Item = (&SidebarHost, &String, &String)> {
        self.tree.navigable.iter().map(|(session, tab)| (&self.host, session, tab))
    }

    pub fn rows(&mut self, show_header: bool) -> impl Iterator<Item = (&SidebarHost, Option<FilteredSession>)> {
        let host = &self.host;
        let sessions = std::mem::take(&mut self.tree.sessions);
        // Keep headers with their matches; headers alone are not filter results.
        let header = show_header && (!self.tree.filtering || !sessions.is_empty());
        header.then_some(None).into_iter().chain(sessions.into_iter().map(Some)).map(move |row| (host, row))
    }
}

/// Besides GPUI's row IDs, the hover and progress springs need to distinguish
/// rows from servers that happen to use the same IDs.
pub(super) fn row_key(host: &SidebarHost, multi_host: bool, key: &str) -> String {
    if multi_host { format!("host:{}:{}:{key}", host.canonical.len(), host.canonical) } else { key.to_owned() }
}

/// What brings a close button out: hover or selection in **Filter Tabs**; `a11y` builds it unseen.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CloseReach {
    pub hover: f32,
    pub selected: bool,
    pub a11y: bool,
}

/// The tab a sidebar close button closes, and the title its accessible name uses.
#[derive(Clone, Copy)]
pub(super) struct CloseTarget<'a> {
    pub host: &'a SidebarHost,
    pub session: &'a str,
    pub tab: &'a str,
    pub title: &'a str,
}

pub(super) struct SidebarClose {
    pub element: AnyElement,
    /// How far the button and its scrim have faded in, 0 to 1.
    pub shown: f32,
}

/// The host groups the sidebar draws: the shown host always, and the others
/// the choice names. Online comes from the caller so this stays a pure list.
pub(super) fn listed_hosts(hosts: &[SidebarHost], filter: &HostFilter, online: &HashSet<String>) -> Vec<SidebarHost> {
    hosts
        .iter()
        .filter(|host| host.is_current || filter.lists(&host.canonical, online.contains(&host.canonical)))
        .cloned()
        .collect()
}

/// The filter button's menu: the two named choices, then a checkbox per
/// host. The shown host is checked and cannot be unchecked.
pub(super) fn host_filter_menu_rows(
    hosts: &[SidebarHost],
    filter: &HostFilter,
    online: &HashSet<String>,
) -> Vec<Entry> {
    let mut rows = vec![
        Entry::item("All Hosts", Command::SetHostFilter(HostFilter::All))
            .icon(IconName::Layers2)
            .checked(filter.is_all()),
        Entry::item("Online Hosts", Command::SetHostFilter(HostFilter::Online))
            .icon(IconName::Activity)
            .checked(matches!(filter, HostFilter::Online)),
        Entry::Separator,
    ];
    rows.extend(hosts.iter().map(|host| {
        let checked = host.is_current || filter.lists(&host.canonical, online.contains(&host.canonical));
        Entry::item(host.name.clone(), Command::ToggleHostFilter(host.canonical.clone()))
            .icon(host.icon)
            .checkbox()
            .checked(checked)
            .enabled(!host.is_current)
    }));
    rows
}

/// The filter button's tooltip: the choice it is applying, named.
pub(super) fn host_filter_label(filter: &HostFilter, hosts: &[SidebarHost]) -> String {
    match filter {
        HostFilter::All => "Filter Tabs".to_owned(),
        HostFilter::Online => "Filter Tabs — Online Hosts".to_owned(),
        HostFilter::Only(canonicals) => {
            let names: Vec<&str> = hosts
                .iter()
                .filter(|host| host.is_current || canonicals.contains(&host.canonical))
                .map(|host| host.name.as_str())
                .collect();
            if names.is_empty() {
                "Filter Tabs — No Hosts".to_owned()
            } else {
                format!("Filter Tabs — {}", names.join(", "))
            }
        }
    }
}

/// A host folded away shows its header alone. A filter still reveals the
/// matches inside it, as it does inside a collapsed session.
pub(super) fn fold_collapsed_host(tree: &mut SidebarTree, collapsed: bool) {
    if collapsed && !tree.filtering {
        tree.sessions.clear();
        tree.navigable.clear();
    }
}

/// The glyph a host header draws when it isn't spinning.
pub(super) fn host_header_icon(host: &SidebarHost) -> IconName {
    host.icon
}

/// A host row's right-click menu: This Computer makes sessions, a remote host
/// also connects, edits and removes. The identity and edit rows act through
/// Settings > Remote Hosts, so a server this app isn't configured with keeps
/// those rows disabled.
pub(super) fn host_menu_rows(host: &SidebarHost, configured: bool, disconnected: bool) -> Vec<Entry> {
    let address = host.address.clone();
    let new_session = Entry::item(
        if host.is_local { "New Local Session" } else { "New Session on Host" },
        Command::Host(HostVerb::NewSession, Some(address.clone())),
    )
    .icon(IconName::Plus);
    if host.is_local {
        return vec![new_session];
    }
    let link = if disconnected {
        Entry::item("Reconnect", Command::ReconnectHost(address.clone())).icon(IconName::RotateCcw)
    } else {
        Entry::item("Disconnect", Command::DisconnectHost(address.clone())).icon(IconName::Plug)
    };
    vec![
        new_session,
        Entry::Separator,
        link,
        Entry::item("Edit Host", Command::EditHost(address.clone())).icon(IconName::Pencil).enabled(configured),
        Entry::item("Remove Host…", Command::Host(HostVerb::Remove, Some(address)))
            .icon(IconName::X)
            .enabled(configured)
            .danger(),
    ]
}

/// Each row keeps its regular scroll-list footprint. The lifted row is
/// painted last, with the same viewport clip as the rest of its session.
/// A lane with nothing lifted draws its rows in place and is not
/// represented here: only a moving row needs a spring.
pub(super) struct TabLane {
    layout: super::tab_drag::Layout,
    track: Rc<super::tab_drag::Track>,
    step: f32,
    row_h: f32,
    len: usize,
    insets: (Pixels, Pixels),
}

impl TabLane {
    pub fn new(
        ws: &mut Workspace,
        host: &SidebarHost,
        session: &str,
        filtered: bool,
        tabs: &[MatchedTab],
        step: f32,
        row_h: f32,
    ) -> Option<Self> {
        // Observed hosts deliberately have no mutation connection. Other
        // sessions on the connected host can use the normal control socket.
        if filtered || !host.is_current || !ws.is_connected() || tabs.is_empty() {
            return None;
        }
        let track = ws.tab_reorder.track(session, super::tab_drag::Axis::Y);
        let layout = if ws.tab_reorder.moving(&track) {
            let ids: Vec<&str> = tabs.iter().map(|m| m.tab.window_id.as_str()).collect();
            let lengths = vec![step; tabs.len()];
            ws.tab_reorder.layout(track.clone(), &ids, &lengths, 0.0, 0.0)
        } else {
            super::tab_drag::Layout::still()
        };
        let insets = sidebar_row_insets(ws.settings.toolbar_layout);
        Some(Self { layout, track, step, row_h, len: tabs.len(), insets })
    }

    pub fn position(
        &self,
        ws: &mut Workspace,
        ix: usize,
        id: &str,
        now: Instant,
        animating: &mut bool,
    ) -> (f32, bool, bool) {
        let base = ix as f32 * self.step;
        // A still lane keeps its rows in their slots, and touches nothing.
        if !self.layout.moving() {
            return (base, false, false);
        }
        let spring = ws.tab_reorder.row_spring(self.track.session(), id, base, now);
        let (position, lifted) = self.layout.step(ix, base, spring, ws.motion, now);
        let moving = !spring.settled();
        *animating |= moving;
        if self.layout.has_landed(ix, lifted) {
            ws.tab_reorder.landed();
        }
        (position, lifted, lifted || moving || position != base)
    }

    pub fn row(
        &self,
        row: Stateful<Div>,
        ix: usize,
        tab: &str,
        position: f32,
        lift: Option<(&mut Option<AnyElement>, f32)>,
        cx: &Context<Workspace>,
    ) -> AnyElement {
        let grab = super::tab_drag::Grab { track: self.track.clone(), tab: tab.to_owned(), start: position };
        let row = super::tab_drag::press(row, Some(grab), cx);
        let slot = div().relative().w_full().h(px(self.row_h)).flex_shrink_0();
        let positioned = |row: Stateful<Div>, top| div().absolute().left_0().right_0().top(px(top)).child(row);
        let slot = if let Some((overlay, top)) = lift {
            *overlay = Some(positioned(row, top).into_any_element());
            slot
        } else {
            slot.child(positioned(row, position - ix as f32 * self.step))
        };
        // The first row measures the lane; it covers one slot, so it tells
        // the track how tall the lane is. Match the rows' horizontal bounds.
        let (left, right) = self.insets;
        if ix == 0 { self.track.watch(slot, Some((self.len as f32 * self.step, left, right))) } else { slot }
            .into_any_element()
    }
}

impl Workspace {
    /// The front program keeps its highlight when the list loses keyboard focus.
    pub(super) fn sidebar_activity_rows(
        &mut self,
        theme: &Theme,
        now: Instant,
        step: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let focused = self.activity_focus.is_focused(window);
        let groups = self.activity_groups(cx);
        let host = self.endpoint().to_owned();
        self.sidebar_activity.sync(&host, &groups);
        // A reveal can jump in prepaint. Keep enough rows for either
        // viewport and keep all rows available to accessibility clients.
        let screen = crate::chrome::frame_viewport(window).height;
        let mut bottom = screen - self.sidebar_activity.scroll.offset().y;
        let mut past_selection = !focused;
        let mut y = px(0.0);
        let grouping = self.activity_grouping;
        let (left, right) = sidebar_row_insets(self.settings.toolbar_layout);
        // The sidebar draws its own rows at the text size its setting names,
        // so the Activity rows are drawn at the same size rather than a fixed
        // one that would crowd them at Large and look lost at Small.
        let scale = activity_panel::Scale::of(crate::desktop_text::DesktopTextSize::resolve(
            self.settings.sidebar_text_size,
            cx,
        ));
        let wall = SystemTime::now();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut any = false;
        #[cfg(feature = "terminal-bench")]
        let local = rex_core::server::same_server(self.endpoint(), &self.local_server);
        for group in &groups {
            if let Some((host, icon)) = &group.host {
                rows.push(
                    div()
                        .ml(left)
                        .mr(right)
                        .child(activity_panel::host_header(theme, host, *icon, scale))
                        .into_any_element(),
                );
            }
            rows.push(
                div()
                    .ml(left)
                    .mr(right)
                    .child(activity_panel::group_heading(theme, &group.heading, group.state, scale))
                    .into_any_element(),
            );
            for (index, line) in group.lines.iter().enumerate() {
                any = true;
                #[cfg(feature = "terminal-bench")]
                if line.in_front() {
                    crate::terminal_bench::front_activity(local, rows.len(), line.record.state);
                }
                let selected = self.sidebar_activity.selected(line);
                let height = scale.row(line, grouping);
                let top = y;
                // Count only the rows, so headings and gaps provide overscan.
                y += height;
                if selected {
                    self.sidebar_activity.track_slot(rows.len(), focused);
                    past_selection = true;
                    bottom = bottom.max(y + screen);
                } else if past_selection && top > bottom && !window.is_a11y_active() {
                    rows.push(div().mt(activity_panel::row_gap(index)).h(height).into_any_element());
                    continue;
                }
                let lit = selected && focused;
                let style = activity_panel::RowStyle {
                    lit,
                    fill: if lit { Some(color(theme.accent)) } else { line.in_front().then(|| color(theme.raised)) },
                    hover: (!lit).then(|| alpha(theme.raised, 0.7)),
                };
                let row = self.activity_row(
                    line,
                    style,
                    grouping,
                    true,
                    scale,
                    step,
                    true,
                    crate::toolbar::sidebar_card_side(self.settings.toolbar_layout),
                    wall,
                    theme,
                    now,
                    cx,
                );
                rows.push(div().ml(left).mr(right).mt(activity_panel::row_gap(index)).child(row).into_any_element());
            }
        }
        self.activity_sidebar_labels = any;
        if !any {
            rows.push(
                div()
                    .ml(left)
                    .mr(right)
                    .px(px(ROW_PAD))
                    .py(px(14.0))
                    .text_size(scale.text(12.0))
                    .text_color(color(theme.faint))
                    .child(activity_panel::EMPTY)
                    .into_any_element(),
            );
        }
        rows
    }

    /// A presented tab's restore button, which keeps its place at the end of the row.
    pub(super) fn sidebar_restore_button(
        &self,
        host: &SidebarHost,
        session: &str,
        tab: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !host.is_current || session != self.shown_id() {
            return None;
        }
        let token = self.presented_tab(tab)?;
        Some(self.tab_restore_button(tab, token, TAB_CLOSE_SIDE, theme, cx).into_any_element())
    }

    /// A tab row's close button over the end of its title, built unseen for assistive technology.
    pub(super) fn sidebar_close_button(
        &mut self,
        target: CloseTarget,
        reach: CloseReach,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<SidebarClose> {
        let CloseTarget { host, session, tab, title } = target;
        let key = row_key(host, true, &format!("close:{session}:{tab}"));
        let shown = if reach.selected { 1.0 } else { reach.hover };
        self.close_guard.note(&key, shown);
        if shown == 0.0 && !reach.a11y {
            return None;
        }
        let press = {
            let (host, session, tab) = (host.clone(), session.to_owned(), tab.to_owned());
            move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                ws.press_sidebar_close(&host, &session, &tab, window, cx)
            }
        };
        let debug_close = format!("debug-sidebar-close:{session}:{tab}");
        let slot = div()
            .id(SharedString::from(key.clone()))
            .debug_selector(move || debug_close)
            .role(Role::Button)
            .aria_label(format!("{}: {title}", crate::toolbar::CLOSE_TAB))
            .h(px(TAB_CLOSE_SIDE))
            .w(px(TAB_CLOSE_SIDE))
            .flex_shrink_0()
            .on_a11y_action(accesskit::Action::Click, {
                let (host, session, tab) = (host.clone(), session.to_owned(), tab.to_owned());
                let ws = cx.weak_entity();
                move |_, window, cx| {
                    let _ = ws.update(cx, |ws, cx| {
                        ws.sidebar_close_a11y_clicked(&host, &session, &tab, window, cx);
                    });
                }
            });
        if shown == 0.0 {
            // Unseen, it has no pointer handlers, so a click there lands on the row.
            return Some(SidebarClose { element: slot.into_any_element(), shown });
        }
        let drop_target = (self.pane_drag_captures_pointer() && host.is_current && session == self.shown_id())
            .then(|| tab.to_owned());
        let tip_key = format!("{}{key}", crate::tooltip::SIDEBAR_CLOSE_PREFIX);
        let guard_key = key.clone();
        let probed = SharedString::from(key);
        let button = slot
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(color(theme.muted))
            .hover(|d| {
                let picked = [theme.chrome, theme.raised].map(|row| crate::themes::mix(row, theme.accent, 0.16));
                let rows = [theme.chrome, theme.raised, picked[0], picked[1]];
                d.bg(alpha(theme.danger, crate::header::CLOSE_HOVER_WASH))
                    .text_color(crate::header::close_hover_ink(theme, rows))
            })
            .child(compact(IconName::X))
            .map(|d| self.tab_reorder.cover_drops(d))
            .when_some(drop_target, |d, tab| self.watch_pane_drop_close(d, tab))
            .on_mouse_down(MouseButton::Left, {
                let key = guard_key.clone();
                cx.listener(move |ws, _, window, cx| {
                    // A press before the button settles goes to the row, selecting the tab.
                    if ws.close_guard.press(&key, Instant::now()) {
                        cx.stop_propagation();
                        ws.settle_open(window, cx);
                    }
                })
            })
            .on_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                if matches!(ev, ClickEvent::Mouse(_)) && !ws.close_guard.take_press(&guard_key) {
                    return;
                }
                cx.stop_propagation();
                press(ws, window, cx);
            }));
        // The same tooltip the toolbar's tab carries, with the user's key.
        let button = command_tip(
            button,
            tip_key,
            crate::toolbar::CLOSE_TAB,
            &Command::CloseCurrentTab,
            &self.keys,
            false,
            theme,
        )
        .map(|d| crate::bounds::watching(d, probed))
        .into_any_element();
        Some(SidebarClose { element: button, shown })
    }

    pub(super) fn sidebar_close_a11y_clicked(
        &mut self,
        host: &SidebarHost,
        session: &str,
        tab: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tab_action_has_no_question(window) {
            self.press_sidebar_close(host, session, tab, window, cx);
        }
    }

    /// Closes the row's tab, or asks first when the close policy checks work.
    fn press_sidebar_close(
        &mut self,
        host: &SidebarHost,
        session: &str,
        tab: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_row_action(host, session.to_owned(), Some(tab.to_owned()), window, cx);
    }

    /// Shift+Delete in **Filter Tabs**; a presented tab has no close button, so it is left alone.
    pub(crate) fn close_selected_sidebar_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.sidebar_navigable();
        let Some(ix) = self.sidebar_state.clamped_selection(targets.len()) else { return };
        let Some((host, session, tab)) = targets.into_iter().nth(ix) else { return };
        if host.is_current && session == self.shown_id() && self.presented_tab(&tab).is_some() {
            return;
        }
        self.press_sidebar_close(&host, &session, &tab, window, cx);
        cx.notify();
    }

    pub(super) fn sidebar_groups(&self) -> Vec<SidebarGroup> {
        let hosts = self.sidebar_hosts();
        let online: HashSet<String> =
            hosts.iter().filter(|host| self.sidebar_host_is_online(host)).map(|host| host.canonical.clone()).collect();
        listed_hosts(&hosts, self.sidebar_state.host_filter(), &online)
            .into_iter()
            .map(|host| {
                let inputs = self.host_sidebar_session_inputs(&host);
                let mut tree = if host.is_current {
                    self.sidebar_state.build_tree(&inputs)
                } else {
                    self.sidebar_state.build_tree_for(&inputs, self.host_sidebar_state(&host))
                };
                // A session folding shut keeps its rows until they have
                // shrunk out; they are still out of keyboard reach.
                if !self.session_folds.is_empty() && !tree.filtering {
                    let other = (!host.is_current).then_some(host.canonical.as_str());
                    for (s, input) in tree.sessions.iter_mut().zip(inputs.iter()) {
                        if s.collapsed
                            && s.id == input.id
                            && self.session_folds.contains_key(&crate::workspace::session_fold_key(other, &s.id))
                        {
                            s.status = crate::sidebar::open_status(input);
                        }
                    }
                }
                fold_collapsed_host(&mut tree, self.sidebar_state.is_host_collapsed(&host.canonical));
                SidebarGroup { host, tree }
            })
            .collect()
    }

    pub(crate) fn visible_sidebar_sessions(&self) -> impl Iterator<Item = (SidebarHost, String)> {
        self.sidebar_groups().into_iter().flat_map(|group| {
            group.tree.sessions.into_iter().filter(|row| !row.leaving).map(move |row| (group.host.clone(), row.id))
        })
    }

    /// The tab targets in the same order used by rendering and scroll-to-row.
    pub(crate) fn sidebar_navigable(&self) -> Vec<(SidebarHost, String, String)> {
        self.sidebar_groups()
            .iter()
            .flat_map(SidebarGroup::navigable)
            .map(|(host, session, tab)| (host.clone(), session.clone(), tab.clone()))
            .collect()
    }

    pub(super) fn sidebar_host_header(
        &mut self,
        host: &SidebarHost,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        visible: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = self.sidebar_host_note(host);
        let policy = note == Some(rex_core::control::ProbeError::DevicePolicy.label());
        #[cfg(feature = "terminal-bench")]
        if visible {
            crate::terminal_bench::host(host.is_local, host.is_current, note);
        }
        let glyph = if matches!(note, Some("Reconnecting…" | "Connecting…")) {
            let spinner = sized(IconName::Loader, 14.0);
            if visible && self.motion != crate::motion::Style::Off {
                self.ambient = true;
                spinner.rotate(radians(loop_seconds(now).fract() * std::f32::consts::TAU))
            } else {
                spinner
            }
        } else {
            sized(host_header_icon(host), 14.0)
        };
        let key = row_key(host, true, "header");
        let hover = self.hover_amount(&key, now, animating);
        let collapsed = self.sidebar_state.is_host_collapsed(&host.canonical);
        let filtering = self.sidebar_state.is_filtering();
        // The controls keep their room unused until the pointer is over the
        // row, so the header doesn't shift under it.
        let (new_session, fold) = if hover == 0.0 {
            let placeholder = || div().size(px(18.0)).flex_shrink_0().into_any_element();
            (placeholder(), placeholder())
        } else {
            let new_id = row_key(host, true, "host-new-session");
            let address = host.address.clone();
            let new_session_label = "New Session on Host";
            let new_session = div()
                .id(SharedString::from(new_id.clone()))
                .role(Role::Button)
                .aria_label(new_session_label)
                .size(px(18.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .opacity(hover)
                .text_color(color(theme.muted))
                .hover(|s| s.bg(alpha(theme.text, 0.08)).text_color(color(theme.text)))
                .child(compact(IconName::Plus))
                .map(|d| hint_tip(d, new_id, new_session_label, None, false, theme))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, window, cx| {
                        // Don't also switch to the host the button sits on.
                        cx.stop_propagation();
                        ws.settle_open(window, cx);
                    }),
                )
                .on_click(cx.listener(move |ws, _, window, cx| {
                    cx.stop_propagation();
                    ws.new_session_on_host(&address, window, cx);
                }));
            // The tooltip's key carries the state, so folding the host
            // doesn't leave "Collapse Host" hanging under a folded row.
            let fold_id = row_key(host, true, &format!("host-toggle:{collapsed}"));
            let canonical = host.canonical.clone();
            let fold_label = if collapsed { "Expand Host" } else { "Collapse Host" };
            let fold = div()
                .id(SharedString::from(fold_id.clone()))
                .role(Role::Button)
                .aria_label(fold_label)
                .w(px(18.0))
                .h(px(22.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .opacity(hover)
                .text_color(color(theme.muted))
                .hover(|s| s.bg(alpha(theme.text, 0.08)).text_color(color(theme.text)))
                .child(sized(if collapsed { IconName::ChevronRight } else { IconName::ChevronDown }, CHEVRON_ICON))
                .map(|d| hint_tip(d, fold_id, fold_label, None, false, theme))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _, window, cx| {
                        cx.stop_propagation();
                        ws.settle_open(window, cx);
                    }),
                )
                .on_click(cx.listener(move |ws, _, _, cx| {
                    cx.stop_propagation();
                    ws.toggle_host_collapsed(&canonical, cx);
                }));
            (new_session.into_any_element(), fold.into_any_element())
        };
        let menu_host = host.clone();
        let (left, right) = sidebar_row_insets(self.settings.toolbar_layout);
        let text = crate::desktop_text::DesktopTextSize::resolve(self.settings.sidebar_text_size, cx);
        div()
            .id(SharedString::from(key.clone()))
            .role(Role::TreeItem)
            .aria_label(host.name.clone())
            .when(policy, |row| row.aria_description(rex_core::control::ProbeError::DevicePolicy.label()))
            .aria_expanded(!collapsed || filtering)
            .aria_level(1)
            .h(px(sidebar_row_h(text)))
            .ml(left)
            .mr(right)
            .px(px(ROW_PAD))
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .rounded(px(7.0))
            .bg(alpha(theme.raised, 0.7 * hover))
            .text_size(px(text - 1.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(theme.muted))
            .cursor_pointer()
            .on_hover(hover_tracker(key))
            .when(!host.is_current || self.status().can_reconnect_here(), |row| {
                let address = host.address.clone();
                row.on_click(cx.listener(move |ws, _, window, cx| {
                    ws.switch_host(address.clone(), window, cx);
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    ws.settle_open(window, cx);
                    ws.close_tab_menu(cx);
                    ws.open_sidebar_host_menu(&menu_host, ev.position, cx);
                }),
            )
            .child(div().size(px(14.0)).flex_shrink_0().child(glyph))
            .child(div().flex_1().min_w_0().truncate().child(host.name.clone()))
            .when_some(note, |d, note| {
                let badge = div()
                    .flex_shrink_0()
                    .text_size(px(text - 2.0))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(color(theme.faint))
                    .child(if policy { "Device policy" } else { note });
                if policy {
                    d.child(
                        badge.id("policy-stop").tooltip(crate::settings_window::kit::text_tooltip(note.into(), theme)),
                    )
                } else {
                    d.child(badge)
                }
            })
            .child(new_session)
            .when(!filtering, |d| d.child(fold))
            .into_any_element()
    }

    /// Opens the host filter at the pointer. The field stays where the
    /// button was, as on the Mac, until the menu closes.
    pub(crate) fn open_sidebar_host_filter_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.after_focusing_sidebar_filter(window, cx, |ws, _, cx| {
            let hosts = ws.sidebar_hosts();
            let online = hosts
                .iter()
                .filter(|host| ws.sidebar_host_is_online(host))
                .map(|host| host.canonical.clone())
                .collect();
            let rows = host_filter_menu_rows(&hosts, ws.sidebar_state.host_filter(), &online);
            ws.open_context_menu(rows, None, point(at.x, at.y - px(16.0)), cx);
            ws.host_filter_menu = true;
            ws.hover_tips.forget("show-tab-filter");
        });
    }

    /// Opens the menu of `host` at the pointer.
    pub(crate) fn open_sidebar_host_menu(
        &mut self,
        host: &SidebarHost,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let configured =
            self.settings.remote_hosts.iter().any(|h| rex_core::server::same_server(&h.address, &host.address));
        let disconnected = crate::host_link::is_disconnected(&host.address);
        self.open_context_menu(host_menu_rows(host, configured, disconnected), None, position, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashSet};

    use gpui_kit::{Modifiers, VisualTestContext, px, size};
    use serde_json::json;

    use super::{Entry, SidebarGroup, host_header_icon, row_key};
    use crate::{
        host_picker::HostVerb,
        icons::IconName,
        motion::Style,
        settings::{HostIcon, RemoteHost, ToolbarBehavior, ToolbarLayout},
        sidebar::{HostFilter, SidebarSessionInput, SidebarSessionTabs, SidebarState, SidebarTabInput},
        sidebar_hosts::SidebarHost,
        workspace::Command,
    };

    #[::core::prelude::v1::test]
    fn removing_a_tab_clears_its_sidebar_close_tooltip_without_pointer_motion() {
        use crate::workspace::tests::{install_test_switch, with_test_native_input_workspace};

        let view = |revision: u64, tabs: &[&str]| {
            let windows: Vec<_> =
                tabs.iter().enumerate().map(|(i, id)| json!({"window_id": id, "label": format!("Tab {i}")})).collect();
            json!({
                "session_id": "fixture",
                "revision": revision,
                "active_window_id": tabs[0],
                "windows": windows,
            })
        };
        with_test_native_input_workspace(
            module_path!(),
            "removing_a_tab_clears_its_sidebar_close_tooltip_without_pointer_motion",
            |workspace, cx| {
                cx.simulate_resize(size(px(1000.0), px(700.0)));
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                        ws.sidebar_open = true;
                        ws.motion = Style::Off;
                        assert!(install_test_switch(ws, "fixture", view(1, &["fixture-tab-0", "fixture-tab-1"]), cx));
                        ws.sessions.load(
                            vec![rex_core::session::SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                            0,
                            ws.sessions.epoch(),
                        );
                    })
                    .unwrap();
                let draw_once = |cx: &mut VisualTestContext| {
                    cx.update(|window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                    });
                };
                let draw = |cx: &mut VisualTestContext| {
                    draw_once(cx);
                    draw_once(cx);
                };
                draw(cx);
                let row = cx.debug_bounds("sidebar-title:w:fixture-tab-1").expect("the second tab's row").center();
                cx.simulate_mouse_move(row, None, Modifiers::default());
                draw(cx);
                let at = cx
                    .debug_bounds("debug-sidebar-close:fixture:fixture-tab-1")
                    .expect("its sidebar close button")
                    .center();
                cx.simulate_mouse_move(at, None, Modifiers::default());
                draw(cx);
                let shown = workspace
                    .update(cx, |ws, _, _| {
                        ws.hover_tips.shown().map(|shown| {
                            matches!(&shown.hover.body, crate::tooltip::Body::Text { label, .. } if label == crate::toolbar::CLOSE_TAB)
                        })
                    })
                    .unwrap();
                assert_eq!(shown, Some(true));
                workspace
                    .update(cx, |ws, _, _| {
                        ws.hover_tips.make_due_for_test();
                    })
                    .unwrap();

                workspace.update(cx, |ws, _, _| ws.on_view(view(2, &["fixture-tab-0"]))).unwrap();
                draw_once(cx);
                let hovered = workspace
                    .update(cx, |ws, window, _| ws.hover_tips.latest_for_test(window).map(|hover| hover.key))
                    .unwrap();
                assert!(hovered.is_none_or(|key| !key.ends_with("close:fixture:fixture-tab-1")));
                draw_once(cx);
                assert!(workspace.update(cx, |ws, _, _| ws.hover_tips.shown().is_none()).unwrap());
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_replacement_sidebar_close_tooltip_waits_for_pointer_motion() {
        use std::time::Instant;

        use gpui_kit::MouseExitEvent;

        use crate::{chrome::CLOSE_READY, workspace::tests::install_test_switch};

        let view = |revision: u64, tabs: &[&str]| {
            json!({
                "session_id": "fixture", "revision": revision, "active_window_id": tabs[0],
                "windows": tabs.iter().map(|id| json!({"window_id": id, "label": "Lab Tab"})).collect::<Vec<_>>(),
            })
        };
        crate::workspace::tests::with_test_text_workspace(
            module_path!(),
            "a_replacement_sidebar_close_tooltip_waits_for_pointer_motion",
            |_| std::sync::Arc::new(::gpui::NoopTextSystem::new()),
            |workspace, cx| {
                cx.simulate_resize(size(px(1000.0), px(700.0)));
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                        ws.sidebar_open = true;
                        ws.motion = Style::Off;
                        assert!(install_test_switch(ws, "fixture", view(1, &["one", "two", "three", "four"]), cx));
                        ws.sessions.load(
                            vec![rex_core::session::SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                            0,
                            ws.sessions.epoch(),
                        );
                    })
                    .unwrap();
                let draw = |cx: &mut VisualTestContext| {
                    for _ in 0..4 {
                        cx.update(|window, cx| {
                            window.refresh();
                            window.draw(cx).clear(cx);
                        });
                    }
                };
                let close_tip =
                    |cx: &mut VisualTestContext| {
                        workspace
                            .update(cx, |ws, _, _| {
                                ws.hover_tips.shown().filter(|shown| matches!(&shown.hover.body,
                            crate::tooltip::Body::Text { label, .. } if label == crate::toolbar::CLOSE_TAB
                        )).map(|shown| shown.hover.key.clone())
                            })
                            .unwrap()
                    };
                draw(cx);
                let row = cx.debug_bounds("sidebar-title:w:two").unwrap().center();
                cx.simulate_mouse_move(row, None, Modifiers::default());
                draw(cx);
                let at = cx.debug_bounds("debug-sidebar-close:fixture:two").unwrap().center();
                cx.simulate_mouse_move(at, None, Modifiers::default());
                draw(cx);
                assert!(close_tip(cx).unwrap().ends_with(":close:fixture:two"));
                workspace
                    .update(cx, |ws, _, _| {
                        ws.hover_tips.make_due_for_test();
                    })
                    .unwrap();
                draw(cx);
                workspace.update(cx, |ws, _, _| ws.on_view(view(2, &["one", "three", "four"]))).unwrap();
                draw(cx);
                assert!(cx.debug_bounds("debug-sidebar-close:fixture:three").unwrap().contains(&at));
                assert_eq!(close_tip(cx), None, "a replacement must not start the delay at a still pointer");
                let dx = gpui_kit::point(px(1.0), px(0.0));
                cx.simulate_mouse_move(at + dx, None, Modifiers::default());
                assert!(
                    close_tip(cx).is_some_and(|tip| tip.ends_with(":close:fixture:three")),
                    "motion alone must draw the frame that starts the replacement's delay"
                );
                let stamp = Instant::now() - CLOSE_READY;
                workspace.update(cx, |ws, _, _| ws.close_guard.begin_frame(stamp)).unwrap();
                let shifted = at + dx * 2.0;
                cx.simulate_mouse_move(shifted, None, Modifiers::default());
                assert_eq!(
                    workspace.update(cx, |ws, _, _| ws.close_guard.frame_started_at()).unwrap(),
                    Some(stamp),
                    "ordinary motion over the button must not redraw"
                );

                workspace.update(cx, |ws, _, _| ws.on_view(view(3, &["one", "four"]))).unwrap();
                draw(cx);
                assert_eq!(close_tip(cx), None);
                cx.simulate_event(MouseExitEvent { position: shifted, ..Default::default() });
                cx.simulate_mouse_move(shifted, None, Modifiers::default());
                draw(cx);
                assert!(close_tip(cx).unwrap().ends_with(":close:fixture:four"));
                let other_row = cx.debug_bounds("sidebar-title:w:one").unwrap().center();
                cx.simulate_mouse_move(other_row, None, Modifiers::default());
                draw(cx);
                let other = cx.debug_bounds("debug-sidebar-close:fixture:one").unwrap().center();
                cx.simulate_mouse_move(other, None, Modifiers::default());
                draw(cx);
                assert!(close_tip(cx).unwrap().ends_with(":close:fixture:one"));
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_sidebar_hover_card_tracks_a_rename_and_stays_dismissed_until_leave() {
        use crate::tooltip::Body;
        use crate::workspace::tests::{install_test_switch, with_test_native_input_workspace};

        let view = |revision, title| {
            json!({
                "session_id": "fixture",
                "revision": revision,
                "active_window_id": "fixture-tab",
                "windows": [{"window_id": "fixture-tab", "label": title}],
            })
        };
        with_test_native_input_workspace(
            module_path!(),
            "a_sidebar_hover_card_tracks_a_rename_and_stays_dismissed_until_leave",
            |workspace, cx| {
                cx.simulate_resize(size(px(1000.0), px(700.0)));
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                        ws.sidebar_open = true;
                        ws.motion = Style::Off;
                        assert!(install_test_switch(ws, "fixture", view(1, "Lab Alpha"), cx));
                        ws.sessions.load(
                            vec![rex_core::session::SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                            0,
                            ws.sessions.epoch(),
                        );
                    })
                    .unwrap();
                let draw = |cx: &mut VisualTestContext| {
                    for _ in 0..2 {
                        cx.update(|window, cx| {
                            window.refresh();
                            window.draw(cx).clear(cx);
                        });
                    }
                };
                draw(cx);
                let row = cx.debug_bounds("sidebar-title:w:fixture-tab").expect("the tab row").center();
                cx.simulate_mouse_move(row, None, Modifiers::default());
                draw(cx);
                let at = workspace
                    .update(cx, |ws, _, _| {
                        let shown = ws.hover_tips.shown().expect("the sidebar card");
                        assert!(matches!(&shown.hover.body, Body::SidebarTab(tab) if tab.title == "Lab Alpha"));
                        ws.hover_tips.make_due_for_test()
                    })
                    .unwrap();
                draw(cx);

                workspace.update(cx, |ws, _, _| ws.on_view(view(2, "Lab Beta"))).unwrap();
                draw(cx);
                workspace
                    .update(cx, |ws, _, _| {
                        let shown = ws.hover_tips.shown().expect("the card stays open during a rename");
                        assert!(matches!(&shown.hover.body, Body::SidebarTab(tab) if tab.title == "Lab Beta"));
                        assert_eq!(shown.at, at, "the rename does not restart the delay");
                        assert!(ws.dismiss_card());
                    })
                    .unwrap();
                draw(cx);
                assert!(workspace.update(cx, |ws, _, _| ws.hover_tips.shown().is_none()).unwrap());
                cx.simulate_mouse_move(gpui_kit::point(px(700.0), px(450.0)), None, Modifiers::default());
                draw(cx);
                cx.simulate_mouse_move(row, None, Modifiers::default());
                draw(cx);
                assert!(workspace.update(cx, |ws, _, _| ws.hover_tips.shown().is_some()).unwrap());
            },
        );
    }

    fn sample_groups(query: &str, current: &str) -> Vec<SidebarGroup> {
        let mut state = SidebarState::default();
        state.set_filter_query(query.to_owned());
        let remotes = [RemoteHost {
            id: "remote".into(),
            name: "Build host".into(),
            address: "/run/remote.sock".into(),
            icon: HostIcon::Globe,
            paused: false,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        }];
        crate::sidebar_hosts::ordered_hosts("/run/local.sock", current, &remotes)
            .into_iter()
            .map(|host| {
                let tree = state.build_tree(&[SidebarSessionInput {
                    id: "session".into(),
                    name: "session".into(),
                    current: host.is_current,
                    leaving: false,
                    status: SidebarSessionTabs::Loaded(vec![SidebarTabInput {
                        window_id: "window".into(),
                        index: 0,
                        name: if host.is_local { "logs" } else { "build" }.into(),
                        is_active: true,
                        icons: vec![],
                    }]),
                }]);
                SidebarGroup { host, tree }
            })
            .collect()
    }

    #[test]
    fn a_remote_hosts_header_takes_the_icon_its_settings_row_has() {
        let remote = RemoteHost {
            id: "remote".into(),
            name: "Build host".into(),
            address: "/run/remote.sock".into(),
            icon: HostIcon::Cloud,
            paused: false,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        };
        let host = crate::sidebar_hosts::ordered_hosts("/run/local.sock", "/run/remote.sock", &[remote])
            .into_iter()
            .find(|host| !host.is_local)
            .expect("the remote host");
        assert_eq!(host_header_icon(&host), IconName::Cloud);
    }

    #[test]
    fn host_order_and_row_keys_do_not_depend_on_current_status() {
        let groups = sample_groups("", "/run/local.sock");
        let targets = |groups: &[SidebarGroup]| {
            groups
                .iter()
                .flat_map(SidebarGroup::navigable)
                .map(|(h, _, w)| row_key(h, true, &format!("w:{w}")))
                .collect::<Vec<_>>()
        };
        let before = targets(&groups);
        assert_eq!(before.len(), 2);
        assert_ne!(before[0], before[1]);
        assert_eq!(targets(&sample_groups("", "/run/remote.sock")), before);
        assert_eq!(row_key(&groups[0].host, false, "w:window"), "w:window");
    }

    #[test]
    fn headers_precede_sessions_and_are_not_filter_results() {
        let mut groups = sample_groups("build", "/run/local.sock");
        assert_eq!(groups[0].rows(true).count(), 0);
        assert_eq!(groups[1].navigable().count(), 1);
        let mut rows = groups[1].rows(true);
        assert!(matches!(rows.next(), Some((_, None))));
        assert!(matches!(rows.next(), Some((_, Some(_)))));
        assert!(rows.next().is_none());
        assert!(sample_groups("", "/run/local.sock")[0].rows(false).all(|(_, session)| session.is_some()));
    }

    fn host(name: &str, address: &str, local: bool) -> SidebarHost {
        crate::sidebar_hosts::ordered_hosts(
            "/run/local.sock",
            address,
            &[RemoteHost {
                id: "remote".into(),
                name: name.into(),
                address: address.into(),
                icon: HostIcon::Globe,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            }],
        )
        .into_iter()
        .find(|h| h.name == if local { "This Computer" } else { name })
        .expect("a listed host")
    }

    fn two_hosts() -> Vec<SidebarHost> {
        crate::sidebar_hosts::ordered_hosts(
            "/run/local.sock",
            "/run/local.sock",
            &[RemoteHost {
                id: "remote".into(),
                name: "Build host".into(),
                address: "/run/remote.sock".into(),
                icon: HostIcon::Globe,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            }],
        )
    }

    fn online(hosts: &[SidebarHost]) -> HashSet<String> {
        HashSet::from([hosts[0].canonical.clone()])
    }

    #[test]
    fn the_host_choice_decides_which_groups_are_listed() {
        let hosts = two_hosts();
        let only_local = online(&hosts);
        let listed = |filter| -> Vec<String> {
            super::listed_hosts(&hosts, filter, &only_local).into_iter().map(|host| host.name).collect()
        };
        assert_eq!(listed(&HostFilter::All), ["This Computer", "Build host"]);
        assert_eq!(listed(&HostFilter::Online), ["This Computer"]);
        let remote_only = HostFilter::Only(BTreeSet::from([hosts[1].canonical.clone()]));
        assert_eq!(listed(&remote_only), ["This Computer", "Build host"], "the shown host is always listed");

        // A window showing the remote host still lists it when the choice names no hosts.
        let mut current = hosts.clone();
        current[0].is_current = false;
        current[1].is_current = true;
        let none = HostFilter::Only(BTreeSet::new());
        let names: Vec<String> =
            super::listed_hosts(&current, &none, &HashSet::new()).into_iter().map(|host| host.name).collect();
        assert_eq!(names, ["Build host"]);
    }

    #[test]
    fn the_host_menu_names_the_choices_and_checks_the_listed_hosts() {
        let hosts = two_hosts();
        let online = online(&hosts);
        let rows = super::host_filter_menu_rows(&hosts, &HostFilter::All, &online);
        let labels: Vec<&str> = rows
            .iter()
            .map(|entry| match entry {
                Entry::Item(item) => item.label.as_ref(),
                Entry::Separator => "---",
            })
            .collect();
        assert_eq!(labels, ["All Hosts", "Online Hosts", "---", "This Computer", "Build host"]);
        let items: Vec<_> = rows
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(item),
                Entry::Separator => None,
            })
            .collect();
        assert!(items[0].checked && !items[0].checkbox);
        assert!(!items[1].checked);
        assert!(items[2].checked && items[2].checkbox);
        assert!(!items[2].enabled, "the shown host cannot be unchecked");
        assert!(items[3].checked && items[3].checkbox && items[3].enabled);
        assert_eq!(items[3].action, Some(Command::ToggleHostFilter(hosts[1].canonical.clone())));

        let rows = super::host_filter_menu_rows(&hosts, &HostFilter::Online, &online);
        let items: Vec<_> = rows
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item(item) => Some(item),
                Entry::Separator => None,
            })
            .collect();
        assert!(!items[0].checked && items[1].checked);
        assert!(items[2].checked, "This Computer is online");
        assert!(!items[3].checked, "Build host is offline");
    }

    #[test]
    fn the_filter_label_names_a_host_choice_but_not_all_hosts() {
        let hosts = two_hosts();
        assert_eq!(super::host_filter_label(&HostFilter::All, &hosts), "Filter Tabs");
        assert_eq!(super::host_filter_label(&HostFilter::Online, &hosts), "Filter Tabs — Online Hosts");
        let only = HostFilter::Only(BTreeSet::from([hosts[0].canonical.clone()]));
        assert_eq!(super::host_filter_label(&only, &hosts), "Filter Tabs — This Computer");
        assert!(HostFilter::All.is_all());
        assert!(!only.is_all());
    }

    #[test]
    fn a_text_filter_keeps_the_headers_and_session_labels_of_its_matches() {
        let mut groups = sample_groups("build", "/run/local.sock");
        groups.retain(|group| !group.host.is_local);
        let mut rows = groups[0].rows(true);
        assert!(matches!(rows.next(), Some((_, None))), "the matching host keeps its header");
        let Some((_, Some(session))) = rows.next() else { panic!("a matching session") };
        assert_eq!(session.name, "session");
        assert!(rows.next().is_none(), "the host with no matching tab has no rows");
    }

    #[test]
    fn the_local_hosts_menu_makes_sessions_and_nothing_else() {
        let rows = super::host_menu_rows(&host("This Computer", "/run/local.sock", true), false, false);
        assert_eq!(rows.len(), 1, "This Computer has one row: {rows:?}");
        let Entry::Item(item) = &rows[0] else { panic!("a row") };
        assert_eq!(item.label, "New Local Session");
        assert_eq!(item.action, Some(Command::Host(HostVerb::NewSession, Some("/run/local.sock".into()))));
        assert!(item.enabled);
    }

    #[test]
    fn a_remote_hosts_menu_connects_edits_and_removes_it() {
        let labels = |disconnected| -> Vec<String> {
            super::host_menu_rows(&host("Build host", "/run/remote.sock", false), true, disconnected)
                .into_iter()
                .map(|e| match e {
                    Entry::Item(item) => item.label.to_string(),
                    Entry::Separator => "---".to_owned(),
                })
                .collect()
        };
        assert_eq!(labels(false), ["New Session on Host", "---", "Disconnect", "Edit Host", "Remove Host…"]);
        assert_eq!(labels(true), ["New Session on Host", "---", "Reconnect", "Edit Host", "Remove Host…"]);
        let rows = super::host_menu_rows(&host("Build host", "/run/remote.sock", false), true, false);
        let actions: Vec<Option<Command>> = rows
            .into_iter()
            .filter_map(|e| match e {
                Entry::Item(item) => Some(item.action),
                Entry::Separator => None,
            })
            .collect();
        assert_eq!(
            actions,
            [
                Some(Command::Host(HostVerb::NewSession, Some("/run/remote.sock".into()))),
                Some(Command::DisconnectHost("/run/remote.sock".into())),
                Some(Command::EditHost("/run/remote.sock".into())),
                Some(Command::Host(HostVerb::Remove, Some("/run/remote.sock".into()))),
            ]
        );
    }

    #[test]
    fn a_server_this_app_is_not_configured_with_has_no_edit_or_remove() {
        let rows = super::host_menu_rows(&host("Build host", "/run/remote.sock", false), false, false);
        for entry in &rows {
            let Entry::Item(item) = entry else { continue };
            let identity = matches!(item.action, Some(Command::EditHost(_)))
                || matches!(item.action, Some(Command::Host(HostVerb::Remove, _)));
            assert_eq!(item.enabled, !identity, "{} is {}", item.label, if identity { "disabled" } else { "enabled" });
        }
    }

    #[test]
    fn every_filter_menu_row_has_an_icon_that_is_bundled() {
        use gpui_kit::AssetSource;
        let hosts = two_hosts();
        for entry in super::host_filter_menu_rows(&hosts, &HostFilter::All, &online(&hosts)) {
            let Entry::Item(item) = entry else { continue };
            let icon = item.icon.unwrap_or_else(|| panic!("{} has no icon", item.label));
            assert!(crate::icons::AppIcons.load(&icon.path()).unwrap().is_some(), "{icon:?} is not bundled");
        }
    }

    #[test]
    fn every_host_menu_row_has_an_icon_that_is_bundled() {
        use gpui_kit::AssetSource;
        for host in [host("This Computer", "/run/local.sock", true), host("Build host", "/run/remote.sock", false)] {
            for entry in super::host_menu_rows(&host, true, false) {
                let Entry::Item(item) = entry else { continue };
                let icon = item.icon.unwrap_or_else(|| panic!("{} has no icon", item.label));
                assert!(crate::icons::AppIcons.load(&icon.path()).unwrap().is_some(), "{icon:?} is not bundled");
            }
        }
    }

    #[test]
    fn a_folded_host_shows_no_rows_until_a_filter_looks_inside_it() {
        let mut groups = sample_groups("", "/run/local.sock");
        let mut tree = groups.swap_remove(1).tree;
        super::fold_collapsed_host(&mut tree, true);
        assert!(tree.sessions.is_empty());
        assert!(tree.navigable.is_empty());

        let mut filtering = sample_groups("build", "/run/local.sock");
        let mut filtered = filtering.swap_remove(1).tree;
        super::fold_collapsed_host(&mut filtered, true);
        assert_eq!(filtered.navigable.len(), 1, "a filter reveals the matches in a folded host");

        let mut open = sample_groups("", "/run/local.sock");
        let mut unfolded = open.swap_remove(1).tree;
        super::fold_collapsed_host(&mut unfolded, false);
        assert_eq!(unfolded.navigable.len(), 1);
    }
}
