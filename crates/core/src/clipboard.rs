//! OSC 52 clipboard writes reported by Rex.

use serde_json::{Value, json};

const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub enum Write<'a> {
    Inline(&'a str),
    Read(Read),
}

impl<'a> Write<'a> {
    pub fn parse(fields: &'a Value) -> Option<Self> {
        let declared = fields.get("bytes");
        let bytes = declared.and_then(Value::as_u64);
        match fields.get("text") {
            Some(text) => {
                let text = text.as_str()?;
                let len = text.len() as u64;
                if len > MAX_BYTES || (declared.is_some() && bytes != Some(len)) {
                    return None;
                }
                Some(Self::Inline(text))
            }
            None => {
                let bytes = bytes.filter(|&bytes| (1..=MAX_BYTES).contains(&bytes))? as usize;
                Some(Self::Read(Read { id: fields["id"].as_u64()?, bytes, text: String::new() }))
            }
        }
    }
}

pub struct Read {
    id: u64,
    bytes: usize,
    text: String,
}

pub enum Chunk {
    More(Read),
    Complete(String),
}

impl Read {
    pub fn request(&self, session: &str, block: &str) -> Value {
        json!({
            "session_id": session, "block_id": block, "method": "clipboard_read",
            "args": {"id": self.id, "offset": self.text.len()}
        })
    }

    /// Reaching the declared size and reaching EOF must agree. Consume the
    /// reader so a failed reply cannot leave usable partial text behind.
    pub fn append(mut self, reply: &Value) -> Option<Chunk> {
        let part = reply["data"].as_str()?;
        let eof = reply["eof"].as_bool()?;
        let end = self.text.len().checked_add(part.len())?;
        if part.is_empty() || end > self.bytes || eof != (end == self.bytes) {
            return None;
        }
        self.text.push_str(part);
        Some(if eof { Chunk::Complete(self.text) } else { Chunk::More(self) })
    }
}
