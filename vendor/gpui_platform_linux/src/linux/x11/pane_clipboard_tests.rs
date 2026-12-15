// Modified by the rex-ox project; see patches/README.md.

use std::{env, sync::OnceLock, thread};

use gpui::Image;
use x11rb::{
    protocol::xproto::{PROPERTY_NOTIFY_EVENT, PropertyNotifyEvent, SELECTION_NOTIFY_EVENT, SelectionRequestEvent},
    rust_connection::RustConnection,
};

use super::*;
use crate::linux::x11::clipboard::{
    Clipboard, ClipboardKind, Error as ClipboardError, WaitConfig, wait_for_clipboard_handovers,
};

const LIMIT: usize = 16 * 1024 * 1024;
// A reply page overlaps the assembled result until it is dropped.
const HELD_IMAGE_BOUND: usize = LIMIT + PAGE_BYTES;
static DISPLAY_LOCK: Mutex<()> = Mutex::new(());
static DISPLAY_KEEPALIVE: OnceLock<RustConnection> = OnceLock::new();

struct Lab {
    clipboard: Clipboard,
    display: String,
    atoms: Atoms,
    _lock: parking_lot::MutexGuard<'static, ()>,
}

impl Lab {
    fn new() -> Self {
        Self::configure(|display| Clipboard::new(display).unwrap())
    }

    fn configure(clipboard: impl FnOnce(&str) -> Clipboard) -> Self {
        let lock = DISPLAY_LOCK.lock();
        wait_for_clipboard_handovers();
        let display = env::var("REX_TEST_PANE_X11_DISPLAY").expect("set the display of a private Xvfb lab");
        let authority = env::var("XAUTHORITY").expect("set the private lab's XAUTHORITY");
        assert!(authority.ends_with("/xvfb.auth") && authority.contains("/rex-lab/"));
        // Xvfb resets when its last client disconnects, which can race the next test's setup.
        DISPLAY_KEEPALIVE.get_or_init(|| RustConnection::connect(Some(&display)).unwrap().0);
        let clipboard = clipboard(&display);
        let (_, _, atoms) = clipboard.pane_test_parts();
        Self { clipboard, display, atoms, _lock: lock }
    }

    fn start(&self, timeout: Duration) -> (Request, u64) {
        let (server, routes, atoms) = self.clipboard.pane_test_parts();
        Request::start(server, routes, atoms, LIMIT, Instant::now() + timeout).unwrap()
    }

    fn offer(&self, item: Option<&Rc<ClipboardItem>>) -> Offer {
        let Offer::Pending(pending) = self.clipboard.begin_pane_read(item, LIMIT, true) else { panic!() };
        let (probe, resolve) = pending.split();
        resolve(probe().unwrap())
    }

    fn read(&self, timeout: Duration) -> (Result<Option<Vec<u8>>>, Arc<Mutex<ReadStats>>) {
        let (request, fence) = self.start(timeout);
        let stats = request.stats.clone();
        let result = request.negotiate(fence, true).and_then(|choice| match choice {
            ChoiceKind::Empty => Ok(None),
            ChoiceKind::External { request, target, first } => request.read(target, first).map(Some),
            ChoiceKind::Owned(_) | ChoiceKind::UnsupportedImage => panic!("unexpected selection"),
        });
        (result, stats)
    }
}

#[derive(Clone, Copy)]
enum Answer {
    Refuse,
    Quiet,
    Atoms(usize, [Atom; 4]),
    Direct { atom: Atom, len: usize },
    Latin1,
    Incr { atom: Atom, hint: usize, len: usize, chunk: usize, delay: Duration, end: bool },
    Reclaim,
}

struct Owner {
    conn: Arc<RustConnection>,
    window: Window,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    requested: Arc<Mutex<Vec<Atom>>>,
    deletions: Arc<Mutex<usize>>,
}

impl Owner {
    fn start(lab: &Lab, answer: impl Fn(Atom) -> Answer + Send + 'static) -> Self {
        Self::with_stamps(lab, answer, |stamp, _| Some(stamp))
    }

    fn with_stamps(
        lab: &Lab,
        answer: impl Fn(Atom) -> Answer + Send + 'static,
        stamp_override: impl Fn(u32, usize) -> Option<u32> + Send + 'static,
    ) -> Self {
        Self::with_selection(lab, lab.atoms.CLIPBOARD, answer, stamp_override)
    }

    fn with_selection(
        lab: &Lab,
        selection: Atom,
        answer: impl Fn(Atom) -> Answer + Send + 'static,
        stamp_override: impl Fn(u32, usize) -> Option<u32> + Send + 'static,
    ) -> Self {
        let (conn, screen) = RustConnection::connect(Some(&lab.display)).unwrap();
        let conn = Arc::new(conn);
        let window = window(&conn, screen, EventMask::PROPERTY_CHANGE);
        let atoms = lab.atoms;
        conn.change_property8(PropMode::REPLACE, window, atoms.TIMESTAMP, AtomEnum::STRING, b"").unwrap();
        conn.flush().unwrap();
        let Event::PropertyNotify(event) = conn.wait_for_event().unwrap() else { panic!("missing fixture clock") };
        let stamp = event.time;
        conn.set_selection_owner(window, selection, stamp).unwrap().check().unwrap();
        assert_eq!(conn.get_selection_owner(selection).unwrap().reply().unwrap().owner, window);
        let stop = Arc::new(AtomicBool::new(false));
        let requested = Arc::new(Mutex::new(Vec::new()));
        let deletions = Arc::new(Mutex::new(0));
        let thread = thread::spawn({
            let (conn, stop, requested, deletions) = (conn.clone(), stop.clone(), requested.clone(), deletions.clone());
            move || {
                let mut streaming = None;
                let mut stamp_requests = 0;
                while !stop.load(Ordering::Acquire) {
                    match conn.poll_for_event().unwrap() {
                        Some(Event::SelectionRequest(r)) => {
                            if r.target == atoms.TIMESTAMP {
                                stamp_requests += 1;
                                let result = stamp_override(stamp, stamp_requests);
                                if let Some(stamp) = result {
                                    conn.change_property32(
                                        PropMode::REPLACE,
                                        r.requestor,
                                        r.property,
                                        AtomEnum::INTEGER,
                                        &[stamp],
                                    )
                                    .unwrap();
                                }
                                notify(&conn, r, result.is_some());
                                continue;
                            }
                            requested.lock().push(r.target);
                            match answer(r.target) {
                                Answer::Refuse => notify(&conn, r, false),
                                Answer::Quiet => {}
                                Answer::Atoms(n, prefix) => {
                                    let mut list = vec![atoms.TARGETS; n];
                                    for (dst, src) in list.iter_mut().zip(prefix) {
                                        *dst = src;
                                    }
                                    conn.change_property32(
                                        PropMode::REPLACE,
                                        r.requestor,
                                        r.property,
                                        AtomEnum::ATOM,
                                        &list,
                                    )
                                    .unwrap();
                                    notify(&conn, r, true);
                                }
                                Answer::Direct { atom, len } => {
                                    conn.change_property8(
                                        PropMode::REPLACE,
                                        r.requestor,
                                        r.property,
                                        atom,
                                        &vec![37; len],
                                    )
                                    .unwrap();
                                    notify(&conn, r, true);
                                }
                                Answer::Latin1 => {
                                    conn.change_property8(
                                        PropMode::REPLACE,
                                        r.requestor,
                                        r.property,
                                        atoms.STRING,
                                        &[b'a', 0xe9],
                                    )
                                    .unwrap();
                                    notify(&conn, r, true);
                                }
                                Answer::Incr { atom, hint, len, chunk, delay, end } => {
                                    conn.change_window_attributes(
                                        r.requestor,
                                        &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                                            .event_mask(EventMask::PROPERTY_CHANGE),
                                    )
                                    .unwrap();
                                    conn.change_property32(
                                        PropMode::REPLACE,
                                        r.requestor,
                                        r.property,
                                        atoms.INCR,
                                        &[hint.try_into().unwrap()],
                                    )
                                    .unwrap();
                                    streaming = Some((r, atom, len, chunk, delay, end));
                                    notify(&conn, r, true);
                                }
                                Answer::Reclaim => {
                                    reclaim(&conn, window, selection);
                                    notify(&conn, r, false);
                                }
                            }
                        }
                        Some(Event::PropertyNotify(event)) if event.state == Property::DELETE => {
                            if let Some((r, atom, remaining, chunk, delay, end)) = streaming
                                && event.window == r.requestor
                                && event.atom == r.property
                            {
                                *deletions.lock() += 1;
                                let size = remaining.min(chunk);
                                if size != 0 || end {
                                    thread::sleep(delay);
                                    conn.change_property8(
                                        PropMode::REPLACE,
                                        r.requestor,
                                        r.property,
                                        atom,
                                        &vec![37; size],
                                    )
                                    .unwrap();
                                    conn.flush().unwrap();
                                    streaming = (size != 0).then_some((r, atom, remaining - size, chunk, delay, end));
                                }
                            }
                        }
                        None => thread::sleep(Duration::from_millis(1)),
                        _ => {}
                    }
                }
            }
        });
        Self { conn, window, stop, thread: Some(thread), requested, deletions }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
        self.conn.destroy_window(self.window).unwrap().check().unwrap();
    }
}

fn window(conn: &RustConnection, screen: usize, events: EventMask) -> Window {
    let window = conn.generate_id().unwrap();
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        conn.setup().roots[screen].root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::COPY_FROM_PARENT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new().event_mask(events),
    )
    .unwrap()
    .check()
    .unwrap();
    window
}

fn notify(conn: &RustConnection, r: SelectionRequestEvent, success: bool) {
    conn.send_event(
        false,
        r.requestor,
        EventMask::NO_EVENT,
        SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: r.time,
            requestor: r.requestor,
            selection: r.selection,
            target: r.target,
            property: if success { r.property } else { NONE },
        },
    )
    .unwrap();
    conn.flush().unwrap();
}

fn reclaim(conn: &RustConnection, window: Window, selection: Atom) {
    conn.set_selection_owner(NONE, selection, 0u32).unwrap();
    conn.set_selection_owner(window, selection, 0u32).unwrap().check().unwrap();
}

fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "fixture did not observe an event");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_text_only_rejects_owner_change_during_negotiation() {
    let lab = Lab::new();
    let a = lab.atoms;
    let owner = Owner::start(&lab, |_| Answer::Quiet);
    let (request, fence) = lab.start(Duration::from_secs(3));
    thread::scope(|scope| {
        let probe = scope.spawn(move || request.negotiate(fence, false));
        until(|| owner.requested.lock().contains(&a.TARGETS));
        let replacement = Owner::start(&lab, move |atom| match atom {
            t if t == a.TARGETS => Answer::Atoms(2, [a.PNG__MIME, a.UTF8_STRING, 0, 0]),
            t => Answer::Direct { atom: t, len: 3 },
        });
        assert!(matches!(probe.join().unwrap(), Err(Error::Changed)));
        let (request, fence) = lab.start(Duration::from_secs(3));
        let ChoiceKind::External { request, target, first } = request.negotiate(fence, false).unwrap() else { panic!() };
        assert_eq!(request.read(target, first), Ok(vec![37; 3]));
        assert_eq!(*replacement.requested.lock(), [a.TARGETS, a.UTF8_STRING]);
    });
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_text_incr_stops_acknowledging_at_the_byte_limit() {
    let lab = Lab::new();
    let a = lab.atoms;
    for (hint, len, consumed) in [(LIMIT, LIMIT, LIMIT), (LIMIT + 1, LIMIT + 1, 0), (1, LIMIT + 1, LIMIT)] {
        let owner = Owner::start(&lab, move |target| {
            if target == a.TARGETS {
                Answer::Atoms(1, [a.UTF8_STRING; 4])
            } else {
                Answer::Incr { atom: a.UTF8_STRING, hint, len, chunk: PAGE_BYTES, delay: Duration::ZERO, end: true }
            }
        });
        let (result, stats) = lab.read(Duration::from_secs(5));
        assert_eq!(result.map(|bytes| bytes.unwrap().len()), if len == LIMIT { Ok(LIMIT) } else { Err(Error::TooLarge) });
        let deletes = *owner.deletions.lock();
        assert_eq!(deletes, if hint > LIMIT { 0 } else { 1 + consumed / PAGE_BYTES });
        assert!(stats.lock().peak <= LIMIT + PAGE_BYTES);
    }
}

#[test]
fn latin1_normalization_checks_the_utf8_budget() {
    assert_eq!(latin1_to_utf8(vec![b'a', 0xe9], 3), Ok("aé".as_bytes().to_vec()));
    assert_eq!(latin1_to_utf8(vec![b'a', 0xe9], 2), Err(Error::TooLarge));
}

fn ordinary(lab: &Lab, selection: ClipboardKind, text: &str) {
    lab.clipboard.set_text(text.into(), selection, WaitConfig::None).unwrap();
    assert_eq!(lab.clipboard.get_any(selection).unwrap().text().as_deref(), Some(text));
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_priority_self_owned_and_ordinary() {
    let lab = Lab::new();
    let a = lab.atoms;
    {
        let owner = Owner::start(&lab, move |target| match target {
            t if t == a.TARGETS => Answer::Atoms(4, [a.UTF8_STRING, a.GIF__MIME, a.JPEG_MIME, a.PNG__MIME]),
            t if t == a.PNG__MIME => Answer::Direct { atom: t, len: 7 },
            _ => Answer::Refuse,
        });
        assert_eq!(lab.read(Duration::from_secs(3)).0, Ok(Some(vec![37; 7])));
        assert_eq!(*owner.requested.lock(), [a.TARGETS, a.PNG__MIME]);
        let ordinary = lab.clipboard.get_any(ClipboardKind::Clipboard).unwrap();
        assert!(matches!(&ordinary.entries[0], ClipboardEntry::Image(image) if image.bytes == vec![37; 7]));
    }
    ordinary(&lab, ClipboardKind::Primary, "primary");
    ordinary(&lab, ClipboardKind::Clipboard, "clipboard");
    let mut item = ClipboardItem::new_string("text".into());
    item.entries.extend(
        [ImageFormat::Gif, ImageFormat::Png, ImageFormat::Jpeg]
            .map(|format| ClipboardEntry::Image(Image { format, bytes: vec![5, 7], id: 0 })),
    );
    let item = Rc::new(item);
    let Offer::Pending(pending) = lab.clipboard.begin_pane_read(Some(&item), LIMIT, true) else { panic!() };
    let (probe, resolve) = pending.split();
    let Offer::Image(ImageFormat::Png, source) = resolve(probe().unwrap()) else { panic!() };
    let (read, validation) = source.start().unwrap();
    assert_eq!(read.read(), Ok(vec![5, 7]));
    validation.validate().unwrap();
    drop(item);
    assert_eq!(validation.validate(), Err(Error::Changed));
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_primary_requests_only_text() {
    let lab = Lab::new();
    let a = lab.atoms;
    let cases: [(&str, &[Atom], Option<_>); 5] = [
        ("image first", &[a.PNG__MIME, a.UTF8_STRING], Some((a.UTF8_STRING, "%%%"))),
        ("text first", &[a.UTF8_STRING, a.PNG__MIME], Some((a.UTF8_STRING, "%%%"))),
        ("text only", &[a.UTF8_STRING], Some((a.UTF8_STRING, "%%%"))),
        ("image only", &[a.PNG__MIME], None),
        ("Latin-1", &[a.STRING], Some((a.STRING, "aé"))),
    ];
    for (name, targets, text) in cases {
        let mut prefix = [NONE; 4];
        prefix[..targets.len()].copy_from_slice(targets);
        let targets = targets.len();
        let owner = Owner::with_selection(
            &lab,
            a.PRIMARY,
            move |target| {
                if target == a.TARGETS {
                    Answer::Atoms(targets, prefix)
                } else if target == a.STRING && prefix.contains(&target) {
                    Answer::Latin1
                } else if prefix[..targets].contains(&target) {
                    Answer::Direct { atom: target, len: 3 }
                } else {
                    Answer::Refuse
                }
            },
            |stamp, _| Some(stamp),
        );
        let result = lab.clipboard.get_any(ClipboardKind::Primary);
        let requests = owner.requested.lock();
        if let Some((atom, expected)) = text {
            assert_eq!(result.unwrap().text().as_deref(), Some(expected), "{name}");
            assert_eq!(*requests, [a.TARGETS, atom], "{name}");
        } else {
            assert!(matches!(result, Err(ClipboardError::ContentNotAvailable)), "{name}");
            assert!(!requests.contains(&a.PNG__MIME), "{name}: {requests:?}");
        }
    }
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_unsupported_image_only_offer_does_not_fetch_image_bytes() {
    let lab = Lab::new();
    let a = lab.atoms;
    for mime in [b"image/bmp".as_slice(), b"image/avif"] {
        let (conn, _) = RustConnection::connect(Some(&lab.display)).unwrap();
        let image = conn.intern_atom(false, mime).unwrap().reply().unwrap().atom;
        let owner = Owner::start(&lab, move |target| {
            assert_eq!(target, a.TARGETS);
            Answer::Atoms(1, [image; 4])
        });
        assert!(matches!(lab.offer(None), Offer::UnsupportedImage));
        assert_eq!(*owner.requested.lock(), [a.TARGETS]);
    }
    let owner = Owner::start(&lab, move |target| match target {
        t if t == a.TARGETS => Answer::Atoms(2, [a.BMP__MIME, a.STRING, NONE, NONE]),
        t if t == a.STRING => Answer::Latin1,
        _ => Answer::Refuse,
    });
    assert_eq!(lab.read(Duration::from_secs(3)).0, Ok(Some("aé".as_bytes().to_vec())));
    assert_eq!(*owner.requested.lock(), [a.TARGETS, a.STRING]);
    drop(owner);

    ordinary(&lab, ClipboardKind::Clipboard, "clipboard");
    let image = Image { format: ImageFormat::Bmp, bytes: vec![5, 7], id: 0 };
    let mut item = ClipboardItem::new_string(String::new());
    item.entries.push(ClipboardEntry::Image(image));
    assert!(matches!(lab.offer(Some(&Rc::new(item.clone()))), Offer::UnsupportedImage));
    item.entries.push(ClipboardEntry::String(gpui::ClipboardString::new("text".into())));
    assert!(matches!(lab.offer(Some(&Rc::new(item))), Offer::Text(_)));
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_targets_and_explicit_probe_refusals() {
    let lab = Lab::new();
    let a = lab.atoms;
    let run = |answer: Answer, expected, requests: &[Atom]| {
        let owner = Owner::start(&lab, move |target| {
            if target == a.TARGETS {
                answer
            } else if target == a.STRING {
                Answer::Latin1
            } else {
                Answer::Refuse
            }
        });
        assert_eq!(lab.read(Duration::from_secs(3)).0, expected);
        assert_eq!(owner.requested.lock().as_slice(), requests);
    };
    run(Answer::Atoms(0, [NONE; 4]), Ok(None), &[a.TARGETS]);
    run(Answer::Atoms(4097, [a.PNG__MIME; 4]), Err(Error::TooLarge), &[a.TARGETS]);
    run(Answer::Direct { atom: a.ATOM, len: 4 }, Err(Error::Read), &[a.TARGETS]);
    run(
        Answer::Refuse,
        Ok(Some("aé".as_bytes().to_vec())),
        &[
            a.TARGETS,
            a.PNG__MIME,
            a.JPEG_MIME,
            a.WEBP_MIME,
            a.GIF__MIME,
            a.UTF8_STRING,
            a.UTF8_MIME_0,
            a.UTF8_MIME_1,
            a.STRING,
        ],
    );
    let owner = Owner::start(&lab, move |target| match target {
        t if t == a.TARGETS => Answer::Refuse,
        t if t == a.PNG__MIME => Answer::Direct { atom: a.JPEG_MIME, len: 7 },
        _ => Answer::Latin1,
    });
    assert_eq!(lab.read(Duration::from_secs(3)).0, Err(Error::Read));
    assert_eq!(*owner.requested.lock(), [a.TARGETS, a.PNG__MIME]);
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_direct_pages_and_incr_budget() {
    let lab = Lab::new();
    let a = lab.atoms;
    let run = |name: &str, data: Answer, expected: Result<usize>, saw_page: bool| {
        let owner = Owner::start(
            &lab,
            move |target| {
                if target == a.TARGETS { Answer::Atoms(1, [a.PNG__MIME; 4]) } else { data }
            },
        );
        let (value, stats) = lab.read(Duration::from_secs(5));
        assert_eq!(
            value.map(|v| {
                let v = v.unwrap();
                assert!(v.iter().all(|&byte| byte == 37));
                v.len()
            }),
            expected,
            "{name}"
        );
        let stats = stats.lock();
        println!("{name}: GetProperty length words → count {:?}, peak={} bytes", stats.lengths, stats.peak);
        assert_eq!(stats.lengths.contains_key(&PAGE_WORDS), saw_page);
        assert!(stats.peak <= HELD_IMAGE_BOUND, "{name}: {} image bytes held", stats.peak);
        if let Ok(len) = expected {
            assert!(stats.peak >= len, "{name}: peak is smaller than the assembled payload");
        }
        if !saw_page {
            // Only the four-byte TARGETS value and its copy overlapped.
            assert_eq!(stats.peak, 8, "{name}: fetched image data unexpectedly");
        }
        *owner.deletions.lock()
    };
    let direct = 64 * 1024 + 7;
    run("direct with bytes_after", Answer::Direct { atom: a.PNG__MIME, len: direct }, Ok(direct), true);
    let stream = |hint, len, end| Answer::Incr {
        atom: a.PNG__MIME,
        hint,
        len,
        chunk: 128 * 1024 + 1,
        delay: Duration::ZERO,
        end,
    };
    assert!(run("limit - 1 honest", stream(LIMIT - 1, LIMIT - 1, true), Ok(LIMIT - 1), true) > 1);
    assert_eq!(run("oversized hint", stream(LIMIT + 1, 0, true), Err(Error::TooLarge), false), 0);
    assert!(run("low hint plus overflow", stream(0, LIMIT + 1, true), Err(Error::TooLarge), true) > 1);
    assert!(run("empty terminator", stream(0, 0, true), Ok(0), false) > 0);
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_exact_limit_counts_all_held_image_bytes() {
    let lab = Lab::new();
    let a = lab.atoms;
    let owner = Owner::start(&lab, move |target| {
        if target == a.TARGETS {
            Answer::Atoms(1, [a.PNG__MIME; 4])
        } else {
            Answer::Incr {
                atom: a.PNG__MIME,
                hint: 1,
                len: LIMIT,
                chunk: 128 * 1024 + 1,
                delay: Duration::ZERO,
                end: true,
            }
        }
    });
    let (value, stats) = lab.read(Duration::from_secs(5));
    let bytes = value.unwrap().unwrap();
    assert_eq!(bytes.len(), LIMIT);
    assert!(bytes.iter().all(|&byte| byte == 37));
    assert!(*owner.deletions.lock() > 1);
    let stats = stats.lock();
    println!("exact limit: GetProperty length words → count {:?}, peak={} bytes", stats.lengths, stats.peak);
    assert!(stats.lengths.contains_key(&PAGE_WORDS));
    assert!((LIMIT..=HELD_IMAGE_BOUND).contains(&stats.peak), "exact limit: {} image bytes held", stats.peak);
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_stall_slow_and_missing_terminator() {
    let lab = Lab::new();
    let a = lab.atoms;
    for (len, delay, end, duration, expected) in [
        (0, Duration::ZERO, false, 180, Err(Error::Read)),
        (LIMIT, Duration::ZERO, false, 1500, Err(Error::Read)),
        (70, Duration::from_millis(30), true, 600, Ok(Some(vec![37; 70]))),
        (512, Duration::from_millis(30), true, 150, Err(Error::Read)),
    ] {
        let owner = Owner::start(&lab, move |target| {
            if target == a.TARGETS {
                Answer::Atoms(1, [a.PNG__MIME; 4])
            } else {
                Answer::Incr {
                    atom: a.PNG__MIME,
                    hint: len,
                    len,
                    chunk: if len == LIMIT { 128 * 1024 } else { 17 },
                    delay,
                    end,
                }
            }
        });
        let (result, stats) = lab.read(Duration::from_millis(duration));
        assert_eq!(result, expected);
        if len == LIMIT {
            let peak = stats.lock().peak;
            assert!(peak <= HELD_IMAGE_BOUND, "missing terminator: {peak} image bytes held");
            assert!(*owner.deletions.lock() > 1, "the fixture did not stream image data");
        }
        assert!(*owner.deletions.lock() > 0);
    }
    let owner = Owner::start(&lab, |_| Answer::Quiet);
    assert_eq!(lab.read(Duration::from_millis(100)).0, Err(Error::Read));
    assert_eq!(*owner.requested.lock(), [a.TARGETS]);
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_reclaimed_owner_and_late_events() {
    let lab = Lab::new();
    let a = lab.atoms;
    let (_, routes, _) = lab.clipboard.pane_test_parts();
    assert!(routes.fixes);
    {
        let _owner = Owner::start(&lab, |_| Answer::Reclaim);
        assert_eq!(lab.read(Duration::from_secs(3)).0, Err(Error::Changed));
    }
    let owner = Owner::start(&lab, move |target| {
        if target == a.TARGETS {
            Answer::Atoms(1, [a.PNG__MIME; 4])
        } else {
            Answer::Direct { atom: a.PNG__MIME, len: 7 }
        }
    });
    let (request, fence) = lab.start(Duration::from_secs(3));
    let old_window = request.window;
    let ChoiceKind::External { request, target, first } = request.negotiate(fence, true).unwrap() else { panic!() };
    let previous = routes.generation();
    reclaim(&owner.conn, owner.window, a.CLIPBOARD);
    until(|| routes.generation() > previous);
    assert_eq!(request.read(target, first), Err(Error::Changed));
    assert!(!routes.routes.lock().contains_key(&old_window));
    let (request, fence) = lab.start(Duration::from_secs(3));
    assert_ne!(request.window, old_window);
    assert!(routes.route(
        &Event::SelectionNotify(SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: 0,
            requestor: old_window,
            selection: a.CLIPBOARD,
            target: a.TARGETS,
            property: NONE,
        }),
        0,
        0,
        &a
    ));
    assert!(routes.route(
        &Event::PropertyNotify(PropertyNotifyEvent {
            response_type: PROPERTY_NOTIFY_EVENT,
            sequence: 0,
            window: old_window,
            atom: a.REX_PANE_CLIPBOARD_DATA,
            time: 0,
            state: Property::NEW_VALUE,
        }),
        0,
        0,
        &a,
    ));
    let ChoiceKind::External { request, target, first } = request.negotiate(fence, true).unwrap() else { panic!() };
    let guard = request.guard().clone();
    assert_eq!(request.read(target, first), Ok(vec![37; 7]));
    let previous = routes.generation();
    reclaim(&owner.conn, owner.window, a.CLIPBOARD);
    until(|| routes.generation() > previous);
    assert_eq!(guard.check(), Err(Error::Changed));

    let (request, fence) = lab.start(Duration::from_secs(3));
    let ChoiceKind::External { request, target, .. } = request.negotiate(fence, true).unwrap() else { panic!() };
    let data = a.REX_PANE_CLIPBOARD_DATA;
    assert!(request.convert(target.atom, data).unwrap());
    let head = request.head(data, true).unwrap();
    assert_eq!(request.receive(head, DataType::Image(target.atom), LIMIT).unwrap().0, vec![37; 7]);
    reclaim(&owner.conn, owner.window, a.CLIPBOARD);
    assert_eq!(request.finish(), Err(Error::Changed));
    ordinary(&lab, ClipboardKind::Primary, "still served");
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_fallback_verifies_icccm_timestamp_before_and_after_conversions() {
    let lab = Lab::configure(|display| Clipboard::without_xfixes(display).unwrap());
    let a = lab.atoms;
    let (_, routes, _) = lab.clipboard.pane_test_parts();
    assert!(!routes.fixes);
    let reply = move |target| {
        if target == a.TARGETS {
            Answer::Atoms(1, [a.PNG__MIME; 4])
        } else {
            Answer::Direct { atom: a.PNG__MIME, len: 7 }
        }
    };
    {
        let owner = Owner::start(&lab, reply);
        assert_eq!(lab.read(Duration::from_secs(3)).0, Ok(Some(vec![37; 7])));
        assert_eq!(*owner.requested.lock(), [a.TARGETS, a.PNG__MIME]);
    }
    {
        let owner = Owner::with_stamps(&lab, reply, |_, _| None);
        assert_eq!(lab.read(Duration::from_secs(3)).0, Err(Error::Changed));
        assert!(owner.requested.lock().is_empty());
    }
    for (change_at, requests) in [(3, vec![a.TARGETS]), (5, vec![a.TARGETS, a.PNG__MIME])] {
        let owner = Owner::with_stamps(&lab, reply, move |stamp, n| {
            Some(if n >= change_at { stamp.wrapping_add(1) } else { stamp })
        });
        assert_eq!(lab.read(Duration::from_secs(3)).0, Err(Error::Changed));
        assert_eq!(*owner.requested.lock(), requests);
    }
}

#[test]
#[ignore = "requires the private Xvfb lab"]
fn x11_manager_handover_still_works() {
    let lab = Lab::new();
    let a = lab.atoms;
    let (conn, screen) = RustConnection::connect(Some(&lab.display)).unwrap();
    let window = window(&conn, screen, EventMask::NO_EVENT);
    conn.set_selection_owner(window, a.CLIPBOARD_MANAGER, 0u32).unwrap().check().unwrap();
    ordinary(&lab, ClipboardKind::Clipboard, "handover");
    let Lab { clipboard, _lock, .. } = lab;
    drop(clipboard);
    let mut handover = None;
    let mut got_bytes = false;
    until(|| {
        match conn.poll_for_event().unwrap() {
            Some(Event::SelectionRequest(event)) if event.target == a.SAVE_TARGETS => {
                handover = Some(event);
                conn.convert_selection(window, a.CLIPBOARD, a.UTF8_STRING, a.ARBOARD_CLIPBOARD, 0u32).unwrap();
                conn.flush().unwrap();
            }
            Some(Event::SelectionNotify(event)) if event.target == a.UTF8_STRING => {
                assert_ne!(event.property, NONE);
                let reply =
                    conn.get_property(true, window, event.property, a.UTF8_STRING, 0, 8).unwrap().reply().unwrap();
                assert_eq!(reply.value, b"handover");
                notify(&conn, handover.unwrap(), true);
                got_bytes = true;
            }
            _ => {}
        }
        got_bytes
    });
    wait_for_clipboard_handovers();
    drop(_lock);
}
