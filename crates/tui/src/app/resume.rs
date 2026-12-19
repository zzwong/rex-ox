//! The Program Resume overlay: opens it, checks it is still current and draws it.

use super::*;

pub(super) struct ResumeView {
    pub(super) id: u64,
    pub(super) connection: u64,
    pub(super) session: String,
    pub(super) block: String,
    pub(super) inspection: Option<Inspection>,
    pub(super) lines: Vec<String>,
    pub(super) scroll: usize,
}

impl App {
    pub(super) fn open_resume(&mut self, context: CommandContext) {
        let Some(connection) = context.connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c))
        else {
            self.connection_changed();
            return;
        };
        let Some(block) = self.focused_block() else { return };
        self.resume_id = self.resume_id.wrapping_add(1);
        let id = self.resume_id;
        let session = self.attachment.session().to_owned();
        let model = self.attachment.control().program_resume();
        let unsupported = matches!(model.state(&session, &block), State::Unsupported);
        let inspection = (!unsupported).then(|| model.inspect(&session, &block));
        let mut lines =
            vec![if unsupported { "Program Resume is unavailable on this server" } else { "Loading…" }.into()];
        if !unsupported {
            if let Some(reply) = self.attachment.control().request_program_resume(connection, &session, &block) {
                let tx = self.msg_tx.clone();
                tokio::spawn(async move {
                    let records = reply.await.map(|details| details.records);
                    let _ = tx.send(AppMsg::Resume { id, records });
                });
            } else {
                lines = vec!["Program Resume details are unavailable".into()];
            }
        }
        self.show_overlay(Overlay::Resume(ResumeView { id, connection, session, block, inspection, lines, scroll: 0 }));
    }

    pub(super) fn check_resume(&mut self) {
        let invalid = match &self.overlay {
            Some(Overlay::Resume(r)) => {
                !self.accepts(r.connection)
                    || self.attachment.session() != r.session
                    || self.focused_block().as_deref() != Some(&r.block)
                    || r.inspection.as_ref().is_some_and(|i| !i.is_current())
            }
            _ => false,
        };
        if invalid {
            self.overlay = None;
            self.status = Some("Program Resume view expired; open it again".into());
            self.dirty = true;
        }
    }
}

pub(super) fn resume_lines(records: &[Record]) -> Vec<String> {
    if records.is_empty() {
        return vec!["No saved program records".into()];
    }
    let mut lines = Vec::new();
    for record in records {
        lines.push(record.program.as_deref().unwrap_or("Unnamed program").into());
        let source = match record.source {
            Source::Detected => "Detected",
            Source::Reported => "Reported",
            Source::NotSupplied => "Source not supplied",
            Source::Other => "Source unavailable",
        };
        let chosen = if record.chosen { " · Chosen" } else { "" };
        let trust = if record.trusted { "Trusted" } else { "Not trusted" };
        let reason = if record.trusted {
            ""
        } else {
            match record.refusal {
                Some(Refusal::ExtraArgument) => " — Extra argument",
                Some(Refusal::WordExcepted) => " — Excluded word",
                Some(Refusal::FlagsDiffer) => " — Flags differ",
                Some(Refusal::FlagNotListed) => " — Flag not listed",
                Some(Refusal::NoRule) => " — No rule",
                Some(Refusal::Wrapped) => " — Wrapped command",
                Some(Refusal::ProgramDiffers) => " — Program differs",
                Some(Refusal::FlagValue) => " — Flag value differs",
                Some(Refusal::DirNotAllowed) => " — Folder not allowed",
                Some(Refusal::LaunchUnreadable) => " — Launch command unavailable",
                Some(Refusal::ConfigIncomplete) => " — Rule is incomplete",
                None | Some(Refusal::Other) => " — Reason unavailable",
            }
        };
        lines.push(format!("  {source}{chosen} · {trust}{reason}"));
        if let Some(time) = &record.reported_at {
            lines.push(format!("  Recorded: {time}"));
        }
        lines.push(String::new());
    }
    lines
}

pub(super) fn resume_wrapped_lines(lines: &[String], width: u16) -> Vec<String> {
    lines.iter().flat_map(|line| script_questions::wrapped(line, width, usize::MAX)).collect()
}

fn resume_rect(area: Rect) -> Option<Rect> {
    let w = area.w.min(78);
    let h = area.h.min(18);
    (w >= 10 && h >= 3).then_some(Rect { x: area.x + (area.w - w) / 2, y: area.y + (area.h - h) / 3, w, h })
}

impl ResumeView {
    pub(super) fn scroll_limit(&self, area: Rect) -> Option<usize> {
        let r = resume_rect(area)?;
        Some(resume_wrapped_lines(&self.lines, r.w - 2).len().saturating_sub(usize::from(r.h - 2)))
    }
}

pub(super) fn draw_resume(f: &mut Frame, area: Rect, view: &ResumeView, awaiting_view: bool) {
    let Some(r @ Rect { w, h, .. }) = resume_rect(area) else { return };
    let bg = Color::Rgb { r: 0x20, g: 0x20, b: 0x28 };
    ui::fill(f, r, bg);
    ui::draw_box(f, r, "", &Cell { text: String::new(), fg: Color::Cyan, bg, ..Cell::default() });
    f.put_clipped(
        r.x + 2,
        r.y,
        w - 4,
        " Program Resume ",
        &Cell { fg: Color::Cyan, bg, attrs: frame::BOLD, ..Cell::default() },
    );
    let body = Cell { fg: Color::White, bg, ..Cell::default() };
    if awaiting_view {
        f.put_clipped(r.x + 1, r.y + 1, w - 2, "Waiting for updated pane…", &body);
    } else {
        let lines = resume_wrapped_lines(&view.lines, w - 2);
        for (i, line) in lines.iter().skip(view.scroll).take(usize::from(h - 2)).enumerate() {
            f.put_clipped(r.x + 1, r.y + 1 + i as u16, w - 2, line, &body);
        }
    }
    f.put_clipped(
        r.x + 2,
        r.y + h - 1,
        w - 4,
        " ↑/↓ scroll · esc close ",
        &Cell { fg: Color::Grey, bg, ..Cell::default() },
    );
}
