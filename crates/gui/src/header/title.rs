use std::borrow::Cow;

use gpui_kit::{FontWeight, Hsla, ShapedLine, Window, px};
use rex_core::hosts::pane;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{TITLE_SIZE, ui_run};

#[derive(Clone, Copy)]
pub(super) struct HeaderTitle<'a> {
    pub base: &'a str,
    pub host: Option<&'a str>,
}

impl<'a> HeaderTitle<'a> {
    pub(super) fn plain(base: &'a str) -> Self {
        Self { base, host: None }
    }

    pub(super) fn full(self) -> Cow<'a, str> {
        pane::title(self.base, self.host)
    }

    pub(super) fn shape(self, max: f32, ink: Hsla, window: &mut Window) -> Option<ShapedLine> {
        self.fit(
            |text| {
                let run = ui_run(&text, ink, FontWeight::MEDIUM);
                let line = window.text_system().shape_line(text.into(), px(TITLE_SIZE), &[run], None);
                (line.width.as_f32() <= max).then_some(line)
            },
            max,
        )
    }

    fn fit<T>(self, mut measure: impl FnMut(String) -> Option<T>, max: f32) -> Option<T> {
        if max <= 0.0 || (self.host.is_none() && (max < 12.0 || self.base.is_empty())) {
            return None;
        }
        if let Some(line) = measure(self.full().into_owned()) {
            return Some(line);
        }
        let Some(host) = self.host else {
            return ellipsized(self.base, |prefix| measure(format!("{prefix}…")));
        };
        let Some(host_only) = measure(host.to_owned()) else {
            return ellipsized(host, |prefix| measure(format!("{prefix}…"))).or_else(|| measure("…".into()));
        };
        ellipsized(self.base, |prefix| measure(pane::title(&format!("{prefix}…"), Some(host)).into_owned()))
            .or(Some(host_only))
    }
}

fn ellipsized<T>(text: &str, mut fit: impl FnMut(&str) -> Option<T>) -> Option<T> {
    // A visual glyph index may break a grapheme or point to a different logical prefix.
    let cuts: Vec<_> = text.grapheme_indices(true).skip(1).map(|(i, _)| i).collect();
    let mut best = None;
    let mut remaining = cuts.as_slice();
    while !remaining.is_empty() {
        let mid = remaining.len() / 2;
        let head = text[..remaining[mid]].trim_end();
        if let Some(line) = fit(head) {
            if !head.is_empty() {
                best = Some(line);
            }
            remaining = &remaining[mid + 1..];
        } else {
            remaining = &remaining[..mid];
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(title: HeaderTitle<'_>, max: usize) -> Option<String> {
        title.fit(|text| (text.graphemes(true).count() <= max).then_some(text), max as f32)
    }

    #[test]
    fn pane_host_header_keeps_the_label_before_the_base_title() {
        let title = HeaderTitle { base: "Long shell title", host: Some("Lab Beta") };
        assert_eq!(title.full(), "Long shell title · Lab Beta");
        for (width, expected) in [(15, "Lon… · Lab Beta"), (12, "Lab Beta"), (8, "Lab Beta"), (4, "Lab…"), (1, "…")]
        {
            assert_eq!(cells(title, width).as_deref(), Some(expected));
        }
        assert!(cells(title, 0).is_none());
    }

    #[test]
    fn pane_host_header_preserves_graphemes_and_omits_an_empty_base() {
        let title = HeaderTitle { base: "", host: Some("👨‍👩‍👧a\u{301}בג") };
        assert_eq!(title.full(), "👨‍👩‍👧a\u{301}בג");
        assert_eq!(cells(title, 3).as_deref(), Some("👨‍👩‍👧a\u{301}…"));
        assert_eq!(cells(title, 2).as_deref(), Some("👨‍👩‍👧…"));
        let title = HeaderTitle { base: "a\u{301} very long title", host: None };
        assert_eq!(cells(title, 12).as_deref(), Some("a\u{301} very long…"));
    }
}
