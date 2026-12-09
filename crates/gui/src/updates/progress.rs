//! Progress records from the install helper's `--progress-fd` pipe.
//!
//! The record layout matches `PROGRESS` in `scripts/release_apply_update.py`:
//! a 4-byte magic, a little-endian `u32` phase, then `u64` bytes done and
//! `u64` bytes expected (0 when the server did not say). Records only change
//! what About shows and how long the GUI waits, so anything that does not
//! parse, or that would move progress backwards, is dropped.

use std::io::{self, PipeReader, PipeWriter, Read};

use rustix::fs::{OFlags, fcntl_setfl};

const RECORD: usize = 24;
const MAGIC: &[u8; 4] = b"RXP1";
/// `release_payload.MAX_ARCHIVE_BYTES`: the helper refuses a larger archive.
const MAX_BYTES: u64 = 257 * 1024 * 1024;
/// Bounds the work one poll does, even against a writer that never pauses.
const MAX_READS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Downloading,
    Verifying,
    Switching,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Progress {
    pub(crate) phase: Phase,
    pub(crate) done: u64,
    /// `None` when the download did not announce its size.
    pub(crate) total: Option<u64>,
}

impl Progress {
    fn parse(record: &[u8]) -> Option<Self> {
        let record: &[u8; RECORD] = record.try_into().ok()?;
        let (magic, rest) = record.split_at(4);
        if magic != MAGIC {
            return None;
        }
        let phase = match u32::from_le_bytes(rest[..4].try_into().ok()?) {
            1 => Phase::Downloading,
            2 => Phase::Verifying,
            3 => Phase::Switching,
            _ => return None,
        };
        let done = u64::from_le_bytes(rest[4..12].try_into().ok()?);
        let total = u64::from_le_bytes(rest[12..].try_into().ok()?);
        if done > MAX_BYTES || total > MAX_BYTES || (total != 0 && done > total) {
            return None;
        }
        Some(Self { phase, done, total: (total != 0).then_some(total) })
    }

    fn advances(&self, last: Option<&Self>) -> bool {
        last.is_none_or(|last| {
            self.phase > last.phase || (self.phase == last.phase && self.total == last.total && self.done > last.done)
        })
    }

    /// Whole megabytes downloaded and expected, while the size is known.
    pub(crate) fn download_megabytes(&self) -> Option<(u64, u64)> {
        let total = self.total.filter(|_| self.phase == Phase::Downloading)?;
        let megabytes = |bytes: u64| (bytes + 500_000) / 1_000_000;
        Some((megabytes(self.done), megabytes(total).max(1)))
    }
}

pub(super) struct Reader {
    pipe: PipeReader,
    carry: Vec<u8>,
    last: Option<Progress>,
}

impl Reader {
    /// The reader, and the write end to pass to the helper.
    pub(super) fn new() -> io::Result<(Self, PipeWriter)> {
        let (pipe, writer) = io::pipe()?;
        fcntl_setfl(&pipe, OFlags::NONBLOCK)?;
        Ok((Self { pipe, carry: Vec::with_capacity(RECORD), last: None }, writer))
    }

    /// The newest record that moved progress forward since the last call.
    pub(super) fn drain(&mut self) -> Option<Progress> {
        let mut newest = None;
        let mut buffer = [0; RECORD * 64];
        for _ in 0..MAX_READS {
            let start = self.carry.len();
            buffer[..start].copy_from_slice(&self.carry);
            let count = match self.pipe.read(&mut buffer[start..]) {
                Ok(0) | Err(_) => break,
                Ok(count) => count,
            };
            let filled = start + count;
            let whole = filled - filled % RECORD;
            for record in buffer[..whole].as_chunks::<RECORD>().0 {
                if let Some(progress) = Progress::parse(record).filter(|p| p.advances(self.last.as_ref())) {
                    self.last = Some(progress);
                    newest = Some(progress);
                }
            }
            self.carry.clear();
            self.carry.extend_from_slice(&buffer[whole..filled]);
        }
        newest
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn record(magic: &[u8; 4], phase: u32, done: u64, total: u64) -> Vec<u8> {
        [&magic[..], &phase.to_le_bytes(), &done.to_le_bytes(), &total.to_le_bytes()].concat()
    }

    fn pair() -> (Reader, PipeWriter) {
        Reader::new().unwrap()
    }

    #[test]
    fn parses_each_phase_and_an_unknown_size() {
        let parse = |phase, done, total| Progress::parse(&record(MAGIC, phase, done, total));
        assert_eq!(parse(1, 5, 10), Some(Progress { phase: Phase::Downloading, done: 5, total: Some(10) }));
        assert_eq!(parse(1, 7, 0), Some(Progress { phase: Phase::Downloading, done: 7, total: None }));
        assert_eq!(parse(2, 10, 10).map(|p| p.phase), Some(Phase::Verifying));
        assert_eq!(parse(3, 0, 0).map(|p| p.phase), Some(Phase::Switching));
        assert_eq!(parse(1, 2_600_000, 48_200_000).unwrap().download_megabytes(), Some((3, 48)));
        assert_eq!(parse(1, 0, 0).unwrap().download_megabytes(), None);
        assert_eq!(parse(2, 10, 10).unwrap().download_megabytes(), None);
    }

    #[test]
    fn hostile_records_are_ignored() {
        for bad in [
            record(b"RXP2", 1, 1, 2),
            record(MAGIC, 0, 1, 2),
            record(MAGIC, 4, 1, 2),
            record(MAGIC, u32::MAX, 1, 2),
            record(MAGIC, 1, 3, 2),
            record(MAGIC, 1, MAX_BYTES + 1, 0),
            record(MAGIC, 1, 1, MAX_BYTES + 1),
            record(MAGIC, 1, u64::MAX, u64::MAX),
        ] {
            assert_eq!(Progress::parse(&bad), None, "{bad:?}");
        }
        assert_eq!(Progress::parse(&record(MAGIC, 1, 1, 2)[..RECORD - 1]), None);
        assert_eq!(Progress::parse(&[record(MAGIC, 1, 1, 2), vec![0]].concat()), None);
    }

    #[test]
    fn reader_keeps_the_newest_forward_record_across_partial_reads() {
        let (mut reader, mut writer) = pair();
        assert_eq!(reader.drain(), None);
        let first = record(MAGIC, 1, 10, 100);
        writer.write_all(&first[..5]).unwrap();
        assert_eq!(reader.drain(), None);
        writer.write_all(&first[5..]).unwrap();
        assert_eq!(reader.drain(), Some(Progress { phase: Phase::Downloading, done: 10, total: Some(100) }));
        // Backwards, repeated, resized or garbage records never replace it.
        for bad in
            [record(MAGIC, 1, 9, 100), record(MAGIC, 1, 10, 100), record(MAGIC, 1, 50, 200), record(MAGIC, 9, 50, 100)]
        {
            writer.write_all(&bad).unwrap();
        }
        assert_eq!(reader.drain(), None);
        writer.write_all(&[record(MAGIC, 1, 60, 100), record(MAGIC, 2, 100, 100)].concat()).unwrap();
        assert_eq!(reader.drain().map(|p| (p.phase, p.done)), Some((Phase::Verifying, 100)));
        writer.write_all(&record(MAGIC, 1, 99, 100)).unwrap();
        assert_eq!(reader.drain(), None);
        drop(writer);
        assert_eq!(reader.drain(), None);
    }

    #[test]
    fn a_flood_of_garbage_is_bounded_and_never_blocks() {
        let (mut reader, mut writer) = pair();
        fcntl_setfl(&writer, OFlags::NONBLOCK).unwrap();
        let mut written = 0;
        while let Ok(count) = writer.write(&[0xa5; 4096]) {
            written += count;
        }
        let per_poll = RECORD * 64 * MAX_READS;
        for _ in 0..written.div_ceil(per_poll) {
            assert_eq!(reader.drain(), None);
        }
        assert_eq!(reader.carry.len(), written % RECORD);
        // Once the garbage ends on a record boundary, records are read again.
        let mut tail = vec![0; RECORD - reader.carry.len()];
        tail.extend(record(MAGIC, 3, 0, 0));
        writer.write_all(&tail).unwrap();
        assert_eq!(reader.drain().map(|p| p.phase), Some(Phase::Switching));
    }
}
