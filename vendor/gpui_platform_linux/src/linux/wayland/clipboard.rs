// Modified by the rex-ox project; see patches/README.md.

use std::{
    cell::Cell,
    fs::File,
    io::{ErrorKind, Write},
    os::fd::{AsRawFd, BorrowedFd, OwnedFd},
    rc::Rc,
    time::{Duration, Instant},
};

use calloop::{LoopHandle, PostAction};
use filedescriptor::Pipe;
use strum::IntoEnumIterator;
use wayland_client::{
    Connection, Proxy,
    protocol::{
        wl_data_offer::{self, WlDataOffer},
        wl_data_source::WlDataSource,
    },
};
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1;

use crate::linux::{
    PaneClipboardError, PaneClipboardOffer, PaneClipboardRead, PaneClipboardSource,
    platform::{PIPE_READ_TIMEOUT, read_fd_with_timeout},
};
use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat, hash};

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(crate) const FILE_LIST_MIME_TYPE: &str = "text/uri-list";

/// Text mime types that we'll accept from other programs.
pub(crate) const ALLOWED_TEXT_MIME_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "UTF8_STRING"];

const PANE_READ_TIMEOUT: Duration = Duration::from_secs(15);
const PANE_IMAGE_FORMATS: [ImageFormat; 4] = [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Webp, ImageFormat::Gif];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaneSelection {
    Empty,
    Owned,
    External,
}

pub(crate) struct Clipboard {
    connection: Connection,
    loop_handle: LoopHandle<'static, ()>,
    self_mime: String,

    // Internal clipboard
    contents: Option<Rc<ClipboardItem>>,
    primary_contents: Option<ClipboardItem>,
    owned_source: Option<(WlDataSource, String)>,
    pane_selection: PaneSelection,
    pane_generation: Rc<Cell<u64>>,

    // External clipboard
    cached_read: Option<ClipboardItem>,
    current_offer: Option<DataOffer<WlDataOffer>>,
    cached_primary_read: Option<ClipboardItem>,
    current_primary_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>,
}

pub(crate) trait ReceiveData {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>);
}

impl ReceiveData for WlDataOffer {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

impl ReceiveData for ZwpPrimarySelectionOfferV1 {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

#[derive(Clone, Debug)]
/// Wrapper for `WlDataOffer` and `ZwpPrimarySelectionOfferV1`, used to help track mime types.
pub(crate) struct DataOffer<T: ReceiveData> {
    pub inner: T,
    mime_types: Vec<String>,
}

impl<T: ReceiveData> DataOffer<T> {
    pub fn new(offer: T) -> Self {
        Self {
            inner: offer,
            mime_types: Vec::new(),
        }
    }

    pub fn add_mime_type(&mut self, mime_type: String) {
        self.mime_types.push(mime_type)
    }

    pub(super) fn has_mime_type(&self, mime_type: &str) -> bool {
        self.mime_types.iter().any(|t| t == mime_type)
    }

    fn read_bytes(&self, connection: &Connection, mime_type: &str) -> Option<Vec<u8>> {
        let pipe = Pipe::new().unwrap();
        self.inner.receive_data(mime_type.to_string(), unsafe {
            BorrowedFd::borrow_raw(pipe.write.as_raw_fd())
        });
        let fd = pipe.read;
        drop(pipe.write);

        connection.flush().unwrap();

        match read_fd_with_timeout(fd, PIPE_READ_TIMEOUT) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                log::error!("error reading clipboard pipe: {err:?}");
                None
            }
        }
    }

    fn read_text(&self, connection: &Connection) -> Option<ClipboardItem> {
        let mime_type = self.mime_types.iter().find(|&mime_type| {
            ALLOWED_TEXT_MIME_TYPES
                .iter()
                .any(|&allowed| allowed == mime_type)
        })?;
        let bytes = self.read_bytes(connection, mime_type)?;
        let text_content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(e) => {
                log::error!("Failed to convert clipboard content to UTF-8: {}", e);
                return None;
            }
        };

        // Normalize the text to unix line endings, otherwise
        // copying from eg: firefox inserts a lot of blank
        // lines, and that is super annoying.
        let result = text_content.replace("\r\n", "\n");
        Some(ClipboardItem::new_string(result))
    }

    fn begin_pane_read(
        &self,
        limit: usize,
        deadline: Instant,
        generation: &Rc<Cell<u64>>,
        allow_image: bool,
        receive: impl FnOnce(String, BorrowedFd<'_>) -> Result<(), PaneClipboardError> + 'static,
    ) -> PaneClipboardOffer {
        let (mime, image_format) = match pane_mime(&self.mime_types, allow_image) {
            PaneMime::Image(format, mime) => (mime, Some(format)),
            PaneMime::Text(mime) => (mime, None),
            PaneMime::UnsupportedImage => return PaneClipboardOffer::UnsupportedImage,
            PaneMime::Empty => return PaneClipboardOffer::Empty,
        };
        let mime = mime.to_owned();
        let source = PaneClipboardSource::new(generation, move || {
            if Instant::now() >= deadline {
                return Err(PaneClipboardError::Read);
            }
            let mut pipe = Pipe::new().map_err(|_| PaneClipboardError::Read)?;
            pipe.read.set_non_blocking(true).map_err(|_| PaneClipboardError::Read)?;
            // Keep the writer blocking for the owner; only our read end is nonblocking.
            receive(mime, unsafe { BorrowedFd::borrow_raw(pipe.write.as_raw_fd()) })?;
            drop(pipe.write);
            Ok(PaneClipboardRead::pipe(pipe.read, limit, deadline, image_format.is_none()))
        });
        match image_format {
            Some(format) => PaneClipboardOffer::Image(format, source),
            None => PaneClipboardOffer::Text(source),
        }
    }

    fn read_image(&self, connection: &Connection) -> Option<ClipboardItem> {
        for format in ImageFormat::iter() {
            let mime_type = format.mime_type();
            if !self.has_mime_type(mime_type) {
                continue;
            }

            if let Some(bytes) = self.read_bytes(connection, mime_type) {
                let id = hash(&bytes);
                return Some(ClipboardItem {
                    entries: vec![ClipboardEntry::Image(Image { format, bytes, id })],
                });
            }
        }
        None
    }
}

impl DataOffer<WlDataOffer> {
    fn begin_external_pane_read(
        &self,
        limit: usize,
        deadline: Instant,
        generation: &Rc<Cell<u64>>,
        allow_image: bool,
    ) -> PaneClipboardOffer {
        let offer = self.inner.clone();
        self.begin_pane_read(limit, deadline, generation, allow_image, move |mime_type, fd| {
            let backend = offer.backend().upgrade().ok_or(PaneClipboardError::Changed)?;
            // Check the request because the proxy may have been retired after selection.
            offer.send_request(wl_data_offer::Request::Receive { mime_type, fd })
                .map_err(|_| PaneClipboardError::Changed)?;
            Connection::from_backend(backend).flush().map_err(|_| PaneClipboardError::Read)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PaneMime<'a> {
    Image(ImageFormat, &'a str),
    Text(&'a str),
    UnsupportedImage,
    Empty,
}

fn pane_mime(mime_types: &[String], allow_image: bool) -> PaneMime<'_> {
    for format in PANE_IMAGE_FORMATS.into_iter().filter(|_| allow_image) {
        if let Some(mime) = mime_types
            .iter()
            .find(|mime| mime.eq_ignore_ascii_case(format.mime_type()))
        {
            return PaneMime::Image(format, mime);
        }
    }
    let text = mime_types
        .iter()
        .find(|mime| *mime == "UTF8_STRING" || mime.eq_ignore_ascii_case("text/plain;charset=utf-8"))
        .or_else(|| mime_types.iter().find(|mime| *mime == "text/plain"));
    if let Some(mime) = text {
        PaneMime::Text(mime)
    } else if allow_image && mime_types.iter().any(|mime| mime.starts_with("image/")) {
        PaneMime::UnsupportedImage
    } else {
        PaneMime::Empty
    }
}

fn begin_owned_pane_read(
    item: &Rc<ClipboardItem>,
    limit: usize,
    generation: &Rc<Cell<u64>>,
    allow_image: bool,
) -> PaneClipboardOffer {
    let mut has_image = false;
    let mut image = None;
    for (index, entry) in item.entries.iter().enumerate() {
        if allow_image && let ClipboardEntry::Image(entry) = entry {
            has_image = true;
            if let Some(rank) = PANE_IMAGE_FORMATS.iter().position(|&format| format == entry.format)
                && image.is_none_or(|(best_rank, _, _)| rank < best_rank)
            {
                image = Some((rank, index, entry.format));
            }
        }
    }
    if let Some((_, index, format)) = image {
        let item = Rc::downgrade(item);
        return PaneClipboardOffer::Image(
            format,
            PaneClipboardSource::new(generation, move || {
                let item = item.upgrade().ok_or(PaneClipboardError::Changed)?;
                let ClipboardEntry::Image(image) = &item.entries[index] else { unreachable!() };
                if image.bytes.len() > limit {
                    return Err(PaneClipboardError::TooLarge);
                }
                Ok(PaneClipboardRead::owned(image.bytes.clone(), false))
            }),
        );
    }

    if owned_text(item).any(|part| !part.is_empty()) {
        let item = Rc::downgrade(item);
        PaneClipboardOffer::Text(PaneClipboardSource::new(generation, move || {
            let item = item.upgrade().ok_or(PaneClipboardError::Changed)?;
            let len = owned_text(&item).try_fold(0usize, |len, part| {
                len.checked_add(part.len()).filter(|&len| len <= limit).ok_or(PaneClipboardError::TooLarge)
            })?;
            let mut bytes = Vec::with_capacity(len);
            for part in owned_text(&item) {
                bytes.extend_from_slice(part);
            }
            Ok(PaneClipboardRead::owned(bytes, true))
        }))
    } else if has_image {
        PaneClipboardOffer::UnsupportedImage
    } else {
        PaneClipboardOffer::Empty
    }
}

fn owned_text(item: &ClipboardItem) -> impl Iterator<Item = &[u8]> {
    // ClipboardItem::text() can synthesize text from file paths. Pane paste only uses real text.
    item.entries.iter().filter_map(|entry| match entry {
        ClipboardEntry::String(entry) => Some(entry.text().as_bytes()),
        _ => None,
    })
}

impl Clipboard {
    pub fn new(connection: Connection, loop_handle: LoopHandle<'static, ()>) -> Self {
        Self {
            connection,
            loop_handle,
            self_mime: format!("pid/{}", std::process::id()),

            contents: None,
            primary_contents: None,
            owned_source: None,
            pane_selection: PaneSelection::Empty,
            pane_generation: Rc::new(Cell::new(0)),

            cached_read: None,
            current_offer: None,
            cached_primary_read: None,
            current_primary_offer: None,
        }
    }

    pub fn set(&mut self, item: ClipboardItem) {
        self.contents = Some(Rc::new(item));
        self.advance_pane_generation();
    }

    pub(super) fn set_owned_source(&mut self, source: WlDataSource) -> String {
        // A selection offer has a different object ID than its source. A per-write MIME
        // distinguishes the current owned item from a queued echo of an earlier write.
        let mime = format!("{}/{}", self.self_mime, self.pane_generation.get());
        self.owned_source = Some((source, mime.clone()));
        self.pane_selection = PaneSelection::Owned;
        mime
    }

    pub(super) fn cancel_owned_source(&mut self, source: &WlDataSource) {
        if self.owned_source.as_ref().is_some_and(|(owned, _)| owned == source) {
            self.owned_source = None;
            if self.pane_selection == PaneSelection::Owned {
                self.pane_selection = PaneSelection::Empty;
                self.advance_pane_generation();
            }
        }
    }

    fn advance_pane_generation(&self) {
        self.pane_generation.set(self.pane_generation.get().wrapping_add(1));
    }

    pub fn set_primary(&mut self, item: ClipboardItem) {
        self.primary_contents = Some(item);
    }

    pub fn set_offer(&mut self, data_offer: Option<DataOffer<WlDataOffer>>) {
        let selection = match &data_offer {
            Some(offer) => match &self.owned_source {
                Some((_, mime)) if offer.has_mime_type(mime) => PaneSelection::Owned,
                Some(_) if offer.has_mime_type(&self.self_mime) => PaneSelection::Empty,
                _ => PaneSelection::External,
            },
            None => PaneSelection::Empty,
        };
        if selection != PaneSelection::Owned || self.pane_selection != PaneSelection::Owned {
            self.advance_pane_generation();
        }
        self.pane_selection = selection;
        self.cached_read = None;
        self.current_offer = data_offer;
    }

    pub(super) fn keyboard_focus_lost(&self) {
        if self.pane_selection == PaneSelection::External {
            self.advance_pane_generation();
        }
    }

    pub(super) fn begin_pane_read(&self, limit: usize, has_keyboard_focus: bool, allow_image: bool) -> PaneClipboardOffer {
        let deadline = Instant::now() + PANE_READ_TIMEOUT;
        match self.pane_selection {
            PaneSelection::Owned => self
                .contents
                .as_ref()
                .map_or(PaneClipboardOffer::Empty, |item| {
                    begin_owned_pane_read(item, limit, &self.pane_generation, allow_image)
                }),
            // Selection precedes Enter from another client, but a surface switch
            // within this client can reuse the offer once keyboard focus returns.
            PaneSelection::External if has_keyboard_focus => self
                .current_offer
                .as_ref()
                .map_or(PaneClipboardOffer::Empty, |offer| {
                    offer.begin_external_pane_read(limit, deadline, &self.pane_generation, allow_image)
                }),
            PaneSelection::External | PaneSelection::Empty => PaneClipboardOffer::Empty,
        }
    }

    pub fn set_primary_offer(&mut self, data_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>) {
        self.cached_primary_read = None;
        self.current_primary_offer = data_offer;
    }

    pub fn self_mime(&self) -> String {
        self.self_mime.clone()
    }

    pub fn send(&self, _mime_type: String, fd: OwnedFd) {
        if let Some(text) = self.contents.as_ref().and_then(|contents| contents.text()) {
            self.send_bytes(fd, text.as_bytes().to_owned());
        }
    }

    pub fn send_primary(&self, _mime_type: String, fd: OwnedFd) {
        if let Some(text) = self
            .primary_contents
            .as_ref()
            .and_then(|contents| contents.text())
        {
            self.send_bytes(fd, text.as_bytes().to_owned());
        }
    }

    pub fn read(&mut self) -> Option<ClipboardItem> {
        let offer = self.current_offer.as_ref()?;
        if let Some(cached) = self.cached_read.clone() {
            return Some(cached);
        }

        if offer.has_mime_type(&self.self_mime) {
            return self.contents.as_deref().cloned();
        }

        let item = offer
            .read_text(&self.connection)
            .or_else(|| offer.read_image(&self.connection))?;

        self.cached_read = Some(item.clone());
        Some(item)
    }

    pub fn read_primary(&mut self) -> Option<ClipboardItem> {
        let offer = self.current_primary_offer.as_ref()?;
        if let Some(cached) = self.cached_primary_read.clone() {
            return Some(cached);
        }

        if offer.has_mime_type(&self.self_mime) {
            return self.primary_contents.clone();
        }

        let item = offer
            .read_text(&self.connection)
            .or_else(|| offer.read_image(&self.connection))?;

        self.cached_primary_read = Some(item.clone());
        Some(item)
    }

    pub fn send_bytes(&self, fd: OwnedFd, bytes: Vec<u8>) {
        let mut written = 0;
        self.loop_handle
            .insert_source(
                calloop::generic::Generic::new(
                    File::from(fd),
                    calloop::Interest::WRITE,
                    calloop::Mode::Level,
                ),
                move |_, file, _| {
                    let file = unsafe { file.get_mut() };
                    loop {
                        match file.write(&bytes[written..]) {
                            Ok(n) if written + n == bytes.len() => {
                                written += n;
                                break Ok(PostAction::Remove);
                            }
                            Ok(n) => written += n,
                            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                                break Ok(PostAction::Continue);
                            }
                            Err(_) => break Ok(PostAction::Remove),
                        }
                    }
                },
            )
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, os::unix::net::UnixStream, sync::mpsc, thread};
    use wayland_client::protocol::{wl_data_device_manager, wl_registry};

    #[derive(Clone, Default)]
    struct FakeOffer {
        bytes: Vec<u8>,
        requests: Rc<RefCell<Vec<String>>>,
    }

    impl ReceiveData for FakeOffer {
        fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
            let bytes = if mime_type.starts_with("image/") { b"image" } else { self.bytes.as_slice() };
            self.requests.borrow_mut().push(mime_type);
            File::from(fd.try_clone_to_owned().unwrap()).write_all(bytes).unwrap();
        }
    }

    fn fake_offer(mime_types: &[&str], bytes: &[u8]) -> DataOffer<FakeOffer> {
        DataOffer {
            inner: FakeOffer { bytes: bytes.to_vec(), ..Default::default() },
            mime_types: mime_types.iter().map(|&mime| mime.to_owned()).collect(),
        }
    }

    fn test_connection() -> (Connection, UnixStream) {
        let (socket, peer) = UnixStream::pair().unwrap();
        (Connection::from_socket(socket).unwrap(), peer)
    }

    fn picked(types: &[&str]) -> Option<ImageFormat> {
        match pane_mime(&types.iter().map(|&s| s.to_owned()).collect::<Vec<_>>(), true) {
            PaneMime::Image(format, _) => Some(format),
            _ => None,
        }
    }

    #[test]
    fn pane_image_mime_order_does_not_depend_on_offer_order() {
        let mut mixed = ["image/png", "text/plain;charset=utf-8", "text/html"];
        assert_eq!(picked(&mixed), Some(ImageFormat::Png));
        mixed.reverse();
        assert_eq!(picked(&mixed), Some(ImageFormat::Png));
        assert_eq!(picked(&["image/jpeg", "image/png"]), Some(ImageFormat::Png));
        assert_eq!(picked(&["image/gif", "image/webp", "image/jpeg"]), Some(ImageFormat::Jpeg));
        assert_eq!(picked(&["image/gif", "image/webp"]), Some(ImageFormat::Webp));
        assert_eq!(picked(&["image/gif"]), Some(ImageFormat::Gif));
    }

    fn select_pane(
        offer: &DataOffer<FakeOffer>,
        generation: &Rc<Cell<u64>>,
        limit: usize,
        deadline: Instant,
    ) -> PaneClipboardOffer {
        let inner = offer.inner.clone();
        offer.begin_pane_read(limit, deadline, generation, true, move |mime, fd| {
            inner.receive_data(mime, fd);
            Ok(())
        })
    }

    fn select_pane_with_timeout(offer: &DataOffer<FakeOffer>, generation: &Rc<Cell<u64>>) -> PaneClipboardOffer {
        select_pane(offer, generation, 1024, Instant::now() + PANE_READ_TIMEOUT)
    }

    #[test]
    fn pane_text_is_strict_utf8_and_normalizes_crlf() {
        let (connection, _peer) = test_connection();
        let generation = Rc::new(Cell::new(0));
        for mime in ["text/plain", "text/plain;charset=UTF-8", "UTF8_STRING"] {
            let offer = fake_offer(&[mime, "text/uri-list"], b"hello\r\nworld\r");
            let PaneClipboardOffer::Text(source) = select_pane_with_timeout(&offer, &generation) else {
                panic!("expected text");
            };
            assert_eq!(source.start().unwrap().0.read().unwrap(), b"hello\nworld\r");
            assert_eq!(*offer.inner.requests.borrow(), [mime]);
        }
        let offer = fake_offer(&["text/plain"], b"\xff");
        let PaneClipboardOffer::Text(source) = select_pane_with_timeout(&offer, &generation) else {
            panic!("expected text");
        };
        assert_eq!(source.start().unwrap().0.read(), Err(PaneClipboardError::Read));
        assert!(offer.read_text(&connection).is_none());
    }

    #[test]
    fn pane_ignores_html_and_files_and_reports_unsupported_image_only_offer() {
        let generation = Rc::new(Cell::new(0));
        let files = fake_offer(&["text/uri-list", "text/html"], b"ignored");
        assert!(matches!(select_pane_with_timeout(&files, &generation), PaneClipboardOffer::Empty));
        assert!(files.inner.requests.borrow().is_empty());
        let svg = fake_offer(&["image/svg+xml", "text/html"], b"ignored");
        assert!(matches!(select_pane_with_timeout(&svg, &generation), PaneClipboardOffer::UnsupportedImage));
        assert!(svg.inner.requests.borrow().is_empty());
        let with_text = fake_offer(&["text/uri-list", "image/svg+xml", "UTF8_STRING"], b"text");
        let PaneClipboardOffer::Text(source) = select_pane_with_timeout(&with_text, &generation) else {
            panic!("expected text");
        };
        assert_eq!(source.start().unwrap().0.read().unwrap(), b"text");
        assert_eq!(*with_text.inner.requests.borrow(), ["UTF8_STRING"]);
    }

    #[test]
    fn pane_and_ordinary_reads_request_only_their_own_representation_in_both_orders() {
        let (connection, _peer) = test_connection();
        let generation = Rc::new(Cell::new(0));
        for pane_first in [false, true] {
            let offer = fake_offer(&["text/plain;charset=utf-8", "text/html", "image/png"], b"url");
            let read_text = || {
                assert_eq!(offer.read_text(&connection).unwrap().text().as_deref(), Some("url"));
            };
            if !pane_first {
                read_text();
            }
            let PaneClipboardOffer::Image(ImageFormat::Png, source) = select_pane_with_timeout(&offer, &generation)
            else {
                panic!("expected PNG");
            };
            assert_eq!(source.start().unwrap().0.read().unwrap(), b"image");
            if pane_first {
                read_text();
            }
            let mut wanted = ["image/png", "text/plain;charset=utf-8"];
            if !pane_first {
                wanted.reverse();
            }
            assert_eq!(*offer.inner.requests.borrow(), wanted);
        }
    }

    #[test]
    fn pane_prefers_mixed_case_png_and_requests_the_offered_spelling() {
        let generation = Rc::new(Cell::new(0));
        let offer = fake_offer(&["text/plain", "image/PNG"], b"url");
        let PaneClipboardOffer::Image(ImageFormat::Png, source) = select_pane_with_timeout(&offer, &generation)
        else {
            panic!("expected PNG");
        };
        assert_eq!(source.start().unwrap().0.read().unwrap(), b"image");
        assert_eq!(*offer.inner.requests.borrow(), ["image/PNG"]);
    }

    #[test]
    fn pane_requests_nothing_if_the_selected_source_is_not_started_or_has_changed() {
        let generation = Rc::new(Cell::new(0));
        let offer = fake_offer(&["image/png", "UTF8_STRING"], b"url");
        let selected = select_pane_with_timeout(&offer, &generation);
        assert!(matches!(selected, PaneClipboardOffer::Image(ImageFormat::Png, _)));
        drop(selected);
        let PaneClipboardOffer::Image(_, source) = select_pane_with_timeout(&offer, &generation) else {
            panic!("expected PNG");
        };
        generation.set(1);
        assert!(matches!(source.start(), Err(PaneClipboardError::Changed)));
        assert!(offer.inner.requests.borrow().is_empty());
    }

    #[test]
    fn pane_requests_nothing_if_start_misses_the_deadline() {
        let generation = Rc::new(Cell::new(0));
        let offer = fake_offer(&["image/png"], b"");
        let PaneClipboardOffer::Image(_, source) = select_pane(&offer, &generation, 1024, Instant::now()) else {
            panic!("expected PNG");
        };
        assert!(matches!(source.start(), Err(PaneClipboardError::Read)));
        assert!(offer.inner.requests.borrow().is_empty());
    }

    #[test]
    fn pane_rejects_a_retired_wayland_offer_when_starting() {
        let (connection, _peer) = test_connection();
        let generation = Rc::new(Cell::new(0));
        let mut offer = DataOffer::new(WlDataOffer::inert(connection.backend().downgrade()));
        offer.add_mime_type("image/png".to_owned());
        let PaneClipboardOffer::Image(_, source) =
            offer.begin_external_pane_read(1024, Instant::now() + PANE_READ_TIMEOUT, &generation, true)
        else {
            panic!("expected PNG");
        };
        assert!(matches!(source.start(), Err(PaneClipboardError::Changed)));
    }

    #[test]
    fn pane_does_not_try_text_after_the_chosen_image_fails() {
        let offer = fake_offer(&["text/plain", "image/png"], b"text");
        let generation = Rc::new(Cell::new(0));
        let PaneClipboardOffer::Image(ImageFormat::Png, source) =
            select_pane(&offer, &generation, 4, Instant::now() + PANE_READ_TIMEOUT)
        else {
            panic!("expected PNG");
        };
        assert_eq!(source.start().unwrap().0.read(), Err(PaneClipboardError::TooLarge));
        assert_eq!(*offer.inner.requests.borrow(), ["image/png"]);
    }

    fn owned_item() -> ClipboardItem {
        ClipboardItem {
            entries: vec![
                "longer text that must not be copied".to_owned().into(),
                Image { format: ImageFormat::Jpeg, bytes: vec![2; 20], id: 0 }.into(),
                Image { format: ImageFormat::Png, bytes: vec![1; 4], id: 0 }.into(),
            ],
        }
    }

    #[test]
    fn pane_selects_and_bounds_owned_image_and_text_without_fallback() {
        let generation = Rc::new(Cell::new(0));
        let item = Rc::new(owned_item());
        let PaneClipboardOffer::Image(ImageFormat::Png, source) = begin_owned_pane_read(&item, 4, &generation, true) else {
            panic!("expected PNG");
        };
        let (read, validation) = source.start().unwrap();
        assert_eq!(read.read().unwrap(), vec![1; 4]);
        assert_eq!(validation.validate(), Ok(()));
        let PaneClipboardOffer::Image(ImageFormat::Png, source) = begin_owned_pane_read(&item, 3, &generation, true) else {
            panic!("expected PNG");
        };
        assert!(matches!(source.start(), Err(PaneClipboardError::TooLarge)));
        let text = Rc::new(ClipboardItem { entries: vec!["a\r".to_owned().into(), "\nb".to_owned().into()] });
        let PaneClipboardOffer::Text(source) = begin_owned_pane_read(&text, 3, &generation, true) else {
            panic!("expected text");
        };
        assert!(matches!(source.start(), Err(PaneClipboardError::TooLarge)));
        let PaneClipboardOffer::Text(source) = begin_owned_pane_read(&text, 4, &generation, true) else {
            panic!("expected text");
        };
        assert_eq!(source.start().unwrap().0.read().unwrap(), b"a\nb");
    }

    struct TestState;
    wayland_client::delegate_noop!(TestState: ignore wl_registry::WlRegistry);
    wayland_client::delegate_noop!(TestState: ignore wl_data_device_manager::WlDataDeviceManager);
    wayland_client::delegate_noop!(TestState: ignore WlDataSource);

    #[test]
    fn pane_owned_write_echo_and_cancel_track_the_active_source_without_changing_the_cache() {
        let (connection, _peer) = test_connection();
        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let qh = connection.new_event_queue::<TestState>().handle();
        let registry = connection.display().get_registry(&qh, ());
        let manager: wl_data_device_manager::WlDataDeviceManager = registry.bind(1, 3, &qh, ());
        let first = manager.create_data_source(&qh, ());
        let second = manager.create_data_source(&qh, ());
        let mut clipboard = Clipboard::new(connection.clone(), event_loop.handle());
        let test_echo = |mimes: &[String]| DataOffer {
            inner: WlDataOffer::inert(connection.backend().downgrade()),
            mime_types: mimes.to_vec(),
        };
        let read_image = |clipboard: &Clipboard| {
            let PaneClipboardOffer::Image(ImageFormat::Png, source) = clipboard.begin_pane_read(4, false, true) else {
                panic!("expected PNG");
            };
            assert_eq!(source.start().unwrap().0.read().unwrap(), vec![1; 4]);
        };

        clipboard.set(owned_item());
        let marker = clipboard.set_owned_source(first.clone());
        clipboard.set_offer(Some(test_echo(&[clipboard.self_mime(), marker])));
        clipboard.cached_read = Some(ClipboardItem::new_string("cached URL".to_owned()));
        assert_eq!(clipboard.read().unwrap().text().as_deref(), Some("cached URL"));
        read_image(&clipboard);
        assert_eq!(clipboard.read().unwrap().text().as_deref(), Some("cached URL"));

        let PaneClipboardOffer::Image(_, source) = clipboard.begin_pane_read(4, true, true) else {
            panic!("expected PNG");
        };
        let (_, first_validation) = source.start().unwrap();
        clipboard.set(owned_item());
        let marker = clipboard.set_owned_source(second.clone());
        assert_eq!(first_validation.validate(), Err(PaneClipboardError::Changed));
        let PaneClipboardOffer::Image(_, source) = clipboard.begin_pane_read(4, true, true) else {
            panic!("expected PNG");
        };
        let (_, second_validation) = source.start().unwrap();
        clipboard.keyboard_focus_lost();
        clipboard.cancel_owned_source(&first);
        clipboard.set_offer(Some(test_echo(&[clipboard.self_mime(), marker])));
        assert_eq!(second_validation.validate(), Ok(()));
        read_image(&clipboard);
        assert_eq!(clipboard.read().unwrap(), owned_item());

        let PaneClipboardOffer::Image(_, source) = clipboard.begin_pane_read(4, true, true) else {
            panic!("expected PNG");
        };
        let (_, cancelled_validation) = source.start().unwrap();
        clipboard.cancel_owned_source(&second);
        assert_eq!(cancelled_validation.validate(), Err(PaneClipboardError::Changed));
        assert!(matches!(clipboard.begin_pane_read(4, true, true), PaneClipboardOffer::Empty));
    }

    #[test]
    fn pane_reuses_external_offer_after_same_client_keyboard_switch() {
        let (connection, _peer) = test_connection();
        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let mut clipboard = Clipboard::new(connection.clone(), event_loop.handle());
        let mut offer = DataOffer::new(WlDataOffer::inert(connection.backend().downgrade()));
        offer.add_mime_type("image/png".into());
        offer.add_mime_type("text/plain".into());
        clipboard.set_offer(Some(offer));
        let fake = fake_offer(&["text/plain"], b"before keyboard leave");
        let PaneClipboardOffer::Text(started) = select_pane_with_timeout(&fake, &clipboard.pane_generation) else {
            panic!("expected text");
        };
        let (read, validation) = started.start().unwrap();
        let PaneClipboardOffer::Text(queued) = select_pane_with_timeout(&fake, &clipboard.pane_generation) else {
            panic!("expected text");
        };

        clipboard.keyboard_focus_lost();
        assert!(matches!(clipboard.begin_pane_read(32, false, true), PaneClipboardOffer::Empty));

        // Enter for another surface of this client need not send Selection again.
        assert!(matches!(clipboard.begin_pane_read(32, true, true), PaneClipboardOffer::Image(ImageFormat::Png, _)));
        assert!(matches!(clipboard.begin_pane_read(32, true, false), PaneClipboardOffer::Text(_)));
        assert!(matches!(queued.start(), Err(PaneClipboardError::Changed)));
        assert_eq!(read.read().unwrap(), b"before keyboard leave");
        assert_eq!(validation.validate(), Err(PaneClipboardError::Changed));
    }

    #[test]
    fn pane_uses_fresh_selection_on_keyboard_return_from_another_client() {
        let (connection, _peer) = test_connection();
        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let mut clipboard = Clipboard::new(connection.clone(), event_loop.handle());
        let mut offer = DataOffer::new(WlDataOffer::inert(connection.backend().downgrade()));
        offer.add_mime_type("text/plain".into());
        clipboard.set_offer(Some(offer));
        assert!(matches!(clipboard.begin_pane_read(32, true, true), PaneClipboardOffer::Text(_)));
        clipboard.cached_read = Some(ClipboardItem::new_string("ordinary text".into()));

        clipboard.keyboard_focus_lost();
        assert!(matches!(clipboard.begin_pane_read(32, false, true), PaneClipboardOffer::Empty));
        assert_eq!(clipboard.read().unwrap().text().as_deref(), Some("ordinary text"));

        // An inter-client Enter is preceded by Selection, including when it is null.
        let mut replacement = DataOffer::new(WlDataOffer::inert(connection.backend().downgrade()));
        replacement.add_mime_type("image/png".into());
        clipboard.set_offer(Some(replacement));
        assert!(matches!(clipboard.begin_pane_read(32, false, true), PaneClipboardOffer::Empty));
        assert!(matches!(clipboard.begin_pane_read(32, true, true), PaneClipboardOffer::Image(ImageFormat::Png, _)));
        assert!(matches!(clipboard.begin_pane_read(32, true, false), PaneClipboardOffer::Empty));

        clipboard.keyboard_focus_lost();
        clipboard.set_offer(None);
        assert!(matches!(clipboard.begin_pane_read(32, true, true), PaneClipboardOffer::Empty));
    }

    #[test]
    fn pane_rejects_result_when_selection_is_replaced_mid_read() {
        let (connection, _peer) = test_connection();
        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let offer = WlDataOffer::inert(connection.backend().downgrade());
        let mut clipboard = Clipboard::new(connection, event_loop.handle());
        clipboard.set_offer(Some(DataOffer::new(offer)));
        let mut pipe = Pipe::new().unwrap();
        pipe.read.set_non_blocking(true).unwrap();
        pipe.write.write_all(b"data").unwrap();
        let (read, validation) = PaneClipboardSource::new(&clipboard.pane_generation, move || {
            Ok(PaneClipboardRead::pipe(pipe.read, 4, Instant::now() + Duration::from_secs(5), false))
        })
        .start()
        .unwrap();
        let (started, wait_started) = mpsc::channel();
        let worker = thread::spawn(move || {
            started.send(()).unwrap();
            read.read()
        });
        wait_started.recv().unwrap();
        clipboard.set_offer(None);
        drop(pipe.write);
        assert_eq!(worker.join().unwrap().unwrap(), b"data");
        assert_eq!(validation.validate(), Err(PaneClipboardError::Changed));
    }
}
