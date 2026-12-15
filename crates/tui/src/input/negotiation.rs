use super::*;

/// Negotiation intercepts completed replies. Everything else, including the
/// parser's unfinished frame, goes to the reader without being parsed again.
#[derive(Default)]
pub struct StartupInput {
    parser: Parser,
    events: Vec<Received>,
}

impl StartupInput {
    pub fn new(until: Instant) -> Self {
        Self { parser: Parser { negotiation_until: Some(until), ..Parser::default() }, events: Vec::new() }
    }

    pub fn push(&mut self, bytes: &[u8], at: Instant, intercept: impl FnMut(&[u8]) -> bool) {
        self.parser.push_at(bytes, at, InputTarget::default(), intercept, &mut self.events);
    }

    pub(super) fn has_input(&self) -> bool {
        !self.events.is_empty()
            || !self.parser.buf.is_empty()
            || self.parser.paste.is_some()
            || self.parser.discarding.is_some()
    }

    pub(crate) fn into_reader(self, workspace: u64, target: InputTarget) -> (Parser, Vec<Received>) {
        let Self { mut parser, mut events } = self;
        parser.workspace = workspace;
        for (_, generation, stamp) in &mut parser.stamps {
            *generation = workspace;
            *stamp = target;
        }
        if let Some(paste) = &mut parser.paste {
            paste.target = target;
        }
        for event in &mut events {
            event.workspace = workspace;
            event.target = target;
        }
        (parser, events)
    }
}

/// Give a possible paste marker or startup reply time to arrive. An
/// ordinary legacy key still uses the short gap if the next
/// read rules out framing (for example Alt+[ followed by `x`).
pub(super) const FRAME_IDLE: Duration = Duration::from_millis(150);

#[derive(PartialEq, Eq)]
pub(super) enum Frame {
    Pending,
    Complete,
    Other,
}

pub(super) fn frame(bytes: &[u8]) -> Frame {
    if !bytes.is_empty() && PASTE_START.starts_with(bytes) && bytes.len() < PASTE_START.len() {
        return Frame::Pending;
    }
    if !matches!(bytes, [0x1b, b'[' | b']' | b'P' | b'_' | b'^' | b'X', ..]) {
        return Frame::Other;
    }
    match step(bytes) {
        Step::PasteStart(_) => Frame::Complete,
        Step::Done(used, event) => {
            let bytes = &bytes[..used];
            if matches!(event, Some(Input::Osc(_) | Input::Attributes | Input::SchemeChanged))
                || (matches!(bytes, [0x1b, b'P' | b'_' | b'^' | b'X', ..])
                    && (bytes.ends_with(b"\x07") || bytes.ends_with(b"\x1b\\")))
                || (bytes.starts_with(b"\x1b[?") && matches!(bytes.last(), Some(b'u' | b'y')))
            {
                Frame::Complete
            } else {
                Frame::Other
            }
        }
        Step::Incomplete => {
            let possible = match bytes {
                [0x1b, b'[', b'?', params @ ..] => params.iter().all(|b| (0x20..=0x3f).contains(b)),
                [0x1b, b']', body @ ..] => body.first().is_none_or(u8::is_ascii_digit),
                [0x1b, b'P' | b'_' | b'^' | b'X', ..] => true,
                _ => false,
            };
            // At the size bound the parser commits to discarding the control,
            // so even an oversized reply must not fall back to typing keys.
            if !possible {
                Frame::Other
            } else if bytes.len() == MAX_CONTROL_BYTES {
                Frame::Complete
            } else {
                Frame::Pending
            }
        }
    }
}
