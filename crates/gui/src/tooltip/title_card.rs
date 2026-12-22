use unicode_segmentation::UnicodeSegmentation as _;

use super::*;

const TEXT_SIZE: Pixels = px(12.0);
const MAX_WIDTH: Pixels = px(480.0);
const ELLIPSIS: &str = "…";

impl Card {
    pub(crate) fn pane_title(
        mut title: &str,
        details: [Option<&str>; 2],
        [ink, muted]: [Hsla; 2],
        stage: Size<Pixels>,
        window: &mut Window,
    ) -> Option<Self> {
        let width = (stage.width - px(2.0 * EDGE)).min(MAX_WIDTH) - 2 * CARD_PAD;
        let height = stage.height - px(2.0 * EDGE) - 2 * WRAPPED_INSET;
        let rows = (height / WRAPPED_LINE) as usize;
        let details: Vec<_> = details.into_iter().flatten().collect();
        // A stage too short for everything loses the folder first, then the host.
        let details = &details[details.len().saturating_sub(rows.checked_sub(1)?)..];
        let title_rows = rows - details.len();
        let fit = |text, ink| fit_line(text, width, ink, window);
        let mut lines = Vec::new();
        for row in 0..title_rows {
            let (line, end) = fit(title, ink)?;
            if end == title.len() {
                lines.push(line);
                break;
            }
            if row + 1 == title_rows || end == 0 {
                lines.push(ellipsize(&title[..end], width, ink, window)?);
                break;
            }
            let (line, end) = wrap_word(title, line, end, ink, window);
            lines.push(line);
            title = title[end..].trim_start();
        }
        for detail in details {
            let (line, end) = fit(detail, muted)?;
            lines.push(if end == detail.len() { line } else { ellipsize(&detail[..end], width, muted, window)? });
        }
        let w = lines.iter().map(|l| l.width).max().unwrap_or_default() + 2 * CARD_PAD;
        let h = WRAPPED_LINE * lines.len() as f32 + 2 * WRAPPED_INSET;
        Some(Self { text: CardText::PaneTitle(lines), size: size(w, h) })
    }
}

fn shape(text: &str, ink: Hsla, window: &Window) -> ShapedLine {
    let run = ui_run(text, ink, FontWeight::NORMAL);
    window.text_system().shape_line(text.into(), TEXT_SIZE, &[run], None)
}

fn fit_line(text: &str, width: Pixels, ink: Hsla, window: &Window) -> Option<(ShapedLine, usize)> {
    fit_prefix(text, width, |prefix| shape(prefix, ink, window))
}

fn ellipsize(text: &str, width: Pixels, ink: Hsla, window: &Window) -> Option<ShapedLine> {
    fit_prefix(text, width, |prefix| shape(&format!("{}{ELLIPSIS}", prefix.trim_end()), ink, window))
        .map(|(line, _)| line)
}

fn fit_prefix(text: &str, width: Pixels, mut shape: impl FnMut(&str) -> ShapedLine) -> Option<(ShapedLine, usize)> {
    // Probe one row at a time and cap even zero-width text before it reaches the shaper.
    const MAX_LINE_BYTES: usize = 1024;
    let ends = text.grapheme_indices(true).map(|(i, g)| i + g.len()).take_while(|&i| i <= MAX_LINE_BYTES);
    let mut cuts = vec![0];
    let mut best = shape("");
    if best.width > width {
        return None;
    }
    let mut ends = ends.peekable();
    let mut step = 8;
    loop {
        let low = cuts.len();
        cuts.extend(ends.by_ref().take(step));
        let end = *cuts.last().unwrap();
        let line = shape(&text[..end]);
        if line.width <= width {
            if ends.peek().is_none() {
                return Some((line, end));
            }
            best = line;
            step *= 2;
        } else {
            let mut end = cuts[low - 1];
            let mut candidates = &cuts[low..cuts.len() - 1];
            while !candidates.is_empty() {
                let mid = candidates.len() / 2;
                let cut = candidates[mid];
                let line = shape(&text[..cut]);
                if line.width <= width {
                    (best, end) = (line, cut);
                    candidates = &candidates[mid + 1..];
                } else {
                    candidates = &candidates[..mid];
                }
            }
            return Some((best, end));
        }
    }
}

fn wrap_word(title: &str, line: ShapedLine, end: usize, ink: Hsla, window: &Window) -> (ShapedLine, usize) {
    if !title[end..].starts_with(char::is_whitespace)
        && let Some((cut, _)) = title[..end].char_indices().rfind(|&(_, c)| c.is_whitespace())
        && cut > 0
    {
        let prefix = title[..cut].trim_end();
        let word_line = shape(prefix, ink, window);
        if word_line.width <= line.width {
            return (word_line, cut);
        }
    }
    (line, end)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[::core::prelude::v1::test]
    fn pane_title_card_layout_reserves_whole_rows_for_details() {
        let mut app = HeadlessAppContext::new(Arc::new(gpui_wgpu::CosmicTextSystem::new("IBM Plex Sans")));
        let stage = size(px(240.), px(96.));
        let win = app.open_window(stage, |_, cx| cx.new(|_| Empty)).unwrap();
        win.update(&mut app, |_, w, _| {
            let ink = color(0);
            let title = "W".repeat(1200);
            let folder = format!("~/{}", "folder".repeat(150));
            let host = format!("Lab {}", "Remote ".repeat(150));
            let card = Card::pane_title(&title, [Some(&folder), Some(&host)], [ink; 2], stage, w).unwrap();
            let CardText::PaneTitle(lines) = card.text else { panic!("expected pane title rows") };
            assert_eq!(lines.len(), 4);
            assert_eq!(card.size.height, 4 * WRAPPED_LINE + 2 * WRAPPED_INSET);
            assert!(card.size.width <= stage.width - px(2. * EDGE));
            assert!(lines[0].text.chars().all(|c| c == 'W'));
            for (line, start) in lines[1..].iter().zip(["W", "~/", "Lab "]) {
                assert!(line.text.starts_with(start) && line.text.ends_with(ELLIPSIS), "{}", line.text);
                assert!(line.width <= card.size.width - 2 * CARD_PAD);
            }
        })
        .unwrap();
    }

    #[::core::prelude::v1::test]
    fn pane_title_card_layout_drops_the_folder_then_the_host() {
        let mut app = HeadlessAppContext::new(Arc::new(gpui_wgpu::CosmicTextSystem::new("IBM Plex Sans")));
        let win = app.open_window(size(px(240.), px(96.)), |_, cx| cx.new(|_| Empty)).unwrap();
        win.update(&mut app, |_, w, _| {
            for (rows, expected) in
                [(3, &["Title", "~/project", "Lab Beta"][..]), (2, &["Title", "Lab Beta"]), (1, &["Title"]), (0, &[])]
            {
                let stage = size(px(240.), rows * WRAPPED_LINE + 2 * WRAPPED_INSET + px(2. * EDGE));
                let card = Card::pane_title("Title", [Some("~/project"), Some("Lab Beta")], [color(0); 2], stage, w);
                let lines = card.map_or(Vec::new(), |card| {
                    let CardText::PaneTitle(lines) = card.text else { panic!("expected pane title rows") };
                    lines.into_iter().map(|line| line.text.to_string()).collect()
                });
                assert_eq!(lines, expected, "{rows} rows");
            }
        })
        .unwrap();
    }

    #[::core::prelude::v1::test]
    fn pane_title_card_layout_only_shapes_a_bounded_prefix() {
        let mut app = HeadlessAppContext::new(Arc::new(gpui_wgpu::CosmicTextSystem::new("IBM Plex Sans")));
        let win = app.open_window(size(px(800.), px(500.)), |_, cx| cx.new(|_| Empty)).unwrap();
        win.update(&mut app, |_, w, _| {
            let title = "W".repeat(100_000);
            let mut longest = 0;
            let (_, end) = fit_prefix(&title, px(462.), |prefix| {
                longest = longest.max(prefix.len());
                shape(prefix, color(0), w)
            })
            .unwrap();
            assert!(end > 0 && longest <= 64, "shaped {longest} bytes to fit {end}");

            let invisible = "\u{200b}".repeat(10_000);
            let (_, end) = fit_prefix(&invisible, px(462.), |prefix| {
                assert!(prefix.len() <= 1024);
                shape(prefix, color(0), w)
            })
            .unwrap();
            assert!(end < invisible.len());
        })
        .unwrap();
    }
}
