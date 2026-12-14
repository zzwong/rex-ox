use std::collections::BTreeMap;

use gpui_kit::{prelude::*, *};

use super::{ScrollId, Section, SettingsWindow, search};
use crate::theme::{Theme, color};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PageOption {
    All,
    Section(Section),
}

impl PageOption {
    fn enabled(self, counts: Option<&BTreeMap<Section, usize>>) -> bool {
        match self {
            Self::All => counts.is_some(),
            Self::Section(section) => counts.is_none_or(|counts| counts.contains_key(&section)),
        }
    }

    fn section_index(section: Section) -> usize {
        Section::ALL.iter().position(|&item| item == section).expect("listed Settings section")
    }
}

pub(super) struct PageList {
    all: FocusHandle,
    sections: [FocusHandle; Section::ALL.len()],
    pub(super) scroll: ScrollHandle,
}

impl PageList {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            all: cx.focus_handle(),
            sections: std::array::from_fn(|_| cx.focus_handle()),
            scroll: ScrollHandle::new(),
        }
    }

    fn handle(&self, option: PageOption) -> &FocusHandle {
        match option {
            PageOption::All => &self.all,
            PageOption::Section(section) => &self.sections[PageOption::section_index(section)],
        }
    }

    pub(super) fn focused(&self, window: &Window) -> Option<PageOption> {
        if self.all.is_focused(window) {
            return Some(PageOption::All);
        }
        self.sections.iter().position(|handle| handle.is_focused(window)).map(|i| PageOption::Section(Section::ALL[i]))
    }

    pub(super) fn tab_stop(
        &self,
        selected: PageOption,
        counts: Option<&BTreeMap<Section, usize>>,
        window: &Window,
    ) -> PageOption {
        // Re-enter at the selected page or scope, not at an uncommitted arrow move.
        self.focused(window)
            .filter(|option| option.enabled(counts))
            .or_else(|| selected.enabled(counts).then_some(selected))
            .unwrap_or(PageOption::All)
    }

    pub(super) fn track(
        &self,
        row: Stateful<Div>,
        option: PageOption,
        tab_stop: PageOption,
        theme: &Theme,
    ) -> Stateful<Div> {
        let handle = self.handle(option).clone().tab_stop(option == tab_stop);
        navigation_focus_style(row.track_focus(&handle), theme)
    }

    pub(super) fn reveal(&self, option: PageOption, searching: bool) {
        let index = match option {
            PageOption::All => 0,
            PageOption::Section(section) => PageOption::section_index(section) + usize::from(searching),
        };
        self.scroll.scroll_to_item(index);
    }
}

pub(super) fn navigation_focus_style(el: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    let accent = color(theme.accent);
    el.focus_visible(move |s| {
        s.shadow(vec![BoxShadow {
            color: accent,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(2.0),
            inset: true,
        }])
    })
}

impl SettingsWindow {
    pub(super) fn move_page_focus(
        &mut self,
        from: PageOption,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !matches!(key, "up" | "down" | "home" | "end") {
            return false;
        }
        let searching = self.searching();
        let counts = searching
            .then(|| search::page_counts(&self.search_query, &self.data.shortcuts, self.download_default.is_some()));
        let options: Vec<_> = std::iter::once(PageOption::All)
            .chain(Section::ALL.map(PageOption::Section))
            .filter(|option| option.enabled(counts.as_ref()))
            .collect();
        let Some(current) = options.iter().position(|&option| option == from) else { return false };
        let last = options.len() - 1;
        let next = match key {
            "up" => current.saturating_sub(1),
            "down" => (current + 1).min(last),
            "home" => 0,
            _ => last,
        };
        let option = options[next];
        self.page_list.handle(option).focus(window, cx);
        self.page_list.reveal(option, searching);
        cx.notify();
        true
    }

    pub(super) fn choose_page_scope(&mut self, section: Option<Section>, cx: &mut Context<Self>) {
        // Choosing an already active scope widens the search again.
        self.search_filter = section.filter(|section| self.search_filter != Some(*section));
        self.search_selected = 0;
        self.detail_scroll(ScrollId::Search).set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }
}
