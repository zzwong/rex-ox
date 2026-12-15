// Modified by the rex-ox project; see patches/README.md.

#[cfg(test)]
#[path = "pane_clipboard_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "pane_clipboard_properties.rs"]
mod properties;

use std::{
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

use gpui::{ClipboardEntry, ClipboardItem, ImageFormat};
use parking_lot::Mutex;
use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, NONE,
    connection::Connection as _,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property, SelectionNotifyEvent,
            Window, WindowClass,
        },
    },
    wrapper::ConnectionExt as _,
};

use super::clipboard::{Atoms, XContext};
use crate::linux::{
    PaneClipboardCandidate, PaneClipboardError as Error, PaneClipboardOffer as Offer, PaneClipboardPending,
    PaneClipboardRead, PaneClipboardSource,
};

const TIMEOUT: Duration = Duration::from_secs(15);
const TARGETS_LIMIT: usize = 4096 * 4;
const PAGE_BYTES: usize = 64 * 1024;
const PAGE_WORDS: u32 = (PAGE_BYTES / 4) as u32;
const IMAGE_FORMATS: [ImageFormat; 4] = [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp, ImageFormat::Gif];
type Result<T> = std::result::Result<T, Error>;

/// The clipboard server is the only consumer of events on this connection.
/// Store no property bytes here and never block the selection server on a reader.
#[derive(Default)]
pub(super) struct PaneReads {
    fixes: bool,
    generation: AtomicU64,
    stopped: AtomicBool,
    routes: Mutex<HashMap<Window, SyncSender<Notice>>>,
    tail_grab: Mutex<()>,
}

#[derive(Clone, Copy)]
enum Notice {
    Selection(SelectionNotifyEvent),
    Value(Atom),
    Fence { sequence: u64, generation: u64, time: u32 },
    Changed,
}

impl PaneReads {
    pub(super) fn new(server: &XContext, selection: Atom) -> Self {
        let fixes = (|| {
            let version = server.conn.xfixes_query_version(2, 0).ok()?.reply().ok()?;
            if version.major_version < 2 {
                return None;
            }
            server
                .conn
                .xfixes_select_selection_input(
                    server.win_id,
                    selection,
                    SelectionEventMask::SET_SELECTION_OWNER
                        | SelectionEventMask::SELECTION_WINDOW_DESTROY
                        | SelectionEventMask::SELECTION_CLIENT_CLOSE,
                )
                .ok()?
                .check()
                .ok()
        })()
        .is_some();
        Self { fixes, ..Self::default() }
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.routes.lock().clear();
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub(super) fn route(&self, event: &Event, sequence: u64, server: Window, atoms: &Atoms) -> bool {
        let (window, notice) = match event {
            Event::XfixesSelectionNotify(event)
                if event.window == server && event.selection == atoms.CLIPBOARD && event.response_type & 0x80 == 0 =>
            {
                self.generation.fetch_add(1, Ordering::AcqRel);
                self.routes.lock().retain(|_, tx| tx.try_send(Notice::Changed).is_ok());
                return true;
            }
            Event::SelectionNotify(event) if event.requestor != server && event.selection == atoms.CLIPBOARD => {
                (event.requestor, Notice::Selection(*event))
            }
            Event::PropertyNotify(event)
                if event.window != server
                    && event.state == Property::NEW_VALUE
                    && event.response_type & 0x80 == 0
                    && (event.atom == atoms.REX_PANE_CLIPBOARD_DATA
                        || event.atom == atoms.REX_PANE_CLIPBOARD_FENCE) =>
            {
                let notice = if event.atom == atoms.REX_PANE_CLIPBOARD_FENCE {
                    Notice::Fence { sequence, generation: self.generation(), time: event.time }
                } else {
                    Notice::Value(event.atom)
                };
                (event.window, notice)
            }
            Event::DestroyNotify(event) if event.window != server && event.response_type & 0x80 == 0 => {
                self.routes.lock().remove(&event.window);
                return true;
            }
            _ => return false,
        };
        let mut routes = self.routes.lock();
        if routes.get(&window).is_some_and(|tx| tx.try_send(notice).is_err()) {
            routes.remove(&window);
        }
        true
    }
}

#[derive(Clone)]
struct OwnerGuard {
    routes: Arc<PaneReads>,
    generation: u64,
}

impl OwnerGuard {
    fn check(&self) -> Result<()> {
        if self.routes.stopped.load(Ordering::Acquire) {
            return Err(Error::Read);
        }
        if self.routes.generation() != self.generation {
            return Err(Error::Changed);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Target {
    atom: Atom,
    image: Option<ImageFormat>,
}

fn targets(atoms: Atoms) -> [Target; 10] {
    let [png, jpeg, webp, gif] = IMAGE_FORMATS;
    [
        Target { atom: atoms.PNG__MIME, image: Some(png) },
        Target { atom: atoms.JPEG_MIME, image: Some(jpeg) },
        Target { atom: atoms.WEBP_MIME, image: Some(webp) },
        Target { atom: atoms.GIF__MIME, image: Some(gif) },
        Target { atom: atoms.UTF8_STRING, image: None },
        Target { atom: atoms.UTF8_MIME_0, image: None },
        Target { atom: atoms.UTF8_MIME_1, image: None },
        Target { atom: atoms.STRING, image: None },
        Target { atom: atoms.TEXT, image: None },
        Target { atom: atoms.TEXT_MIME_UNKNOWN, image: None },
    ]
}

pub(super) fn begin(
    server: &Arc<XContext>,
    routes: &Arc<PaneReads>,
    atoms: Atoms,
    item: Option<&Rc<ClipboardItem>>,
    limit: usize,
    allow_image: bool,
) -> Offer {
    let item = item.map(Rc::downgrade);
    let (request, fence) = match Request::start(server, routes, atoms, limit, Instant::now() + TIMEOUT) {
        Ok(read) => read,
        Err(error) => return Offer::Error(error),
    };
    Offer::Pending(PaneClipboardPending::new(
        Box::new(move || request.negotiate(fence, allow_image).map(|kind| PaneClipboardCandidate(Choice(kind)))),
        Box::new(move |PaneClipboardCandidate(choice)| choice.offer(item, limit, allow_image)),
    ))
}

pub(in super::super) struct Choice(ChoiceKind);

enum ChoiceKind {
    Empty,
    UnsupportedImage,
    Owned(Request),
    External { request: Request, target: Target, first: Option<PropertyHead> },
}

impl Choice {
    fn offer(self, item: Option<Weak<ClipboardItem>>, limit: usize, allow_image: bool) -> Offer {
        match self.0 {
            ChoiceKind::Empty => Offer::Empty,
            ChoiceKind::UnsupportedImage => Offer::UnsupportedImage,
            ChoiceKind::Owned(request) => owned_offer(item, request, limit, allow_image),
            ChoiceKind::External { request, target, first } => {
                let owner = request.guard().clone();
                let source = PaneClipboardSource::x11(
                    move || owner.check(),
                    move || Ok(PaneClipboardRead::worker(move || request.read(target, first))),
                );
                match target.image {
                    Some(format) => Offer::Image(format, source),
                    None => Offer::Text(source),
                }
            }
        }
    }
}

fn owned_offer(item: Option<Weak<ClipboardItem>>, request: Request, limit: usize, allow_image: bool) -> Offer {
    let owner = request.guard().clone();
    let Some(item) = item else { return Offer::Empty };
    let Some(current) = item.upgrade() else { return Offer::Error(Error::Changed) };
    let validate = {
        let item = item.clone();
        move || {
            owner.check()?;
            if item.strong_count() == 0 { Err(Error::Changed) } else { Ok(()) }
        }
    };
    for format in IMAGE_FORMATS.into_iter().filter(|_| allow_image) {
        if let Some(index) = current
            .entries
            .iter()
            .position(|entry| matches!(entry, ClipboardEntry::Image(image) if image.format == format))
        {
            return Offer::Image(
                format,
                PaneClipboardSource::x11(validate, move || {
                    let current = item.upgrade().ok_or(Error::Changed)?;
                    let ClipboardEntry::Image(image) = &current.entries[index] else { unreachable!() };
                    if image.bytes.len() > limit {
                        return Err(Error::TooLarge);
                    }
                    let bytes = image.bytes.clone();
                    Ok(PaneClipboardRead::worker(move || {
                        request.finish()?;
                        Ok(bytes)
                    }))
                }),
            );
        }
    }
    if current.entries.iter().any(|entry| matches!(entry, ClipboardEntry::String(text) if !text.text().is_empty())) {
        return Offer::Text(PaneClipboardSource::x11(validate, move || {
            let current = item.upgrade().ok_or(Error::Changed)?;
            let texts = current.entries.iter().filter_map(|entry| match entry {
                ClipboardEntry::String(text) => Some(text.text().as_bytes()),
                _ => None,
            });
            let len = texts.clone().map(<[u8]>::len).fold(0, usize::saturating_add);
            if len > limit {
                return Err(Error::TooLarge);
            }
            let mut text = Vec::with_capacity(len);
            for part in texts {
                text.extend_from_slice(part);
            }
            Ok(PaneClipboardRead::worker(move || {
                request.finish()?;
                Ok(text)
            }))
        }));
    }
    if allow_image && current.entries.iter().any(|entry| matches!(entry, ClipboardEntry::Image(_))) {
        Offer::UnsupportedImage
    } else {
        Offer::Empty
    }
}

struct Request {
    server: Arc<XContext>,
    routes: Arc<PaneReads>,
    atoms: Atoms,
    window: Window,
    rx: Receiver<Notice>,
    deadline: Instant,
    limit: usize,
    owner: Option<OwnerGuard>,
    owner_window: Window,
    time: u32,
    stamp: Option<u32>,
    #[cfg(test)]
    stats: Arc<Mutex<ReadStats>>,
}

#[derive(Clone, Copy)]
struct PropertyHead {
    type_: Atom,
    format: u8,
    len: usize,
    hint: Option<u32>,
}

#[derive(Clone, Copy)]
enum DataType {
    Targets,
    Image(Atom),
    Text,
}

impl Request {
    fn start(
        server: &Arc<XContext>,
        routes: &Arc<PaneReads>,
        atoms: Atoms,
        limit: usize,
        deadline: Instant,
    ) -> Result<(Self, u64)> {
        let window = server.conn.generate_id().map_err(|_| Error::Read)?;
        let (tx, rx) = sync_channel(16);
        {
            let mut slots = routes.routes.lock();
            if routes.stopped.load(Ordering::Acquire) {
                return Err(Error::Read);
            }
            slots.insert(window, tx);
        }
        let request = Self {
            server: server.clone(),
            routes: routes.clone(),
            atoms,
            window,
            rx,
            deadline,
            limit,
            owner: None,
            owner_window: NONE,
            time: 0,
            stamp: None,
            #[cfg(test)]
            stats: Arc::default(),
        };
        server
            .conn
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                server.win_id,
                0,
                0,
                1,
                1,
                0,
                WindowClass::COPY_FROM_PARENT,
                COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
            )
            .map_err(|_| Error::Read)?;
        // Queue the start marker at paste time, without waiting for an X reply on the UI thread.
        let fence = request.send_fence()?;
        Ok((request, fence))
    }

    fn send_fence(&self) -> Result<u64> {
        let conn = &self.server.conn;
        let sequence = conn
            .change_property8(
                PropMode::REPLACE,
                self.window,
                self.atoms.REX_PANE_CLIPBOARD_FENCE,
                AtomEnum::STRING,
                b"",
            )
            .map_err(|_| Error::Read)?
            .sequence_number();
        conn.flush().map_err(|_| Error::Read)?;
        Ok(sequence)
    }

    fn fence(&self, seq: u64) -> Result<(u64, u32)> {
        self.wait(|notice| match notice {
            Notice::Fence { sequence, generation, time } if sequence == seq => Some((generation, time)),
            _ => None,
        })
    }

    fn guard(&self) -> &OwnerGuard {
        self.owner.as_ref().expect("a pane read has an owner after its start fence")
    }

    fn check(&self) -> Result<()> {
        if let Some(owner) = &self.owner {
            owner.check()?;
        }
        if Instant::now() >= self.deadline {
            return Err(Error::Read);
        }
        Ok(())
    }

    fn wait<T>(&self, mut select: impl FnMut(Notice) -> Option<T>) -> Result<T> {
        loop {
            self.check()?;
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            let notice = self.rx.recv_timeout(remaining).map_err(|_| {
                if self.owner.as_ref().is_some_and(|owner| owner.check() == Err(Error::Changed)) {
                    Error::Changed
                } else {
                    Error::Read
                }
            })?;
            self.check()?;
            if let Some(event) = select(notice) {
                return Ok(event);
            }
        }
    }

    fn current_owner(&self) -> Result<Window> {
        self.check()?;
        let owner = self
            .server
            .conn
            .get_selection_owner(self.atoms.CLIPBOARD)
            .map_err(|_| Error::Read)?
            .reply()
            .map_err(|_| Error::Read)?
            .owner;
        self.check()?;
        Ok(owner)
    }

    fn check_owner_window(&self) -> Result<()> {
        if self.current_owner()? != self.owner_window {
            return Err(Error::Changed);
        }
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        self.check_owner_window()?;
        // The reply alone doesn't show that the event thread saw every preceding XFixes event.
        self.fence(self.send_fence()?)?;
        self.check()
    }

    fn negotiate(mut self, fence: u64, allow_image: bool) -> Result<ChoiceKind> {
        let (generation, time) = self.fence(fence)?;
        self.time = time;
        self.owner = Some(OwnerGuard { routes: self.routes.clone(), generation });
        self.owner_window = self.current_owner()?;
        if self.owner_window == NONE || self.owner_window == self.server.win_id {
            self.finish()?;
            return Ok(if self.owner_window == NONE { ChoiceKind::Empty } else { ChoiceKind::Owned(self) });
        }
        if self.routes.fixes {
            self.fence(self.send_fence()?)?;
        } else {
            let stamp = self.timestamp()?;
            // Snapshot time is a server timestamp and wraps at 32 bits.
            if stamp == 0 || (time.wrapping_sub(stamp) as i32) < 0 {
                return Err(Error::Changed);
            }
            self.stamp = Some(stamp);
        }
        let supported = targets(self.atoms).into_iter().filter(|target| allow_image || target.image.is_none());
        let data = self.atoms.REX_PANE_CLIPBOARD_DATA;
        self.verify_timestamp()?;
        if self.convert(self.atoms.TARGETS, data)? {
            let head = self.head(data, true)?;
            let (bytes, _) = self.receive(head, DataType::Targets, TARGETS_LIMIT)?;
            self.verify_timestamp()?;
            let offered: HashSet<_> =
                bytes.chunks_exact(4).map(|atom| Atom::from_ne_bytes(atom.try_into().unwrap())).collect();
            if let Some(target) = supported.clone().find(|target| offered.contains(&target.atom)) {
                return Ok(ChoiceKind::External { request: self, target, first: None });
            }
            let unsupported = allow_image && self.has_image_target(offered)?;
            self.finish()?;
            return Ok(if unsupported { ChoiceKind::UnsupportedImage } else { ChoiceKind::Empty });
        }
        self.verify_timestamp()?;
        // Only an explicit refusal means it's safe to ask for the next representation.
        for target in supported {
            self.verify_timestamp()?;
            if self.convert(target.atom, data)? {
                let head = self.head(data, true)?;
                return Ok(ChoiceKind::External { request: self, target, first: Some(head) });
            }
            self.verify_timestamp()?;
        }
        self.finish()?;
        Ok(ChoiceKind::Empty)
    }

    fn has_image_target(&self, offered: HashSet<Atom>) -> Result<bool> {
        // An image-only offer needs the format toast, not another conversion or its bytes.
        for atom in offered {
            if atom <= u32::from(AtomEnum::WM_TRANSIENT_FOR) || atom == self.atoms.TARGETS {
                continue;
            }
            self.check()?;
            let name = self.server.conn.get_atom_name(atom).map_err(|_| Error::Read)?.reply();
            if let Ok(name) = name
                && name.name.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"image/"))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn timestamp(&self) -> Result<u32> {
        self.check_owner_window()?;
        let stamp = self.atoms.TIMESTAMP;
        if !self.convert(stamp, stamp)? {
            return Err(Error::Changed);
        }
        let reply = self.property(stamp, AtomEnum::INTEGER.into(), 0, 1)?;
        let value = one_word(&reply, AtomEnum::INTEGER.into()).ok_or(Error::Changed)?;
        self.delete(stamp)?;
        self.check_owner_window()?;
        Ok(value)
    }

    fn verify_timestamp(&self) -> Result<()> {
        if let Some(stamp) = self.stamp
            && self.timestamp()? != stamp
        {
            return Err(Error::Changed);
        }
        Ok(())
    }

    fn convert(&self, target: Atom, property: Atom) -> Result<bool> {
        self.check()?;
        let conn = &self.server.conn;
        conn.convert_selection(self.window, self.atoms.CLIPBOARD, target, property, self.time)
            .map_err(|_| Error::Read)?;
        conn.flush().map_err(|_| Error::Read)?;
        let property_returned = self.wait(|notice| match notice {
            Notice::Selection(event) if event.target == target && event.time == self.time => Some(event.property),
            _ => None,
        })?;
        match property_returned {
            NONE => Ok(false),
            atom if atom == property => Ok(true),
            _ => Err(Error::Read),
        }
    }

    fn property(&self, property: Atom, requested_type: Atom, offset: u32, words: u32) -> Result<PropertyReply> {
        self.check()?;
        let reply = self
            .server
            .conn
            .get_property(false, self.window, property, requested_type, offset, words)
            .map_err(|_| Error::Read)?
            .raw_reply()
            .map_err(|_| Error::Read)?;
        self.check()?;
        #[cfg(test)]
        self.stats.lock().record_request(words);
        PropertyReply::parse(reply, words)
    }

    fn delete(&self, property: Atom) -> Result<()> {
        let conn = &self.server.conn;
        conn.delete_property(self.window, property).map_err(|_| Error::Read)?;
        conn.flush().map_err(|_| Error::Read)
    }

    fn read(self, target: Target, first: Option<PropertyHead>) -> Result<Vec<u8>> {
        let data = self.atoms.REX_PANE_CLIPBOARD_DATA;
        let head = if let Some(head) = first {
            head
        } else {
            self.verify_timestamp()?;
            if !self.convert(target.atom, data)? {
                return Err(Error::Read);
            }
            self.head(data, true)?
        };
        let (kind, limit) = if target.image.is_some() {
            (DataType::Image(target.atom), self.limit)
        } else {
            (DataType::Text, self.limit)
        };
        let (bytes, type_) = self.receive(head, kind, limit)?;
        self.verify_timestamp()?;
        let bytes = match kind {
            DataType::Text if type_ == self.atoms.STRING => {
                latin1_to_utf8(bytes, limit)?
            }
            DataType::Text => String::from_utf8(bytes).map_err(|_| Error::Read)?.into_bytes(),
            _ => bytes,
        };
        self.finish()?;
        Ok(bytes)
    }

}

fn latin1_to_utf8(bytes: Vec<u8>, limit: usize) -> Result<Vec<u8>> {
    let extra = bytes.iter().filter(|byte| !byte.is_ascii()).count();
    if extra == 0 {
        return Ok(bytes);
    }
    let len = bytes.len().checked_add(extra).filter(|&len| len <= limit).ok_or(Error::TooLarge)?;
    let mut text = String::with_capacity(len);
    text.extend(bytes.into_iter().map(char::from));
    Ok(text.into_bytes())
}

/// The receive loop needs property I/O, not a display connection of its own.
trait PropertyTransfer {
    fn data_atom(&self) -> Atom;
    fn incr_atom(&self) -> Atom;
    fn targets_atom(&self) -> Atom;
    fn is_text_atom(&self, atom: Atom) -> bool;
    fn property(&self, property: Atom, requested_type: Atom, offset: u32, words: u32) -> Result<PropertyReply>;
    fn delete(&self, property: Atom) -> Result<()>;
    fn wait_for_chunk(&self, property: Atom) -> Result<()>;
    fn with_tail_grab<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T>;
    fn record_held(&self, bytes: usize);
    #[cfg(test)]
    fn record_capacity(&self, _capacity: usize) {}

    fn head(&self, property: Atom, initial: bool) -> Result<PropertyHead> {
        let metadata = || self.property(property, AtomEnum::ANY.into(), 0, 0);
        let incr = self.incr_atom();
        let reply = if initial {
            // Read the INCR hint in the first reply without taking any image bytes.
            let first = self.property(property, incr, 0, 1)?;
            if first.type_ == incr || first.format == 8 {
                first
            } else {
                // Some servers report items, not bytes, on a type mismatch (e.g. ATOM/32).
                metadata()?
            }
        } else {
            metadata()?
        };
        Ok(PropertyHead { type_: reply.type_, format: reply.format, len: reply.total()?, hint: one_word(&reply, incr) })
    }

    fn receive(&self, mut head: PropertyHead, kind: DataType, limit: usize) -> Result<(Vec<u8>, Atom)>
    where
        Self: Sized,
    {
        let data = self.data_atom();
        let incr = head.type_ == self.incr_atom();
        if incr {
            let hint = head.hint.ok_or(Error::Read)?;
            if hint as usize > limit {
                return Err(Error::TooLarge);
            }
            self.delete(data)?;
        }
        let mut out = PropertyData::new(kind, limit);
        #[cfg(test)]
        self.record_capacity(out.bytes.capacity());
        let mut type_ = None;
        loop {
            if incr {
                self.wait_for_chunk(data)?;
                head = self.head(data, false)?;
            }
            self.validate_type(head, kind, type_)?;
            type_ = Some(head.type_);
            self.append(data, head, &mut out)?;
            self.delete(data)?;
            if !incr || head.len == 0 {
                return Ok((out.bytes, head.type_));
            }
        }
    }

    fn validate_type(&self, head: PropertyHead, kind: DataType, previous_type: Option<Atom>) -> Result<()> {
        let valid = match kind {
            DataType::Targets => head.type_ == self.targets_atom() && head.format == 32,
            DataType::Image(atom) => head.type_ == atom && head.format == 8,
            DataType::Text => head.format == 8 && self.is_text_atom(head.type_),
        };
        if !valid || previous_type.is_some_and(|atom| atom != head.type_) {
            return Err(Error::Read);
        }
        Ok(())
    }

    fn append(&self, property: Atom, head: PropertyHead, out: &mut PropertyData) -> Result<()>
    where
        Self: Sized,
    {
        if head.len > out.budget() {
            return Err(Error::TooLarge);
        }
        let mut offset = 0;
        while offset < head.len {
            let remaining = head.len - offset;
            let budget = out.budget();
            let words =
                remaining.div_ceil(4).min(PAGE_WORDS as usize).min((budget.saturating_add(1) / 4).max(1)) as u32;
            let offset_words = (offset / 4).try_into().map_err(|_| Error::Read)?;
            let reply = if budget < 3 {
                self.read_short_tail(property, head, offset_words, budget)?
            } else {
                self.property(property, head.type_, offset_words, words)?
            };
            let len = reply.value().len();
            self.record_held(out.bytes.len() + len);
            // Check the actual reply as well: an owner can replace the X property between requests.
            if reply.type_ != head.type_ || reply.format != head.format {
                return Err(Error::Read);
            }
            let total = reply.total()?;
            if total > budget {
                return Err(Error::TooLarge);
            }
            if len == 0 || total != remaining || (reply.bytes_after != 0 && len % 4 != 0) {
                return Err(Error::Read);
            }
            out.push(self, reply.value())?;
            offset += len;
        }
        Ok(())
    }

    fn read_short_tail(&self, property: Atom, head: PropertyHead, offset: u32, budget: usize) -> Result<PropertyReply> {
        // A request cannot ask for less than a word. At the last one or two bytes,
        // prevent a property replacement from returning more than budget + 1.
        self.with_tail_grab(|| {
            let tail = self.property(property, head.type_, offset, 0)?;
            if tail.total()? > budget {
                return Err(Error::TooLarge);
            }
            if tail.type_ != head.type_ || tail.format != head.format {
                return Err(Error::Read);
            }
            self.property(property, head.type_, offset, 1)
        })
    }
}

impl PropertyTransfer for Request {
    fn data_atom(&self) -> Atom {
        self.atoms.REX_PANE_CLIPBOARD_DATA
    }

    fn incr_atom(&self) -> Atom {
        self.atoms.INCR
    }

    fn targets_atom(&self) -> Atom {
        self.atoms.ATOM
    }

    fn is_text_atom(&self, atom: Atom) -> bool {
        targets(self.atoms).iter().any(|target| target.image.is_none() && target.atom == atom)
    }

    fn property(&self, property: Atom, requested_type: Atom, offset: u32, words: u32) -> Result<PropertyReply> {
        Request::property(self, property, requested_type, offset, words)
    }

    fn delete(&self, property: Atom) -> Result<()> {
        Request::delete(self, property)
    }

    fn wait_for_chunk(&self, property: Atom) -> Result<()> {
        self.wait(|notice| match notice {
            Notice::Value(atom) if atom == property => Some(()),
            _ => None,
        })
    }

    fn record_held(&self, _bytes: usize) {
        #[cfg(test)]
        self.stats.lock().record_held(_bytes);
    }

    fn with_tail_grab<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        // Only X server requests run under the grab, never an owner conversion or event wait.
        let _serial = self.routes.tail_grab.lock();
        self.check()?;
        let conn = &self.server.conn;
        let _ungrab = gpui_util::defer(|| {
            let _ = conn.ungrab_server();
            let _ = conn.flush();
        });
        conn.grab_server().map_err(|_| Error::Read)?;
        read()
    }
}

struct PropertyData {
    bytes: Vec<u8>,
    limit: usize,
    payload: bool,
}

impl PropertyData {
    fn new(kind: DataType, limit: usize) -> Self {
        Self { bytes: Vec::new(), limit, payload: !matches!(kind, DataType::Targets) }
    }

    fn budget(&self) -> usize {
        self.limit - self.bytes.len()
    }

    fn push(&mut self, request: &impl PropertyTransfer, page: &[u8]) -> Result<()> {
        let needed = self.bytes.len() + page.len();
        if needed > self.bytes.capacity() {
            // Set the final capacity while a reallocation can still fit both copies.
            let growth_limit = if self.payload { self.limit / 4 } else { self.limit };
            let capacity = if needed > growth_limit {
                self.limit
            } else {
                needed.max(self.bytes.capacity().saturating_mul(2)).min(growth_limit)
            };
            request.record_held(self.bytes.len() * 2 + page.len());
            self.bytes.try_reserve_exact(capacity - self.bytes.len()).map_err(|_| Error::Read)?;
        }
        self.bytes.extend_from_slice(page);
        request.record_held(needed + page.len());
        Ok(())
    }
}

// Keep the wire buffer rather than copying its value into a second GetPropertyReply buffer.
struct PropertyReply {
    type_: Atom,
    format: u8,
    bytes_after: u32,
    bytes: Vec<u8>,
}

impl PropertyReply {
    const HEADER: usize = 32;

    fn parse(mut bytes: Vec<u8>, words: u32) -> Result<Self> {
        let header = bytes.get(..Self::HEADER).ok_or(Error::Read)?;
        let word = |at| u32::from_ne_bytes(header[at..at + 4].try_into().unwrap());
        let format = header[1];
        let type_ = word(8);
        let bytes_after = word(12);
        let items = word(16) as usize;
        if !matches!(format, 0 | 8 | 16 | 32) || (format == 0 && items != 0) {
            return Err(Error::Read);
        }
        let len = items.checked_mul(usize::from(format) / 8).ok_or(Error::Read)?;
        if len > words as usize * 4 || len > bytes.len() - Self::HEADER {
            return Err(Error::Read);
        }
        bytes.truncate(Self::HEADER + len);
        Ok(Self { type_, format, bytes_after, bytes })
    }

    fn value(&self) -> &[u8] {
        &self.bytes[Self::HEADER..]
    }

    fn total(&self) -> Result<usize> {
        self.value().len().checked_add(self.bytes_after as usize).ok_or(Error::Read)
    }
}

fn one_word(reply: &PropertyReply, expected: Atom) -> Option<u32> {
    if reply.type_ != expected || reply.format != 32 || reply.bytes_after != 0 {
        return None;
    }
    Some(u32::from_ne_bytes(reply.value().try_into().ok()?))
}

impl Drop for Request {
    fn drop(&mut self) {
        self.routes.routes.lock().remove(&self.window);
        let _ = self.server.conn.destroy_window(self.window);
        let _ = self.server.conn.flush();
    }
}

#[cfg(test)]
#[derive(Default)]
struct ReadStats {
    lengths: std::collections::BTreeMap<u32, usize>,
    peak: usize,
}

#[cfg(test)]
impl ReadStats {
    fn record_request(&mut self, words: u32) {
        assert!(words <= PAGE_WORDS);
        *self.lengths.entry(words).or_default() += 1;
    }

    fn record_held(&mut self, bytes: usize) {
        self.peak = self.peak.max(bytes);
    }
}
