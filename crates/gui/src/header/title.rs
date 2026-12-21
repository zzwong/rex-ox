use std::borrow::Cow;

use gpui_kit::{
    Div, FontWeight, Hsla, Pixels, ShapedLine, SharedString, TextAlign, TextRun, Window, canvas, div, prelude::*, px,
};
use rex_core::hosts::pane;
use unicode_segmentation::UnicodeSegmentation as _;

use super::{TITLE_SIZE, ui_run};

#[derive(Clone, Copy)]
pub(crate) struct HeaderTitle<'a> {
    pub base: &'a str,
    pub host: Option<&'a str>,
}

impl<'a> HeaderTitle<'a> {
    pub(super) fn plain(base: &'a str) -> Self {
        Self { base, host: None }
    }

    pub(crate) fn full(self) -> Cow<'a, str> {
        pane::title(self.base, self.host)
    }

    pub(super) fn shape(self, max: f32, [ink, muted]: [Hsla; 2], window: &mut Window) -> Option<ShapedLine> {
        self.shape_with_style(px(max), px(TITLE_SIZE), ui_run("", ink, FontWeight::MEDIUM), muted, "", window)
    }

    pub(crate) fn shape_with_style(
        self,
        max: Pixels,
        size: Pixels,
        style: TextRun,
        muted: Hsla,
        trailing: &str,
        window: &mut Window,
    ) -> Option<ShapedLine> {
        let shape = |base: &str, suffix: &str, tail: &str, window: &mut Window| {
            let text = format!("{base}{suffix}{tail}");
            let runs = [(base, style.color), (suffix, muted), (tail, style.color)]
                .into_iter()
                .filter(|(part, _)| !part.is_empty())
                .map(|(part, color)| TextRun { len: part.len(), color, ..style.clone() })
                .collect::<Vec<_>>();
            let line = window.text_system().shape_line(text.into(), size, &runs, None);
            (line.width <= max).then_some(line)
        };
        if !trailing.is_empty() && max > px(0.0) {
            let (base, suffix) = self.parts();
            if let Some(line) = shape(base, &suffix, trailing, window) {
                return Some(line);
            }
        }
        self.fit(|base, suffix| shape(base, suffix, "", window), max.as_f32())
    }

    pub(crate) fn host_label(base: SharedString, host: SharedString, height: Pixels, muted: Hsla) -> Div {
        let full: SharedString = HeaderTitle { base: &base, host: Some(&host) }.full().into_owned().into();
        div()
            .relative()
            .h(height)
            .min_w_0()
            .overflow_hidden()
            // Let the text size the slot before shaping it to the width that fits.
            .child(div().invisible().whitespace_nowrap().child(full))
            .child(
                canvas(
                    move |bounds, window, _| {
                        let style = window.text_style();
                        HeaderTitle { base: &base, host: Some(&host) }.shape_with_style(
                            bounds.size.width,
                            style.font_size.to_pixels(window.rem_size()),
                            style.to_run(0),
                            muted,
                            "",
                            window,
                        )
                    },
                    |bounds, line, window, cx| {
                        if let Some(line) = line {
                            let _ = line.paint(bounds.origin, bounds.size.height, TextAlign::Left, None, window, cx);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }

    fn parts(self) -> (&'a str, Cow<'a, str>) {
        let suffix = match self.host {
            None => Cow::Borrowed(""),
            Some(host) if self.base.is_empty() => Cow::Borrowed(host),
            Some(host) => Cow::Owned(format!(" · {host}")),
        };
        (self.base, suffix)
    }

    fn fit<T>(self, mut measure: impl FnMut(&str, &str) -> Option<T>, max: f32) -> Option<T> {
        if max <= 0.0 || (self.host.is_none() && (max < 12.0 || self.base.is_empty())) {
            return None;
        }
        let (base, suffix) = self.parts();
        if let Some(line) = measure(base, &suffix) {
            return Some(line);
        }
        let Some(host) = self.host else {
            return ellipsized(base, |prefix| measure(&format!("{prefix}…"), ""));
        };
        if let Some(host_only) = measure("", suffix.trim_start()) {
            return ellipsized(base, |prefix| measure(&format!("{prefix}…"), &suffix)).or(Some(host_only));
        }
        let marker = if base.is_empty() { "" } else { "· " };
        let first = host.graphemes(true).next().unwrap_or_default();
        // The narrowest header still needs some sign that the pane is remote.
        ellipsized(host, |prefix| measure("", &format!("{marker}{prefix}…")))
            .or_else(|| measure("", &format!("{marker}{first}")))
            .or_else(|| measure("", &format!("{first}…")))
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
    use unicode_segmentation::UnicodeSegmentation as _;

    use super::HeaderTitle;

    fn cells(title: HeaderTitle<'_>, max: usize) -> Option<String> {
        title.fit(
            |base, suffix| {
                let text = format!("{base}{suffix}");
                (text.graphemes(true).count() <= max).then_some(text)
            },
            max as f32,
        )
    }

    #[test]
    fn pane_host_header_keeps_the_label_before_the_base_title() {
        let title = HeaderTitle { base: "Long shell title", host: Some("Lab Beta") };
        assert_eq!(title.full(), "Long shell title · Lab Beta");
        for (width, expected) in [
            (15, "Lon… · Lab Beta"),
            (12, "· Lab Beta"),
            (10, "· Lab Beta"),
            (8, "· Lab B…"),
            (4, "· L…"),
            (3, "· L"),
            (2, "L…"),
        ] {
            assert_eq!(cells(title, width).as_deref(), Some(expected));
        }
        assert!(cells(title, 1).is_none());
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
