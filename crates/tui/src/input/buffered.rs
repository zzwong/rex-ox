use std::{collections::VecDeque, io::Read, time::Instant};

/// Reads drained from the terminal by a paint, not yet seen by the parser.
#[derive(Default)]
pub(super) struct BufferedInput {
    bytes: VecDeque<u8>,
    arrivals: VecDeque<(usize, Instant)>,
}

impl BufferedInput {
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn push(&mut self, bytes: &[u8], at: Instant) {
        self.bytes.extend(bytes);
        self.arrivals.push_back((bytes.len(), at));
    }

    pub fn read(&mut self, buf: &mut [u8]) -> Option<(usize, Instant)> {
        let (len, at) = self.arrivals.front_mut()?;
        let limit = (*len).min(buf.len());
        let n = self.bytes.read(&mut buf[..limit]).expect("reading from memory");
        *len -= n;
        let at = *at;
        if *len == 0 {
            self.arrivals.pop_front();
        }
        Some((n, at))
    }
}
