use std::{fmt, future::Future};

use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use super::{MAX_RECORDS, MIN_REVISION, Record, RecordContext};
use crate::control::{Control, is_method_missing};

const METHOD: &str = "com.superlogical.terminal.program_resume_records";
const MAX_COMMAND_ITEMS: usize = 64;
const MAX_ITEM_BYTES: usize = 16 * 1024;
const MAX_COMMAND_BYTES: usize = 64 * 1024;

/// Both ways of calling the method return arguments that do not belong in a
/// general-purpose request log.
pub fn is_details_request(method: &str, payload: &Value) -> bool {
    method == METHOD
        || method == "block.method" && matches!(payload["method"].as_str(), Some("program_resume_records" | METHOD))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    Assembled,
    Reported,
}

/// Only escaped arguments survive decoding. In particular, argv[0],
/// owner information and RPC errors are never part of this type.
pub struct Arguments {
    /// The index into `Details::records` this command belongs to.
    pub record: usize,
    pub kind: CommandKind,
    pub lines: Vec<String>,
}

impl fmt::Debug for Arguments {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Arguments([redacted])")
    }
}

/// The reply's command-free fields, in the server's order, and the arguments
/// of the records that have any.
#[derive(Debug)]
pub struct Details {
    pub records: Vec<Record>,
    pub arguments: Vec<Arguments>,
}

impl Details {
    pub(super) fn decode(wire: &Value, revision: u64) -> Option<Self> {
        let records = wire.get("records")?.as_array()?;
        if records.len() > MAX_RECORDS {
            return None;
        }
        let mut decoded = Vec::with_capacity(records.len());
        let mut arguments = Vec::new();
        let mut budget = Budget { items: MAX_COMMAND_ITEMS, bytes: MAX_COMMAND_BYTES };
        for (record, wire) in records.iter().enumerate() {
            decoded.push(Record::decode(wire, RecordContext::Reply(revision))?);
            let assembled = (CommandKind::Assembled, wire.get("command")?);
            let reported = wire.get("reported_command").map(|value| (CommandKind::Reported, value));
            for (kind, command) in std::iter::once(assembled).chain(reported) {
                let lines = budget.decode_command(command)?;
                if !lines.is_empty() {
                    arguments.push(Arguments { record, kind, lines });
                }
            }
        }
        Some(Self { records: decoded, arguments })
    }
}

struct Budget {
    items: usize,
    bytes: usize,
}

impl Budget {
    fn decode_command(&mut self, command: &Value) -> Option<Vec<String>> {
        let command = command.as_array()?;
        self.items = self.items.checked_sub(command.len())?;
        let (executable, args) = command.split_first()?;
        if self.take(executable)?.is_empty() {
            return None;
        }
        args.iter().map(|arg| self.take(arg).map(escape_argument)).collect()
    }

    fn take<'a>(&mut self, item: &'a Value) -> Option<&'a str> {
        let item = item.as_str()?;
        self.bytes = self.bytes.checked_sub(item.len())?;
        (item.len() <= MAX_ITEM_BYTES).then_some(item)
    }
}

impl Control {
    /// Returns true once the server has reported that the details method is missing.
    pub fn program_resume_details_refused(&self, connection: u64) -> bool {
        self.program_resume().details_refused(connection)
    }

    /// Starts one deliberate, connection-pinned lookup. There is no lookup on
    /// older revisions, and no retry. Errors may include server-supplied text;
    /// do not let it or the raw result reach the caller's diagnostics.
    pub fn request_program_resume(
        &self,
        connection: u64,
        session: &str,
        block: &str,
    ) -> Option<impl Future<Output = Option<Details>> + Send + use<>> {
        let revision = self.connection_info()?.revision;
        if revision < MIN_REVISION || self.connection() != connection || self.program_resume_details_refused(connection)
        {
            return None;
        }
        let deadline = Instant::now() + self.deadline(METHOD);
        let response = self.request_on_connection(
            connection,
            METHOD,
            json!({
                "session_id": session, "block_id": block, "args": {}
            }),
        );
        let model = self.program_resume().clone();
        Some(async move {
            let result = timeout_at(deadline, response).await.ok()?;
            // A ready response can win a timeout poll after the deadline.
            if Instant::now() >= deadline {
                return None;
            }
            // Other refusals can apply to just this pane, not the whole connection.
            if result.as_ref().is_err_and(is_method_missing) {
                model.refuse_details(connection);
            }
            Details::decode(&result.ok()?, revision)
        })
    }
}

fn escape_argument(arg: &str) -> String {
    use std::fmt::Write;

    let mut escaped = String::with_capacity(arg.len());
    for c in arg.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\x00'..='\x1f' | '\x7f' => {
                let _ = write!(escaped, "\\x{:02x}", u32::from(c));
            }
            // `escape_debug` spells quotes out for Rust source; an argument is
            // shown as text, where they draw themselves.
            '"' | '\'' => escaped.push(c),
            c if !draws_a_glyph(c) => {
                let _ = write!(escaped, "\\u{{{:04x}}}", u32::from(c));
            }
            c => escaped.push(c),
        }
    }
    escaped
}

/// Whether `c` draws a glyph of its own, rather than reordering, hiding or
/// standing in for other text, or drawing nothing at all: the format (Cf),
/// surrogate (Cs), private use (Co) and unassigned (Cn) categories, line and
/// paragraph separators (Zl, Zp), separators other than the plain space, and
/// the combining marks variation selectors are. A private-use code point can
/// draw another character's glyph, and an unassigned one can draw a fallback
/// box, so an argument only shows text that reads the way it is stored.
///
/// `char::escape_debug` writes a character out as itself exactly for the code
/// points the compiler's Unicode tables call printable, which are those
/// categories, so this needs no table of its own.
fn draws_a_glyph(c: char) -> bool {
    let mut escaped = c.escape_debug();
    escaped.next() == Some(c) && escaped.next().is_none()
}

#[cfg(test)]
mod tests;
