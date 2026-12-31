//! The part of tar a filesystem block transfer uses: ustar headers, PAX
//! records for long paths, and regular files and directories. Nested
//! symbolic links count as entries but are never unpacked.
//!
//! The reader takes the archive in whatever pieces the stream delivers and
//! checks every member as its header arrives, so a hostile archive stops at
//! the first bad header instead of after it has been written out.

use std::collections::HashSet;

use anyhow::Result;

use super::{BadArchive, Counts, Limits, OverLimit};

pub const BLOCK: usize = 512;
/// The two zero blocks that end an archive.
pub const END: [u8; 2 * BLOCK] = [0; 2 * BLOCK];
/// The largest PAX or GNU long-name record taken. A path longer than this
/// can't be created on Linux anyway.
const MAX_EXTENSION: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

/// An archive member to write. `path` is relative to where the archive is
/// unpacked, with `/` between components and no trailing slash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    /// Permission bits only; anything above 0o777 is dropped.
    pub mode: u32,
    pub mtime: u64,
}

/// Bytes after `size` content bytes that fill out the last block.
pub fn padding(size: u64) -> u64 {
    (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64
}

/// The header bytes for `member`, including a PAX header when its path
/// doesn't fit in the 100-byte name field.
pub fn header(member: &Member) -> Vec<u8> {
    let mut name = member.path.clone().into_bytes();
    if member.kind == Kind::Dir {
        name.push(b'/');
    }
    let typeflag = match member.kind {
        Kind::File => b'0',
        Kind::Dir => b'5',
    };
    let size = if member.kind == Kind::File { member.size } else { 0 };
    let mut out = Vec::with_capacity(BLOCK);
    if name.len() > 100 {
        let record = pax_record("path", &name);
        let mut short: Vec<u8> = b"././@PaxHeader".to_vec();
        short.truncate(100);
        out.extend(ustar(&short, b'x', record.len() as u64, 0o644, 0));
        out.extend(&record);
        out.resize(out.len() + padding(record.len() as u64) as usize, 0);
        // Readers that understand PAX ignore this name; the rest see a
        // truncated but harmless one.
        name.truncate(100);
    }
    out.extend(ustar(&name, typeflag, size, member.mode & 0o777, member.mtime));
    out
}

/// The exact archive length for `members`, end blocks included.
pub fn archive_len(members: &[Member]) -> u64 {
    members
        .iter()
        .map(|m| {
            let content = if m.kind == Kind::File { m.size + padding(m.size) } else { 0 };
            header(m).len() as u64 + content
        })
        .sum::<u64>()
        + END.len() as u64
}

fn ustar(name: &[u8], typeflag: u8, size: u64, mode: u32, mtime: u64) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    h[..name.len()].copy_from_slice(name);
    octal(&mut h[100..108], u64::from(mode));
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], size);
    // An mtime past what 11 octal digits hold (year 4147) is clamped.
    octal(&mut h[136..148], mtime.min(0o77777777777));
    h[156] = typeflag;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].fill(b' ');
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    h
}

fn octal(field: &mut [u8], value: u64) {
    let digits = field.len() - 1;
    field[..digits].copy_from_slice(format!("{value:0digits$o}").as_bytes());
    field[digits] = 0;
}

/// One `LEN key=value\n` record, where LEN counts the whole record.
fn pax_record(key: &str, value: &[u8]) -> Vec<u8> {
    let rest = key.len() + value.len() + 3;
    let mut len = rest + 1;
    while len != rest + len.to_string().len() {
        len = rest + len.to_string().len();
    }
    let mut r = format!("{len} {key}=").into_bytes();
    r.extend_from_slice(value);
    r.push(b'\n');
    r
}

/// Where the reader writes what it has checked. Paths are relative and
/// already validated: no empty, `.` or `..` components, parents first.
pub trait Sink {
    fn dir(&mut self, path: &[u8]) -> Result<()>;
    fn file(&mut self, path: &[u8], size: u64) -> Result<()>;
    fn data(&mut self, bytes: &[u8]) -> Result<()>;
    fn end_file(&mut self) -> Result<()>;
}

enum State {
    Header,
    /// A PAX (`global`) or GNU long-name extension's body.
    Extension {
        kind: u8,
        left: u64,
        data: Vec<u8>,
    },
    Content {
        left: u64,
        pad: u64,
    },
    Padding {
        left: u64,
    },
    /// One zero block seen; the next must be zero too.
    Ending,
    Ended,
}

/// Checks an archive against what the sender declared and the limits while
/// it streams in.
pub struct Reader {
    declared: Counts,
    limits: Limits,
    state: State,
    block: Vec<u8>,
    long_path: Option<Vec<u8>>,
    long_size: Option<u64>,
    seen: HashSet<Vec<u8>>,
    dirs: HashSet<Vec<u8>>,
    counts: Counts,
    skipped_links: u64,
    /// File content handed to the sink so far. `counts.size` runs ahead of
    /// it: a file's whole size is counted, and checked, at its header.
    content: u64,
    tar_bytes: u64,
}

fn bad(why: impl Into<String>) -> anyhow::Error {
    BadArchive(why.into()).into()
}

fn shown(path: &[u8]) -> String {
    String::from_utf8_lossy(path).into_owned()
}

impl Reader {
    pub fn new(declared: Counts, limits: Limits) -> Self {
        Self {
            declared,
            limits,
            state: State::Header,
            block: Vec::with_capacity(BLOCK),
            long_path: None,
            long_size: None,
            seen: HashSet::new(),
            dirs: HashSet::new(),
            counts: Counts::default(),
            skipped_links: 0,
            content: 0,
            tar_bytes: 0,
        }
    }

    /// What has been checked so far.
    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub(super) fn archive_bytes(&self) -> u64 {
        self.tar_bytes
    }

    pub fn skipped_links(&self) -> u64 {
        self.skipped_links
    }

    /// How many bytes of file content have arrived, for showing progress.
    pub fn content(&self) -> u64 {
        self.content
    }

    pub fn push(&mut self, mut chunk: &[u8], sink: &mut impl Sink) -> Result<()> {
        self.tar_bytes += chunk.len() as u64;
        if self.tar_bytes > self.limits.tar {
            return Err(OverLimit::tar(self.limits.tar, self.tar_bytes).into());
        }
        while !chunk.is_empty() {
            match &mut self.state {
                State::Content { left, pad } => {
                    let n = (*left).min(chunk.len() as u64) as usize;
                    sink.data(&chunk[..n])?;
                    self.content += n as u64;
                    *left -= n as u64;
                    chunk = &chunk[n..];
                    if *left == 0 {
                        let pad = *pad;
                        sink.end_file()?;
                        self.state = if pad == 0 { State::Header } else { State::Padding { left: pad } };
                    }
                }
                State::Padding { left } => {
                    let n = (*left).min(chunk.len() as u64) as usize;
                    *left -= n as u64;
                    chunk = &chunk[n..];
                    if *left == 0 {
                        self.state = State::Header;
                    }
                }
                State::Extension { left, data, .. } => {
                    let n = (*left).min(chunk.len() as u64) as usize;
                    data.extend_from_slice(&chunk[..n]);
                    *left -= n as u64;
                    chunk = &chunk[n..];
                    if *left == 0 {
                        let State::Extension { kind, data, .. } = std::mem::replace(&mut self.state, State::Header)
                        else {
                            unreachable!()
                        };
                        let pad = padding(data.len() as u64);
                        self.extension(kind, &data)?;
                        self.state = if pad == 0 { State::Header } else { State::Padding { left: pad } };
                    }
                }
                State::Ended => {
                    // Writers may pad the archive to a record size with zeros.
                    if chunk.iter().any(|&b| b != 0) {
                        return Err(bad("data follows the end of the archive"));
                    }
                    return Ok(());
                }
                State::Header | State::Ending => {
                    let n = (BLOCK - self.block.len()).min(chunk.len());
                    self.block.extend_from_slice(&chunk[..n]);
                    chunk = &chunk[n..];
                    if self.block.len() == BLOCK {
                        let block = std::mem::take(&mut self.block);
                        self.header(&block, sink)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Browser refs declare one root but no entry count or directory size.
    pub(super) fn finish_drag(&self, name: &str, file_size: Option<u64>) -> Result<Counts> {
        self.check_end()?;
        if self.counts.roots != 1
            || !self.seen.contains(name.as_bytes())
            || self.dirs.contains(name.as_bytes()) != file_size.is_none()
            || file_size.is_some_and(|size| size != self.counts.size)
            || self.skipped_links != 0
        {
            return Err(bad("the archive doesn't match the dragged file or folder"));
        }
        Ok(self.counts)
    }

    fn check_end(&self) -> Result<()> {
        if !matches!(self.state, State::Ended) {
            return Err(bad("the archive ended early"));
        }
        Ok(())
    }

    /// Checks that the archive ended and matches what was declared.
    pub fn finish(&self) -> Result<Counts> {
        self.check_end()?;
        if self.counts != self.declared {
            let (got, want) = (self.counts, self.declared);
            return Err(bad(format!(
                "the archive held {} roots, {} entries and {} bytes, but {} roots, {} entries and {} bytes were declared",
                got.roots, got.entries, got.size, want.roots, want.entries, want.size
            )));
        }
        Ok(self.counts)
    }

    fn header(&mut self, h: &[u8], sink: &mut impl Sink) -> Result<()> {
        if h.iter().all(|&b| b == 0) {
            self.state = match self.state {
                State::Ending => State::Ended,
                _ if self.long_path.is_some() || self.long_size.is_some() => {
                    return Err(bad("an extended header has no member"));
                }
                _ => State::Ending,
            };
            return Ok(());
        }
        if matches!(self.state, State::Ending) {
            return Err(bad("a member follows an end-of-archive block"));
        }
        let stored = parse_octal(&h[148..156]).ok_or_else(|| bad("a header has an unreadable checksum"))?;
        let sum: u64 =
            h.iter().enumerate().map(|(i, &b)| u64::from(if (148..156).contains(&i) { b' ' } else { b })).sum();
        if stored != sum {
            return Err(bad("a header's checksum doesn't match"));
        }
        let posix = &h[257..265] == b"ustar\x0000";
        if !posix && &h[257..265] != b"ustar  \0" {
            return Err(bad("the archive isn't in ustar format"));
        }
        let header_size = parse_octal(&h[124..136]).ok_or_else(|| bad("a header has an unreadable size"))?;
        let typeflag = h[156];
        if matches!(typeflag, b'x' | b'g' | b'L') {
            if header_size > MAX_EXTENSION {
                return Err(bad("an extended header is too long"));
            }
            if header_size == 0 {
                return self.extension(typeflag, &[]);
            }
            self.state = State::Extension { kind: typeflag, left: header_size, data: Vec::new() };
            return Ok(());
        }
        let mut path = match self.long_path.take() {
            Some(p) => p,
            None => {
                let name = field(&h[..100]);
                let prefix = if posix { field(&h[345..500]) } else { &[] };
                if prefix.is_empty() { name.to_vec() } else { [prefix, b"/", name].concat() }
            }
        };
        let size = self.long_size.take().unwrap_or(header_size);
        if typeflag == b'2' {
            if !path.contains(&b'/') {
                return Err(bad(format!("{} is a symbolic link", shown(&path))));
            }
            if size != 0 {
                return Err(bad(format!("link {} has content", shown(&path))));
            }
            // The name stays reserved, so a later member with it, or one under it as
            // a directory, is refused instead of landing where the link would point.
            self.record_path(&path)?;
            self.counts.entries += 1;
            self.check_counts()?;
            self.skipped_links += 1;
            return Ok(());
        }
        let kind = match typeflag {
            b'0' | 0 => Kind::File,
            b'5' => Kind::Dir,
            other => {
                let what = match other {
                    b'1' => "a hard link",
                    b'3' => "a character device",
                    b'4' => "a block device",
                    b'6' => "a FIFO",
                    b'K' => "a long link name",
                    b'S' => "a sparse file",
                    _ => "an unsupported entry",
                };
                return Err(bad(format!("{} is {what}", shown(&path))));
            }
        };
        if kind == Kind::Dir {
            while path.last() == Some(&b'/') {
                path.pop();
            }
            if size != 0 {
                return Err(bad(format!("directory {} has content", shown(&path))));
            }
        }
        self.record_path(&path)?;
        let root = !path.contains(&b'/');
        self.counts.entries += 1;
        self.counts.roots += u64::from(root);
        // A PAX size can be any u64, so the total could wrap past every check.
        self.counts.size =
            self.counts.size.checked_add(size).ok_or_else(|| OverLimit::content(self.limits.content, u64::MAX))?;
        self.check_counts()?;
        match kind {
            Kind::Dir => {
                sink.dir(&path)?;
                self.dirs.insert(path);
            }
            Kind::File => {
                sink.file(&path, size)?;
                if size == 0 {
                    sink.end_file()?;
                    self.state = State::Header;
                } else {
                    self.state = State::Content { left: size, pad: padding(size) };
                }
            }
        }
        Ok(())
    }

    fn record_path(&mut self, path: &[u8]) -> Result<()> {
        self.check_path(path)?;
        if !self.seen.insert(path.to_vec()) {
            return Err(bad(format!("{} appears twice", shown(path))));
        }
        Ok(())
    }

    fn check_path(&self, path: &[u8]) -> Result<()> {
        if path.is_empty() {
            return Err(bad("a member has no name"));
        }
        if path.starts_with(b"/") {
            return Err(bad(format!("{} is an absolute path", shown(path))));
        }
        if path.contains(&0) {
            return Err(bad("a member's name contains a NUL byte"));
        }
        for component in path.split(|&b| b == b'/') {
            match component {
                b"" => return Err(bad(format!("{} has an empty path component", shown(path)))),
                b"." | b".." => return Err(bad(format!("{} isn't a plain relative path", shown(path)))),
                _ => {}
            }
        }
        if let Some(slash) = path.iter().rposition(|&b| b == b'/')
            && !self.dirs.contains(&path[..slash])
        {
            return Err(bad(format!("{} comes before its directory", shown(path))));
        }
        Ok(())
    }

    fn check_counts(&self) -> Result<()> {
        let (c, d, l) = (self.counts, self.declared, self.limits);
        if c.entries > l.entries {
            return Err(OverLimit::entries(l.entries, c.entries).into());
        }
        if c.size > l.content {
            return Err(OverLimit::content(l.content, c.size).into());
        }
        if c.entries > d.entries || c.size > d.size || c.roots > d.roots {
            return Err(bad("the archive holds more than was declared"));
        }
        Ok(())
    }

    fn extension(&mut self, kind: u8, data: &[u8]) -> Result<()> {
        if kind == b'L' {
            let name = field(data);
            self.long_path = Some(name.to_vec());
            return Ok(());
        }
        let mut rest = data;
        while !rest.is_empty() {
            let space = rest.iter().position(|&b| b == b' ').ok_or_else(|| bad("a PAX record is malformed"))?;
            let len: usize = std::str::from_utf8(&rest[..space])
                .ok()
                .and_then(|s| s.parse().ok())
                .filter(|&n| n > space + 1 && n <= rest.len())
                .ok_or_else(|| bad("a PAX record is malformed"))?;
            let record = &rest[space + 1..len];
            rest = &rest[len..];
            let record = record.strip_suffix(b"\n").ok_or_else(|| bad("a PAX record is malformed"))?;
            let eq = record.iter().position(|&b| b == b'=').ok_or_else(|| bad("a PAX record is malformed"))?;
            let (key, value) = (&record[..eq], &record[eq + 1..]);
            match key {
                b"path" | b"size" if kind == b'g' => {
                    return Err(bad("a global PAX header sets a path or size"));
                }
                b"path" => self.long_path = Some(value.to_vec()),
                b"size" => {
                    let size = std::str::from_utf8(value)
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| bad("a PAX size is malformed"))?;
                    if size > self.limits.content {
                        return Err(OverLimit::content(self.limits.content, size).into());
                    }
                    self.long_size = Some(size);
                }
                k if k.starts_with(b"GNU.sparse.") => return Err(bad("the archive holds a sparse file")),
                // Times, owners and charsets don't affect what is written.
                _ => {}
            }
        }
        Ok(())
    }
}

/// A NUL-terminated header field.
fn field(f: &[u8]) -> &[u8] {
    f.iter().position(|&b| b == 0).map_or(f, |end| &f[..end])
}

/// An octal header number. Base-256 numbers, which only sizes past 8 GiB
/// need, are refused along with anything else unreadable.
fn parse_octal(f: &[u8]) -> Option<u64> {
    let digits = field(f);
    let digits = std::str::from_utf8(digits).ok()?.trim_matches(' ');
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, 8).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_transfer::LIMITS;

    mod property;

    #[derive(Debug, Default)]
    struct Record {
        events: Vec<String>,
        content: Vec<u8>,
    }

    impl Sink for Record {
        fn dir(&mut self, path: &[u8]) -> Result<()> {
            self.events.push(format!("dir {}", shown(path)));
            Ok(())
        }
        fn file(&mut self, path: &[u8], size: u64) -> Result<()> {
            self.events.push(format!("file {} {size}", shown(path)));
            Ok(())
        }
        fn data(&mut self, bytes: &[u8]) -> Result<()> {
            self.content.extend_from_slice(bytes);
            Ok(())
        }
        fn end_file(&mut self) -> Result<()> {
            self.events.push("end".into());
            Ok(())
        }
    }

    fn member(path: &str, kind: Kind, size: u64) -> Member {
        Member { path: path.into(), kind, size, mode: 0o644, mtime: 1_600_000_000 }
    }

    /// An archive of `members` whose files hold repeated `x` bytes.
    fn archive(members: &[Member]) -> Vec<u8> {
        let mut out = Vec::new();
        for m in members {
            out.extend(header(m));
            if m.kind == Kind::File {
                out.extend(std::iter::repeat_n(b'x', m.size as usize));
                out.extend(std::iter::repeat_n(0, padding(m.size) as usize));
            }
        }
        out.extend(END);
        out
    }

    fn counts(roots: u64, entries: u64, size: u64) -> Counts {
        Counts { roots, entries, size }
    }

    fn read(bytes: &[u8], declared: Counts) -> Result<Record> {
        read_with(bytes, declared, LIMITS)
    }

    fn read_with(bytes: &[u8], declared: Counts, limits: Limits) -> Result<Record> {
        let mut r = Reader::new(declared, limits);
        let mut sink = Record::default();
        r.push(bytes, &mut sink)?;
        r.finish()?;
        Ok(sink)
    }

    fn raw(name: &[u8], typeflag: u8, size: u64) -> Vec<u8> {
        ustar(name, typeflag, size, 0o644, 0).to_vec()
    }

    fn refusal(bytes: &[u8], declared: Counts) -> String {
        let err = read(bytes, declared).expect_err("the archive should be refused");
        assert!(err.is::<BadArchive>() || err.is::<OverLimit>(), "{err:#}");
        err.to_string()
    }

    #[test]
    fn content_is_counted_as_it_arrives_not_at_its_header() {
        let bytes = archive(&[member("big.bin", Kind::File, 2000), member("small.txt", Kind::File, 10)]);
        let mut r = Reader::new(counts(2, 2, 2010), LIMITS);
        let mut sink = Record::default();
        r.push(&bytes[..BLOCK], &mut sink).unwrap();
        // The header has counted the whole file towards the limits already.
        assert_eq!((r.counts().size, r.content()), (2000, 0));
        r.push(&bytes[BLOCK..BLOCK + 700], &mut sink).unwrap();
        assert_eq!((r.counts().size, r.content()), (2000, 700));
        r.push(&bytes[BLOCK + 700..], &mut sink).unwrap();
        assert_eq!(r.content(), 2010);
        assert_eq!(r.finish().unwrap(), counts(2, 2, 2010));
    }

    #[test]
    fn writes_and_reads_back_files_directories_and_long_paths() {
        let long = format!("tree/{}", "d".repeat(150));
        let members = [
            member("tree", Kind::Dir, 0),
            member("tree/empty", Kind::Dir, 0),
            member("tree/note.txt", Kind::File, 5),
            member(&long, Kind::Dir, 0),
            member(&format!("{long}/f"), Kind::File, 513),
            member("part.bin", Kind::File, 0),
        ];
        let bytes = archive(&members);
        assert_eq!(bytes.len() as u64, archive_len(&members));
        assert_eq!(bytes.len() % BLOCK, 0);
        // Delivered a byte at a time, as an adversarial stream might.
        let mut r = Reader::new(counts(2, 6, 518), LIMITS);
        let mut sink = Record::default();
        for b in bytes.chunks(1) {
            r.push(b, &mut sink).unwrap();
        }
        assert_eq!(r.finish().unwrap(), counts(2, 6, 518));
        assert_eq!(
            sink.events,
            [
                "dir tree".to_owned(),
                "dir tree/empty".into(),
                "file tree/note.txt 5".into(),
                "end".into(),
                format!("dir {long}"),
                format!("file {long}/f 513"),
                "end".into(),
                "file part.bin 0".into(),
                "end".into(),
            ]
        );
        assert_eq!(sink.content.len(), 518);
    }

    #[test]
    fn pax_records_count_their_own_length() {
        assert_eq!(pax_record("path", b"abc"), b"12 path=abc\n");
        let r = pax_record("path", &[b'a'; 91]);
        assert_eq!(r.len(), 101);
        assert!(r.starts_with(b"101 path="));
    }

    #[test]
    fn the_system_tar_lists_what_the_writer_wrote() {
        let Ok(tar) = std::process::Command::new("tar").arg("--version").output() else { return };
        if !tar.status.success() {
            return;
        }
        let long = format!("tree/{}", "n".repeat(120));
        let members = [member("tree", Kind::Dir, 0), member(&long, Kind::File, 3)];
        let dir = crate::fs_transfer::local::tests::scratch("system-tar");
        let file = dir.join("a.tar");
        std::fs::write(&file, archive(&members)).unwrap();
        let out = std::process::Command::new("tar").arg("-tf").arg(&file).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("tree/\n{long}\n"));
    }

    #[test]
    fn refuses_escaping_and_absolute_paths() {
        for name in [&b"../evil"[..], b"/etc/passwd", b"a/../../b", b"./a", b"a//b"] {
            let mut bytes = raw(name, b'0', 0);
            bytes.extend(END);
            let why = refusal(&bytes, counts(1, 1, 0));
            assert!(why.contains("path") || why.contains("before its directory"), "{why}");
        }
    }

    #[test]
    fn refuses_a_pax_path_that_escapes() {
        let record = pax_record("path", b"../../.bashrc");
        let mut bytes = raw(b"PaxHeaders/x", b'x', record.len() as u64);
        bytes.extend(&record);
        bytes.resize(bytes.len() + padding(record.len() as u64) as usize, 0);
        bytes.extend(raw(b"harmless", b'0', 0));
        bytes.extend(END);
        assert!(refusal(&bytes, counts(1, 1, 0)).contains("../../.bashrc"));
    }

    #[test]
    fn counts_a_nested_link_without_writing_it() {
        let mut bytes = raw(b"proj/", b'5', 0);
        bytes.extend(raw(b"proj/bin/", b'5', 0));
        bytes.extend(raw(b"proj/src/", b'5', 0));
        bytes.extend(raw(b"proj/bin/main", b'2', 0));
        bytes.extend(raw(b"proj/bin/run.sh", b'0', 0));
        bytes.extend(raw(b"proj/src/main.py", b'0', 0));
        bytes.extend(END);
        let declared = counts(1, 6, 0);
        let mut r = Reader::new(declared, LIMITS);
        let mut sink = Record::default();
        r.push(&bytes, &mut sink).unwrap();
        assert_eq!(r.finish().unwrap(), declared);
        assert_eq!(r.skipped_links(), 1);
        assert_eq!(
            sink.events,
            [
                "dir proj",
                "dir proj/bin",
                "dir proj/src",
                "file proj/bin/run.sh 0",
                "end",
                "file proj/src/main.py 0",
                "end"
            ]
        );
        assert!(sink.content.is_empty());
    }

    #[test]
    fn refuses_links_devices_and_other_special_entries() {
        for (flag, what) in [
            (b'1', "hard link"),
            (b'3', "character device"),
            (b'4', "block device"),
            (b'6', "FIFO"),
            (b'K', "long link name"),
            (b'S', "sparse"),
            (b'7', "unsupported"),
        ] {
            let mut bytes = raw(b"x", flag, 0);
            bytes.extend(END);
            assert!(refusal(&bytes, counts(1, 1, 0)).contains(what), "{what}");
        }
    }

    #[test]
    fn a_skipped_link_reserves_its_name_but_is_not_a_directory() {
        for (name, message) in [("proj/link", "appears twice"), ("proj/link/file", "comes before its directory")] {
            let mut bytes = raw(b"proj/", b'5', 0);
            bytes.extend(raw(b"proj/link", b'2', 0));
            bytes.extend(raw(name.as_bytes(), b'0', 0));
            bytes.extend(END);
            assert!(refusal(&bytes, counts(1, 3, 0)).contains(message));
        }
    }

    #[test]
    fn refuses_root_links_and_links_with_content() {
        let mut root = raw(b"link", b'2', 0);
        root.extend(END);
        assert!(refusal(&root, counts(1, 1, 0)).contains("link is a symbolic link"));

        let mut nested = raw(b"proj/", b'5', 0);
        nested.extend(raw(b"proj/link", b'2', 1));
        nested.extend(END);
        assert!(refusal(&nested, counts(1, 2, 1)).contains("link proj/link has content"));
    }

    #[test]
    fn a_skipped_link_counts_against_the_declaration_and_entry_limit() {
        let mut bytes = raw(b"proj/", b'5', 0);
        bytes.extend(raw(b"proj/link", b'2', 0));
        bytes.extend(END);
        let mut r = Reader::new(counts(1, 1, 0), LIMITS);
        let mut sink = Record::default();
        assert!(r.push(&bytes, &mut sink).unwrap_err().to_string().contains("more than was declared"));
        assert!(r.finish().is_err());
        let err = read_with(&bytes, counts(1, 2, 0), Limits { entries: 1, ..LIMITS }).unwrap_err();
        assert_eq!(err.downcast_ref(), Some(&OverLimit::entries(1, 2)));
    }

    #[test]
    fn a_link_uses_and_consumes_pax_path_and_size() {
        let mut bytes = raw(b"proj/", b'5', 0);
        let mut records = pax_record("path", b"proj/link");
        records.extend(pax_record("size", b"0"));
        records.extend(pax_record("linkpath", b"missing"));
        bytes.extend(raw(b"PaxHeaders/link", b'x', records.len() as u64));
        bytes.extend(&records);
        bytes.resize(bytes.len() + padding(records.len() as u64) as usize, 0);
        bytes.extend(raw(b"short", b'2', 1));
        bytes.extend(raw(b"proj/file", b'0', 1));
        bytes.push(b'x');
        bytes.resize(bytes.len() + padding(1) as usize, 0);
        bytes.extend(END);
        let sink = read(&bytes, counts(1, 3, 1)).unwrap();
        assert_eq!(sink.events, ["dir proj", "file proj/file 1", "end"]);
        assert_eq!(sink.content, b"x");
    }

    #[test]
    fn refuses_duplicates_and_orphans() {
        let twice = archive(&[member("a", Kind::File, 1), member("a", Kind::File, 1)]);
        assert!(refusal(&twice, counts(2, 2, 2)).contains("twice"));
        let dir_then_file = archive(&[member("a", Kind::Dir, 0), member("a", Kind::File, 1)]);
        assert!(refusal(&dir_then_file, counts(2, 2, 1)).contains("twice"));
        let orphan = archive(&[member("missing/a", Kind::File, 1)]);
        assert!(refusal(&orphan, counts(1, 1, 1)).contains("before its directory"));
        // A file can't be the directory of a later member.
        let through_file = archive(&[member("f", Kind::File, 0), member("f/x", Kind::File, 0)]);
        assert!(refusal(&through_file, counts(1, 2, 0)).contains("before its directory"));
    }

    #[test]
    fn refuses_more_than_was_declared_and_less_at_the_end() {
        let bytes = archive(&[member("a", Kind::File, 4), member("b", Kind::File, 4)]);
        assert!(refusal(&bytes, counts(2, 1, 8)).contains("more than was declared"));
        assert!(refusal(&bytes, counts(2, 2, 7)).contains("more than was declared"));
        assert!(refusal(&bytes, counts(2, 3, 8)).contains("declared"));
        assert!(refusal(&bytes, counts(3, 2, 8)).contains("declared"));
    }

    #[test]
    fn refuses_truncated_trailing_and_corrupt_archives() {
        let bytes = archive(&[member("a", Kind::File, 600)]);
        assert!(refusal(&bytes[..bytes.len() - 512], counts(1, 1, 600)).contains("ended early"));
        assert!(refusal(&bytes[..700], counts(1, 1, 600)).contains("ended early"));
        let mut trailing = bytes.clone();
        trailing.extend([0; 512]);
        trailing.push(1);
        assert!(refusal(&trailing, counts(1, 1, 600)).contains("follows the end"));
        let mut zero_padded = bytes.clone();
        zero_padded.extend([0; 8192]);
        read(&zero_padded, counts(1, 1, 600)).unwrap();
        let mut corrupt = bytes.clone();
        corrupt[0] = b'b';
        assert!(refusal(&corrupt, counts(1, 1, 600)).contains("checksum"));
        let mut not_ustar = bytes;
        not_ustar[257..265].copy_from_slice(&[0; 8]);
        let sum: u32 = not_ustar[..512]
            .iter()
            .enumerate()
            .map(|(i, &b)| u32::from(if (148..156).contains(&i) { b' ' } else { b }))
            .sum();
        not_ustar[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        assert!(refusal(&not_ustar, counts(1, 1, 600)).contains("ustar"));
    }

    #[test]
    fn refuses_a_lone_end_block_followed_by_a_member() {
        let mut bytes = vec![0; 512];
        bytes.extend(archive(&[member("a", Kind::File, 0)]));
        assert!(refusal(&bytes, counts(1, 1, 0)).contains("follows an end-of-archive"));
    }

    #[test]
    fn enforces_the_limits_as_headers_arrive() {
        let limits = Limits { content: 10, entries: 2, tar: 64 * 1024 };
        let big = archive(&[member("a", Kind::File, 11)]);
        let mut sink = Record::default();
        let mut r = Reader::new(counts(1, 1, 11), limits);
        // Only the header has arrived: no content reached the sink.
        let err = r.push(&big[..BLOCK], &mut sink).unwrap_err();
        assert!(err.is::<OverLimit>(), "{err}");
        assert!(sink.events.is_empty());

        let many = archive(&[member("a", Kind::Dir, 0), member("a/b", Kind::Dir, 0), member("a/c", Kind::Dir, 0)]);
        let err = read_with(&many, counts(1, 3, 0), limits).unwrap_err();
        assert!(err.is::<OverLimit>(), "{err}");

        let tiny = Limits { content: 10, entries: 2, tar: 1024 };
        let err = read_with(&archive(&[member("a", Kind::File, 1)]), counts(1, 1, 1), tiny).unwrap_err();
        assert!(err.is::<OverLimit>(), "{err}");
    }

    /// A PAX header for the next member that sets only its size.
    fn pax_size(size: u64) -> Vec<u8> {
        let record = pax_record("size", size.to_string().as_bytes());
        let mut bytes = raw(b"PaxHeaders/x", b'x', record.len() as u64);
        bytes.extend(&record);
        bytes.resize(bytes.len() + padding(record.len() as u64) as usize, 0);
        bytes
    }

    #[test]
    fn a_pax_size_cannot_wrap_the_content_count() {
        // One byte, then u64::MAX, would wrap the total to zero and pass the
        // limit and declared-count checks.
        let mut bytes = archive(&[member("a", Kind::File, 1)]);
        bytes.truncate(bytes.len() - END.len());
        bytes.extend(pax_size(u64::MAX));
        bytes.extend(raw(b"b", b'0', 0));
        bytes.extend(std::iter::repeat_n(b'x', 4096));
        let mut r = Reader::new(counts(2, 2, 1), LIMITS);
        let mut sink = Record::default();
        let err = r.push(&bytes, &mut sink).unwrap_err();
        assert!(err.is::<OverLimit>(), "{err}");
        assert_eq!(sink.events, ["file a 1", "end"], "the second member reached the sink");
        assert_eq!(sink.content.len(), 1);

        // Wrapping is refused even with limits too large to catch it.
        let mut r = Reader::new(counts(2, 2, 1), Limits { content: u64::MAX, ..LIMITS });
        let mut sink = Record::default();
        let err = r.push(&bytes, &mut sink).unwrap_err();
        assert!(err.is::<OverLimit>(), "{err}");
        assert_eq!(sink.events, ["file a 1", "end"]);
    }

    #[test]
    fn a_pax_size_over_the_content_limit_is_refused_as_it_is_read() {
        let mut bytes = pax_size(LIMITS.content + 1);
        bytes.extend(raw(b"a", b'0', 0));
        let mut r = Reader::new(counts(1, 1, LIMITS.content + 1), LIMITS);
        let mut sink = Record::default();
        let err = r.push(&bytes, &mut sink).unwrap_err();
        assert_eq!(err.downcast_ref(), Some(&OverLimit::content(LIMITS.content, LIMITS.content + 1)));
        assert!(sink.events.is_empty());
    }

    #[test]
    fn refuses_a_size_that_no_octal_field_holds() {
        let mut h = raw(b"a", b'0', 0);
        h[124] = 0x80;
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        h.extend(END);
        assert!(refusal(&h, counts(1, 1, 0)).contains("size"));
    }

    #[test]
    fn a_global_header_cannot_name_members() {
        let record = pax_record("path", b"x");
        let mut bytes = raw(b"g", b'g', record.len() as u64);
        bytes.extend(&record);
        bytes.resize(1024, 0);
        bytes.extend(raw(b"a", b'0', 0));
        bytes.extend(END);
        assert!(refusal(&bytes, counts(1, 1, 0)).contains("global"));
    }

    #[test]
    fn a_gnu_long_name_names_the_next_member() {
        let name = format!("{}\0", "g".repeat(120));
        let mut h = ustar(b"././@LongLink", b'L', name.len() as u64, 0o644, 0);
        h[257..265].copy_from_slice(b"ustar  \0");
        h[148..156].fill(b' ');
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let mut bytes = h.to_vec();
        bytes.extend(name.as_bytes());
        bytes.resize(1024, 0);
        bytes.extend(raw(b"short", b'0', 0));
        bytes.extend(END);
        let sink = read(&bytes, counts(1, 1, 0)).unwrap();
        assert_eq!(sink.events[0], format!("file {} 0", "g".repeat(120)));
    }
}
