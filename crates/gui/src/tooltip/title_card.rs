use super::*;
use crate::header::UI_FONT;

const TEXT_SIZE: Pixels = px(12.0);
const MAX_WIDTH: Pixels = px(480.0);
const ELLIPSIS: &str = "…";

impl Card {
    pub(crate) fn pane_title(
        title: &str,
        details: [Option<&str>; 2],
        [ink, muted]: [Hsla; 2],
        stage: Size<Pixels>,
        window: &mut Window,
    ) -> Option<Self> {
        let width = (stage.width - px(2.0 * EDGE)).min(MAX_WIDTH) - 2 * CARD_PAD;
        if width <= px(0.0) {
            return None;
        }
        let height = stage.height - px(2.0 * EDGE) - 2 * WRAPPED_INSET;
        let rows = (height / WRAPPED_LINE) as usize;
        let details: Vec<_> = details.into_iter().flatten().collect();
        // A stage too short for everything loses the folder first, then the host.
        let details = &details[details.len().saturating_sub(rows.checked_sub(1)?)..];
        let system = window.text_system();
        let mut wrapper = system.line_wrapper(font(UI_FONT), TEXT_SIZE);
        let mut fit = |text: &str, ink, rows| {
            // Zero-width characters never fill a row, so fitting needs its own limit.
            let text: String = text.chars().take(4096).collect();
            let runs = [ui_run(&text, ink, FontWeight::NORMAL)];
            let (text, runs) =
                wrapper.truncate_wrapped_line(text.into(), width, rows, ELLIPSIS, &runs, TruncateFrom::End);
            system.shape_text(text, TEXT_SIZE, &runs, Some(width), Some(rows)).ok()
        };
        let mut lines: Vec<_> = fit(title, ink, rows - details.len())?.into_vec();
        for detail in details {
            lines.extend(fit(detail, muted, 1)?);
        }
        let w = lines.iter().map(|line| line.width()).max().unwrap_or_default() + 2 * CARD_PAD;
        let h = lines.iter().map(|line| line.size(WRAPPED_LINE).height).sum::<Pixels>() + 2 * WRAPPED_INSET;
        Some(Self { text: CardText::PaneTitle(lines), size: size(w, h) })
    }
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
            assert_eq!(lines.iter().map(|l| l.wrap_boundaries().len()).collect::<Vec<_>>(), [1, 0, 0]);
            assert_eq!(card.size.height, 4 * WRAPPED_LINE + 2 * WRAPPED_INSET);
            assert!(card.size.width <= stage.width - px(2. * EDGE));
            for (line, start) in lines.iter().zip(["W", "~/", "Lab "]) {
                assert!(line.text.starts_with(start) && line.text.ends_with(ELLIPSIS), "{}", line.text);
                assert!(line.width() <= card.size.width - 2 * CARD_PAD);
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
        let stage = size(px(800.), px(500.));
        let win = app.open_window(stage, |_, cx| cx.new(|_| Empty)).unwrap();
        win.update(&mut app, |_, w, _| {
            let title = "\u{200b}".repeat(10_000);
            let card = Card::pane_title(&title, [None; 2], [color(0); 2], stage, w).unwrap();
            let CardText::PaneTitle(lines) = card.text else { panic!("expected pane title rows") };
            assert_eq!(lines[0].text.chars().count(), 4096);
        })
        .unwrap();
    }
}
