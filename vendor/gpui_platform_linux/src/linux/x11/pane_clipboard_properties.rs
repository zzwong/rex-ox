// Modified by the rex-ox project; see patches/README.md.

use std::cell::{Cell, RefCell};

use super::*;
use crate::property::{SplitMix64, check, seeds};

const SUITE: &str = "X11 property transfer";
const IMAGE: Atom = 90;
const INCR: Atom = 91;
const DATA: Atom = 92;
const LIMIT: usize = 16 * 1024 * 1024;
// The reader's payload contract permits one property page beside the result.
const PROPERTY_PAGE: usize = 64 * 1024;

#[derive(Clone, Copy, Debug)]
enum Chunk {
    Data(usize),
    Stall,
    OwnerChanged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Property { requested_type: Atom, offset: u32, words: u32, returned: usize },
    Delete,
    Wait,
    Grab,
    Capacity(usize),
    Held(usize),
}

struct Script<'a> {
    head: Cell<Option<(Atom, usize)>>,
    chunks: Cell<&'a [Chunk]>,
    reads: Cell<usize>,
    replace_on_read: Option<(usize, usize)>,
    log: RefCell<Vec<Event>>,
    owner: OwnerGuard,
}

impl<'a> Script<'a> {
    fn new(initial: (Atom, usize), chunks: &'a [Chunk]) -> Self {
        Self {
            head: Cell::new(Some(initial)),
            chunks: Cell::new(chunks),
            reads: Cell::new(0),
            replace_on_read: None,
            log: RefCell::default(),
            owner: OwnerGuard { routes: Arc::new(PaneReads::default()), generation: 0 },
        }
    }

    fn record(&self, event: Event) {
        let mut log = self.log.borrow_mut();
        assert!(log.len() < 4096, "{SUITE}: script made no progress");
        log.push(event);
    }

    fn run(&self, limit: usize) -> Result<usize> {
        let first = self.head(DATA, true)?;
        let (bytes, atom) = self.receive(first, DataType::Image(IMAGE), limit)?;
        assert_eq!(atom, IMAGE);
        assert!(bytes.iter().all(|&b| b == 37));
        Ok(bytes.len())
    }

    fn peak(&self) -> usize {
        self.log
            .borrow()
            .iter()
            .filter_map(|e| match e {
                Event::Held(n) => Some(*n),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }
}

impl PropertyTransfer for Script<'_> {
    fn data_atom(&self) -> Atom {
        DATA
    }
    fn incr_atom(&self) -> Atom {
        INCR
    }
    fn targets_atom(&self) -> Atom {
        u32::from(AtomEnum::ATOM)
    }
    fn is_text_atom(&self, _: Atom) -> bool {
        false
    }

    fn property(&self, property: Atom, requested_type: Atom, offset: u32, words: u32) -> Result<PropertyReply> {
        assert_eq!(property, DATA);
        self.owner.check()?;
        let reads = self.reads.get();
        self.reads.set(reads + 1);
        if let Some((at, new_len)) = self.replace_on_read
            && at == reads
        {
            self.head.set(Some((IMAGE, new_len)));
        }
        let (atom, value) = self.head.get().expect("read a deleted property");
        let total = if atom == INCR { 4 } else { value };
        let offset_bytes = offset as usize * 4;
        let remaining = total.checked_sub(offset_bytes).expect("property offset out of range");
        let got = if requested_type == atom || requested_type == u32::from(AtomEnum::ANY) {
            (words as usize * 4).min(remaining)
        } else {
            0
        };
        self.record(Event::Property { requested_type, offset, words, returned: got });
        // Generate the wire reply on demand; do not allocate the whole offer.
        let mut bytes = vec![0; PropertyReply::HEADER + got];
        bytes[1] = if atom == INCR { 32 } else { 8 };
        for (at, word) in
            [(8, atom), (12, (remaining - got) as u32), (16, if atom == INCR { (got / 4) as u32 } else { got as u32 })]
        {
            bytes[at..at + 4].copy_from_slice(&word.to_ne_bytes());
        }
        if atom == INCR && got != 0 {
            bytes[PropertyReply::HEADER..].copy_from_slice(&(value as u32).to_ne_bytes());
        } else {
            bytes[PropertyReply::HEADER..].fill(37);
        }
        PropertyReply::parse(bytes, words)
    }

    fn delete(&self, property: Atom) -> Result<()> {
        assert_eq!(property, DATA);
        self.record(Event::Delete);
        assert!(self.head.take().is_some());
        Ok(())
    }

    fn wait_for_chunk(&self, property: Atom) -> Result<()> {
        assert_eq!(property, DATA);
        assert!(self.head.get().is_none(), "must delete the previous property first");
        self.record(Event::Wait);
        let (chunk, tail) = self.chunks.get().split_first().expect("fixture exhausted before end of transfer");
        self.chunks.set(tail);
        match chunk {
            Chunk::Data(len) => self.head.set(Some((IMAGE, *len))),
            Chunk::Stall => return Err(Error::Read),
            Chunk::OwnerChanged => {
                self.owner.routes.generation.fetch_add(1, Ordering::AcqRel);
            }
        }
        self.owner.check()
    }

    fn with_tail_grab<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        self.record(Event::Grab);
        read()
    }

    fn record_held(&self, bytes: usize) {
        self.record(Event::Held(bytes));
    }
    fn record_capacity(&self, capacity: usize) {
        self.record(Event::Capacity(capacity));
    }
}

fn verify(seed: u64, limit: usize, script: &Script<'_>, expected: Result<usize>) -> Vec<Event> {
    let result = script.run(limit);
    let log = script.log.borrow();
    check(SUITE, seed, (limit, &*log), expected, result);
    let peak = script.peak();
    let maximum = limit + PROPERTY_PAGE;
    assert!(
        peak <= maximum,
        "{SUITE}, seed {seed}, limit {limit}, executed prefix: {log:?}\nexpected: at most {maximum} live bytes\nactual: {peak} live bytes"
    );
    let mut accepted = 0;
    let mut at = 0;
    for (i, event) in log.iter().enumerate() {
        match *event {
            Event::Property { requested_type: IMAGE, offset, words, returned } => {
                let budget = limit - accepted;
                let short_tail = budget < 3 && log[..i].iter().rev().take(2).any(|e| *e == Event::Grab);
                let allowed = (PROPERTY_PAGE / 4).min((budget + 1) / 4) as u32;
                check(SUITE, seed, (limit, &log[..=i]), true, words <= allowed || (short_tail && words == 1));
                check(SUITE, seed, (limit, &log[..=i]), true, returned <= budget + 1);
                check(SUITE, seed, (limit, &log[..=i]), at, offset as usize * 4);
                // Only an overflowing or replaced reply can go over budget; the receiver then stops.
                accepted += returned.min(budget);
                at += returned;
            }
            Event::Delete => at = 0,
            Event::Capacity(capacity) => check(SUITE, seed, (limit, &log[..=i]), 0, capacity),
            _ => {}
        }
    }
    log.clone()
}

#[test]
fn property_clipboard_x11() {
    for seed in seeds(64) {
        let mut rng = SplitMix64(seed);
        for limit in [0, (seed % 64) as usize, 64] {
            for len in [rng.index(limit + 1), limit, limit + 1, limit + 30] {
                let script = Script::new((IMAGE, len), &[]);
                verify(seed, limit, &script, if len <= limit { Ok(len) } else { Err(Error::TooLarge) });
            }
            let mut chunks = Vec::new();
            let mut left = limit;
            for _ in 0..16 {
                if left == 0 {
                    break;
                }
                let len = (1 + rng.index(9)).min(left);
                chunks.push(Chunk::Data(len));
                left -= len;
            }
            if left != 0 {
                chunks.push(Chunk::Data(left));
            }
            for (end, expected) in [
                (Chunk::Data(0), Ok(limit)),
                (Chunk::Data(1), Err(Error::TooLarge)),
                (Chunk::Stall, Err(Error::Read)),
                (Chunk::OwnerChanged, Err(Error::Changed)),
            ] {
                chunks.push(end);
                let baseline = verify(seed, limit, &Script::new((INCR, 0), &chunks), expected);
                let larger_hint = verify(seed, limit, &Script::new((INCR, limit), &chunks), expected);
                check(SUITE, seed, (limit, &chunks), baseline, larger_hint);
                chunks.pop();
            }
            // An INCR lower bound can reject, but is never used as a capacity hint.
            let refused = verify(seed, limit, &Script::new((INCR, limit + 1), &[]), Err(Error::TooLarge));
            check(SUITE, seed, limit, 1, refused.len());
        }
        // A property can change between its length probe and the first payload read.
        let limit = 1 + rng.index(2);
        let mut replaced = Script::new((IMAGE, limit), &[]);
        replaced.replace_on_read = Some((1, limit + 3));
        let log = verify(seed, limit, &replaced, Err(Error::TooLarge));
        check(
            SUITE,
            seed,
            limit,
            0,
            log.iter().filter(|e| matches!(e, Event::Property { returned, .. } if *returned != 0)).count(),
        );
        let mut replaced = Script::new((INCR, 0), &[Chunk::Data(5), Chunk::Data(0)]);
        replaced.replace_on_read = Some((2, 9));
        verify(seed, 5, &replaced, Err(Error::TooLarge));
    }
}

#[test]
fn clipboard_x11_real_limit() {
    for len in [LIMIT - 1, LIMIT, LIMIT + 1] {
        let expected = if len <= LIMIT { Ok(len) } else { Err(Error::TooLarge) };
        verify(0, LIMIT, &Script::new((IMAGE, len), &[]), expected);
        verify(0, LIMIT, &Script::new((INCR, 0), &[Chunk::Data(len), Chunk::Data(0)]), expected);
    }
    verify(0, LIMIT, &Script::new((INCR, 0), &[Chunk::Data(LIMIT), Chunk::Stall]), Err(Error::Read));
}

#[test]
fn property_clipboard_x11_retained_bound() {
    // Seed 0 can hold a two-byte reply while copying it into a two-byte result.
    for seed in seeds(64) {
        let limit = if seed == 0 { 2 } else { 2 + SplitMix64(seed).index(7) };
        verify(seed, limit, &Script::new((IMAGE, limit), &[]), Ok(limit));
    }
}
