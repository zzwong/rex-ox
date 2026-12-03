use std::ops::Range;

use rex_core::program::status::{State, Status};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

const NAME_WIDTH: usize = 24;

pub(crate) struct Tab<'a> {
    pub id: &'a str,
    pub name: String,
    pub bell: bool,
    pub status: Status,
}

#[derive(Default)]
pub(crate) struct StatusTabs {
    pub session: String,
    pub session_end: u16,
    pub windows: Vec<StatusTab>,
}

pub(crate) struct StatusTab {
    pub id: String,
    pub span: Range<u16>,
    pub text: String,
    pub bell: bool,
    pub active: bool,
}

impl StatusTabs {
    pub fn layout<'a>(
        width: u16,
        host: Option<&str>,
        session: &str,
        tabs: impl Iterator<Item = Tab<'a>>,
        active: Option<&str>,
    ) -> Self {
        let width = usize::from(width);
        let mut tabs: Vec<_> = tabs
            .enumerate()
            .map(|(i, tab)| {
                let badge = badge(tab.status);
                let bell = if tab.bell { " !" } else { "" };
                let title = clip(&tab.name, NAME_WIDTH);
                let label = format!("{}:{title}", i + 1);
                let text = format!(" {label}{badge}{bell} ");
                (tab, label, text)
            })
            .collect();
        let active_index = tabs.iter().position(|(tab, _, _)| Some(tab.id) == active);
        if let Some(i) = active_index
            && columns(&tabs[i].2) > width
        {
            // The window number and title come first when only one tab will fit.
            tabs[i].2 = if width == 1 { tabs[i].1.chars().take(1).collect() } else { clip(&tabs[i].1, width) };
        }
        let active_width = active_index.map_or(0, |i| columns(&tabs[i].2));
        let available = width.saturating_sub(active_width);
        let session = if available > 2 {
            let label = clip(session, NAME_WIDTH);
            let label = match host {
                Some(host) => format!("{} / {label}", clip(host, NAME_WIDTH)),
                None => label,
            };
            format!(" {} ", clip(&label, available - 2))
        } else {
            String::new()
        };
        let mut x = columns(&session) as u16;
        let session_end = x;
        let mut remaining = available - usize::from(x);

        // If the whole strip doesn't fit, keep the active tab and its nearest
        // predecessors in their original order, then fill to the right.
        let mut start = active_index.unwrap_or(0);
        while start > 0 && columns(&tabs[start - 1].2) <= remaining {
            start -= 1;
            remaining -= columns(&tabs[start].2);
        }
        let mut windows = Vec::new();
        for (tab, _, text) in tabs.into_iter().skip(start) {
            let len = columns(&text);
            if len == 0 || usize::from(x) + len > width {
                break;
            }
            let end = x + len as u16;
            windows.push(StatusTab {
                id: tab.id.into(),
                span: x..end,
                text,
                bell: tab.bell,
                active: Some(tab.id) == active,
            });
            x = end;
        }
        Self { session, session_end, windows }
    }

    pub fn end(&self) -> u16 {
        self.windows.last().map_or(self.session_end, |tab| tab.span.end)
    }

    pub fn fits_notice(&self, width: u16, notice_width: usize) -> bool {
        usize::from(self.end()) + notice_width + 2 < usize::from(width)
    }
}

fn badge(status: Status) -> String {
    match (status.state, status.progress) {
        (State::Blocked, Some(p)) => format!(" [wait {p}%]"),
        (State::Blocked, None) => " [wait]".into(),
        (State::Error, _) => " [err]".into(),
        (State::Working, Some(p)) => format!(" [{p}%]"),
        (State::Working, None) => " [run]".into(),
        (State::Done, _) => " [done]".into(),
        (State::Idle, _) => String::new(),
    }
}

fn clip(text: &str, width: usize) -> String {
    let text = text.replace(char::is_control, " ");
    if columns(&text) <= width {
        return text;
    }
    let mut remaining = width;
    let mut clipped = String::new();
    for glyph in text.graphemes(true) {
        let len = glyph.width();
        if len >= remaining {
            break;
        }
        clipped.push_str(glyph);
        remaining -= len;
    }
    if width > 0 {
        clipped.push('…');
    }
    clipped
}

pub(crate) fn columns(text: &str) -> usize {
    text.graphemes(true).map(|glyph| glyph.width()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Cell, Frame};

    fn layout(width: u16) -> StatusTabs {
        StatusTabs::layout(
            width,
            None,
            "作業",
            [
                Tab {
                    id: "a",
                    name: "進捗".into(),
                    bell: true,
                    status: Status { state: State::Blocked, progress: Some(40) },
                },
                Tab { id: "b", name: "Cafe\u{301} 作業".into(), bell: false, status: Status::default() },
                Tab {
                    id: "c",
                    name: "logs".into(),
                    bell: false,
                    status: Status { state: State::Done, progress: None },
                },
            ]
            .into_iter(),
            Some("b"),
        )
    }

    #[test]
    fn unicode_tabs_and_bells_use_the_same_columns_for_paint_and_clicks() {
        let tabs = layout(70);
        let mut frame = Frame::new(70, 1);
        frame.put_clipped(0, 0, tabs.session_end, &tabs.session, &Cell::default());
        assert_eq!(tabs.session_end, 6);
        for tab in &tabs.windows {
            frame.put_clipped(tab.span.start, 0, tab.span.end - tab.span.start, &tab.text, &Cell::default());
        }
        assert_eq!(tabs.windows[0].text, " 1:進捗 [wait 40%] ! ");
        assert_eq!(tabs.windows[2].text, " 3:logs [done] ");
        let active = &tabs.windows[1];
        assert_eq!(tabs.windows[0].span.end, active.span.start);
        assert_eq!(frame.get(active.span.start + 1, 0).unwrap().text, "2");
        assert_eq!(frame.get(active.span.start + 6, 0).unwrap().text, "e\u{301}");
        assert_eq!(frame.get(active.span.end - 2, 0).unwrap().text, "");
    }

    #[test]
    fn the_active_window_fits_at_every_nonzero_width() {
        for width in 1..70 {
            let tabs = layout(width);
            assert!(tabs.end() <= width);
            assert_eq!(tabs.windows.iter().find(|tab| tab.active).unwrap().id, "b");
        }
        assert_eq!(layout(1).windows[0].text, "2");
        assert_eq!(layout(12).windows[0].text, "2:Cafe\u{301} 作業");
    }
}
