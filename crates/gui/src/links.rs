//! Links in terminal panes: OSC 8 hyperlinks and URLs written as plain
//! text, found under the pointer and opened with the desktop's handler.
//!
//! Web, mail and file links open directly. A link to any other scheme, such
//! as `ssh://`, launches whatever app the desktop registered for it, and any
//! program in a terminal can print one, so it opens only as Settings >
//! Terminal > Links that open apps allows: after asking, always, or never.

mod location;
pub(crate) use location::Location;

use std::{
    future::{Future, ready},
    hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState},
    ops::Range,
    sync::LazyLock,
    time::Instant,
};

use futures::future::Either;
use ghostty_vt::{
    Error, Terminal,
    screen::{Cell, CellWide, GridRef, Row},
    terminal::{Point, PointCoordinate},
};
use gpui_kit::{App, SharedString};
use url::Url;

use crate::settings::{CustomSchemes, LinkHandling};

/// Schemes a click may open. Anything else a program prints, such as a
/// `javascript:` or custom-handler link, stays inert.
const OPENABLE: &[&str] = &["http", "https", "file", "mailto"];

/// The one plain-text link without `//` after its scheme. Matched without
/// regard to case. Other `name:value` text is too often not a link to guess.
const MAILTO: &str = "mailto:";

/// Schemes no click opens, whatever the policy or the trusted links say:
/// they run script, read local or browser data, or address Rex itself.
const BLOCKED: &[&str] = &[
    "javascript",
    "vbscript",
    "data",
    "blob",
    "about",
    "view-source",
    "chrome",
    "chrome-extension",
    "resource",
    "jar",
    "intent",
    "rex",
];

/// The longest link to an app a click opens, in bytes. It bounds what the
/// consent prompt shows and what the trusted links file holds.
pub const MAX_CUSTOM_URI: usize = 2048;

/// Set to a file path, opening a link appends it there instead of launching
/// anything, so tests and headless runs can check what would have opened.
pub const OPEN_LOG_ENV: &str = "REX_GUI_OPEN_LOG";

/// The Rex documentation, which Help opens in the browser.
pub const REX_DOCS: &str = "https://www.superlogical.com/rex/docs";

/// Whether hovering over a cell should underline a link under `mode` and `ctrl`.
pub fn hover_active(mode: crate::settings::LinkHandling, ctrl: bool) -> bool {
    match mode {
        crate::settings::LinkHandling::CtrlClick => ctrl,
        crate::settings::LinkHandling::Click => true,
        crate::settings::LinkHandling::Off => false,
    }
}

/// Whether pressing the primary mouse button with `ctrl` should open a link immediately.
pub fn opens_on_press(mode: crate::settings::LinkHandling, ctrl: bool) -> bool {
    match mode {
        crate::settings::LinkHandling::CtrlClick | crate::settings::LinkHandling::Click => ctrl,
        crate::settings::LinkHandling::Off => false,
    }
}

/// Whether releasing an un-dragged click should open a link under `mode` and `shift`.
pub fn opens_on_click_release(mode: crate::settings::LinkHandling, shift: bool) -> bool {
    matches!(mode, crate::settings::LinkHandling::Click) && !shift
}

/// One character on screen: its text, the cell it starts in, and the
/// OSC 8 target it carries, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct Glyph {
    pub text: String,
    pub cell: usize,
    pub width: u8,
    pub uri: Option<String>,
}

/// A link found in a line of glyphs: the cells it covers, counted from the
/// line's first cell, and where it goes.
#[derive(Clone, Debug, PartialEq)]
struct Found {
    cells: Range<usize>,
    url: String,
    complete: bool,
    location: bool,
}

/// The link covering cell `at` of a line. An OSC 8 hyperlink wins over any
/// URL in the text, and the text under a hyperlink is never read as a URL,
/// since the program said where that text goes.
fn link_at(glyphs: &[Glyph], at: usize, cut_edges: impl FnOnce() -> (bool, bool)) -> Option<Found> {
    let i = glyphs.iter().position(|g| g.cell <= at && at < g.cell + usize::from(g.width))?;
    let cells = |a: usize, b: usize| glyphs[a].cell..glyphs[b].cell + usize::from(glyphs[b].width);
    if let Some(uri) = &glyphs[i].uri {
        let same = |g: &Glyph| g.uri.as_ref() == Some(uri);
        let first = glyphs[..i].iter().rposition(|g| !same(g)).map_or(0, |p| p + 1);
        let last = glyphs[i..].iter().position(|g| !same(g)).map_or(glyphs.len(), |p| i + p) - 1;
        return Some(Found { cells: cells(first, last), url: uri.clone(), complete: true, location: false });
    }
    let mut text = String::new();
    let mut starts = Vec::with_capacity(glyphs.len());
    for g in glyphs {
        starts.push(text.len());
        if g.uri.is_some() || g.text.is_empty() {
            text.push(' ');
        } else {
            text.push_str(&g.text);
        }
    }
    let url = url_at(&text, starts[i]);
    let location = url.is_none();
    let r = url.or_else(|| location::at(&text, starts[i]))?;
    let first = starts.partition_point(|&s| s < r.start);
    let last = starts.partition_point(|&s| s < r.end) - 1;
    let (cut_start, cut_end) = cut_edges();
    if location {
        // Never treat an OSC 8 boundary or a viewport edge as a word break.
        if (cut_start && r.start == 0)
            || (cut_end && r.end == text.len())
            || glyphs[first.saturating_sub(1)..(last + 2).min(glyphs.len())].iter().any(|g| g.uri.is_some())
        {
            return None;
        }
    }
    // Punctuation stripped by the URL scanner can still be part of a URL
    // that continues offscreen. Only a visible delimiter proves it ends here.
    let has_delimiter = |s: &str| s.chars().any(|c| !url_char(c));
    let complete = (!cut_start || has_delimiter(&text[..r.start])) && (!cut_end || has_delimiter(&text[r.end..]));
    Some(Found { cells: cells(first, last), url: text[r].to_owned(), complete, location })
}

/// The byte range of the URL in `text` that covers byte `at`.
pub fn url_at(text: &str, at: usize) -> Option<Range<usize>> {
    tokens(text).into_iter().find(|r| r.contains(&at))
}

/// The URLs written in `text`, in order: `scheme://…` and `mailto:…`, each
/// read from where its scheme starts. Every candidate is scanned once. A
/// token taken whole is never read again from inside, so `git+ssh://host`
/// is one link to an app rather than an `ssh://` one, and a token that
/// can't be a URL (its scheme starts with a digit, or it is glued to a
/// word) hides any URL inside it too.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let glued = |start: usize| text[..start].chars().next_back().is_some_and(char::is_alphanumeric);
    // (start, where the part after the scheme begins, whether it may be a URL)
    let mut found: Vec<(usize, usize, bool)> = Vec::new();
    for (sep, _) in text.match_indices("://") {
        let mut start = sep;
        while start > 0 && scheme_byte(bytes[start - 1]) {
            start -= 1;
        }
        if start == sep {
            continue;
        }
        let valid = bytes[start].is_ascii_alphabetic() && sep - start <= 64 && !glued(start);
        found.push((start, sep + 3, valid));
    }
    for (start, _) in text.to_ascii_lowercase().match_indices(MAILTO) {
        let before = text[..start].chars().next_back();
        let valid = !before.is_some_and(|c| c.is_alphanumeric() || (c.is_ascii() && scheme_byte(c as u8)));
        found.push((start, start + MAILTO.len(), valid));
    }
    found.sort_unstable();
    let mut out = Vec::new();
    let mut covered = 0;
    for (start, body, valid) in found {
        if start < covered {
            continue;
        }
        let end = url_end(text, start, body);
        if end <= body {
            continue;
        }
        covered = end;
        if valid {
            out.push(start..end);
        }
    }
    out
}

fn scheme_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
}

/// `url`'s scheme and what follows its colon, when the scheme is one a URI
/// may have: a letter, then up to 63 letters, digits, `+`, `-` or `.`.
fn split_scheme(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once(':')?;
    let first = scheme.bytes().next()?;
    (first.is_ascii_alphabetic() && scheme.len() <= 64 && scheme.bytes().all(scheme_byte)).then_some((scheme, rest))
}

/// Where a URL starting at `start` ends: the first character that can't be
/// in one, less punctuation that more likely closes the sentence or the
/// brackets around it.
fn url_end(text: &str, start: usize, body: usize) -> usize {
    let mut end = text[body..].char_indices().find(|&(_, c)| !url_char(c)).map_or(text.len(), |(i, _)| body + i);
    loop {
        let url = &text[start..end];
        let Some(last) = url.chars().next_back() else { break };
        let unbalanced = |open: char| url.matches(open).count() < url.matches(last).count();
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => unbalanced('('),
            ']' => unbalanced('['),
            _ => false,
        };
        if !trim || end <= body {
            break;
        }
        end -= last.len_utf8();
    }
    end
}

fn url_char(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_graphic() && !matches!(c, '<' | '>' | '"' | '\'' | '`' | '{' | '}' | '|' | '\\' | '^')
    } else {
        // Letters in an IRI, but not CJK punctuation, full-width brackets or
        // the box drawing a TUI frames its text with.
        c.is_alphanumeric()
    }
}

/// Whether a click may hand `url` to the desktop.
pub fn openable(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else { return false };
    !rest.is_empty()
        && OPENABLE.iter().any(|s| s.eq_ignore_ascii_case(scheme))
        && !url.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// `file://` URLs from this machine, which `ls --hyperlink` writes with the
/// host name, become `file:///path` so every handler takes them. Links
/// naming another host are left alone.
fn local_file(url: &str, host: &str) -> String {
    let Some(rest) = url.strip_prefix("file://").or_else(|| url.strip_prefix("FILE://")) else {
        return url.to_owned();
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if !authority.is_empty() && (authority.eq_ignore_ascii_case("localhost") || authority.eq_ignore_ascii_case(host)) {
        format!("file://{path}")
    } else {
        url.to_owned()
    }
}

/// Hands `url` to the desktop, or to the open log when one is set. Only
/// web, mail and file links open here; a link to an app opens only from a
/// click in a terminal, through [`open_terminal_custom`].
pub fn open(url: &str, cx: &App) -> bool {
    let Some(url) = direct_url(url) else { return false };
    log_open(&url).unwrap_or_else(|| {
        cx.open_url(&url);
        true
    })
}

pub(crate) fn open_with_result(url: &str, cx: &App) -> impl Future<Output = bool> + use<> {
    dispatch_with_result(direct_url(url).as_deref(), cx)
}

/// Hand the approved URI to the desktop exactly as it was checked and shown.
pub(crate) fn open_terminal_custom(uri: &CustomUri, cx: &App) -> impl Future<Output = bool> + use<> {
    dispatch_with_result(Some(uri.as_str()), cx)
}

fn direct_url(url: &str) -> Option<String> {
    if !openable(url) {
        return None;
    }
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    Some(local_file(url, host.trim()))
}

fn dispatch_with_result(url: Option<&str>, cx: &App) -> impl Future<Output = bool> + use<> {
    let Some(url) = url else { return Either::Left(ready(false)) };
    match log_open(url) {
        Some(logged) => Either::Left(ready(logged)),
        None => Either::Right(gpui_linux::open_url_with_result(cx, url)),
    }
}

fn log_open(url: &str) -> Option<bool> {
    use std::io::Write;
    let log = std::env::var_os(OPEN_LOG_ENV)?;
    Some(std::fs::OpenOptions::new().create(true).append(true).open(log).and_then(|mut f| writeln!(f, "{url}")).is_ok())
}

/// A link to an app that passed every check a click makes: a well-formed
/// absolute URI of at most [`MAX_CUSTOM_URI`] bytes, in URI characters only,
/// whose scheme is neither a direct one nor blocked. Only its scheme is
/// lowercased; the rest is kept byte for byte, since that is what the
/// prompt shows, the user trusts and the app receives.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CustomUri(String);

impl CustomUri {
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() > MAX_CUSTOM_URI {
            return None;
        }
        let (scheme, rest) = split_scheme(raw)?;
        if rest.trim_start_matches('/').is_empty()
            || OPENABLE.iter().chain(BLOCKED).any(|s| s.eq_ignore_ascii_case(scheme))
            || !raw.bytes().all(uri_byte)
            || !percent_triplets_ok(raw.as_bytes())
        {
            return None;
        }
        let scheme = scheme.to_ascii_lowercase();
        // The parse checks the structure; its normalized spelling is never used.
        if url::Url::parse(raw).ok()?.scheme() != scheme {
            return None;
        }
        Some(Self(format!("{scheme}:{rest}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The ASCII letters, digits and punctuation RFC 3986 allows in a URI.
fn uri_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b)
}

/// Every `%` starts two hex digits, and none of them encodes a control
/// character, which a handler might decode into its arguments.
fn percent_triplets_ok(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |b: u8| (b as char).to_digit(16);
            let (Some(hi), Some(lo)) = (bytes.get(i + 1).and_then(|&b| hex(b)), bytes.get(i + 2).and_then(|&b| hex(b)))
            else {
                return false;
            };
            let value = hi * 16 + lo;
            if value < 0x20 || value == 0x7f {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    true
}

/// What a link in terminal output is, once checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalTarget {
    /// Web, mail or file, which opens as it always has.
    Direct(String),
    Custom(CustomUri),
}

/// Checks a link found in terminal output. `None` for a link no click may
/// open: a blocked or malformed one, or a web, mail or file link that fails
/// the direct checks, which is invalid rather than a link to an app.
pub fn classify_terminal(url: &str) -> Option<TerminalTarget> {
    let (scheme, _) = split_scheme(url)?;
    if OPENABLE.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
        return openable(url).then(|| TerminalTarget::Direct(url.to_owned()));
    }
    CustomUri::parse(url).map(TerminalTarget::Custom)
}

/// Whether hovering may light a link: a link to an app stays plain text
/// while the policy never opens one.
pub fn shown(target: &TerminalTarget, policy: CustomSchemes) -> bool {
    !matches!(target, TerminalTarget::Custom(_)) || policy != CustomSchemes::NeverOpen
}

/// What a click on a checked link does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing: the click goes on as if no link were there.
    Block,
    Direct,
    /// Ask before opening this link to an app.
    Ask,
    /// Open this link to an app without asking.
    AllowedCustom,
}

/// The policy for a click. Turning link clicks off beats everything, and
/// Never Open beats a trusted link. `trusted` is asked only under Ask First,
/// so the trusted links are read only when they matter.
pub fn terminal_decision(
    target: &TerminalTarget,
    handling: LinkHandling,
    policy: CustomSchemes,
    trusted: impl FnOnce(&CustomUri) -> bool,
) -> Decision {
    if handling == LinkHandling::Off {
        return Decision::Block;
    }
    match target {
        TerminalTarget::Direct(_) => Decision::Direct,
        TerminalTarget::Custom(uri) => match policy {
            CustomSchemes::NeverOpen => Decision::Block,
            CustomSchemes::AlwaysOpen => Decision::AllowedCustom,
            CustomSchemes::AskFirst if trusted(uri) => Decision::AllowedCustom,
            CustomSchemes::AskFirst => Decision::Ask,
        },
    }
}

/// What Ctrl-hover can reveal without exposing any private parts of the URL.
pub fn web_origin_hint(url: &Url) -> Option<String> {
    (matches!(url.scheme(), "http" | "https") && url.has_host()).then(|| url.origin().ascii_serialization())
}

/// A short name for the place a link goes, for the chip that answers a click.
pub fn label(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    if let Some(addr) = url.strip_prefix("mailto:") {
        return addr.split('?').next().unwrap_or(addr).to_owned();
    }
    if url.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")) {
        let path = rest.find('/').map_or(rest, |i| &rest[i..]);
        return path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path).to_owned();
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.rsplit_once('@').map_or(host, |(_, h)| h).to_owned()
}

/// Rows of the viewport a link covers: row, first and last column.
pub type Rows = Vec<(u16, u16, u16)>;

/// A link lit under the pointer, or just opened.
#[derive(Clone, Debug)]
pub struct Hover {
    pub block: String,
    pub rows: Rows,
    pub url: String,
    pub since: Instant,
    pub site: Option<SharedString>,
}

/// The link under viewport cell (`x`, `y`) of `t`, if it can be opened
/// under `policy`, with the rows it covers. A soft-wrapped line is read
/// whole, as far as it shows in the viewport.
pub fn under(t: &Terminal, x: u16, y: u16, policy: CustomSchemes) -> Option<(Rows, String)> {
    under_in_view(t, x, y, policy, false)
}

struct ViewRows {
    height: u16,
    edge: Option<u32>,
    screen_top: Option<u32>,
}

impl ViewRows {
    fn new(t: &Terminal, edge: bool, advanced: bool) -> Option<Self> {
        let height = t.rows().ok()?;
        if !edge {
            return Some(Self { height, edge: None, screen_top: None });
        }
        let bar = t.scrollbar().ok()?;
        let top = u32::try_from(bar.offset.checked_sub(u64::from(advanced))?).ok()?;
        let after = top.checked_add(u32::from(height))?;
        let edge = (u64::from(after) < bar.total).then_some(after);
        Some(Self { height, edge, screen_top: advanced.then_some(top) })
    }

    fn point(&self, x: u16, y: u16) -> Option<Point> {
        match y.cmp(&self.height) {
            std::cmp::Ordering::Less => Some(match self.screen_top {
                Some(top) => Point::Screen(PointCoordinate { x, y: top.checked_add(u32::from(y))? }),
                None => Point::Viewport(PointCoordinate { x, y: u32::from(y) }),
            }),
            std::cmp::Ordering::Equal => Some(Point::Screen(PointCoordinate { x, y: self.edge? })),
            std::cmp::Ordering::Greater => None,
        }
    }
}

pub fn point_in_view(t: &Terminal, x: u16, y: u16, edge: bool) -> Option<Point> {
    ViewRows::new(t, edge, false)?.point(x, y)
}

pub fn under_in_view(t: &Terminal, x: u16, y: u16, policy: CustomSchemes, edge: bool) -> Option<(Rows, String)> {
    let (rows, found) = under_rows(t, x, y, policy, ViewRows::new(t, edge, false)?)?;
    found.complete.then_some((rows, found.url))
}

pub fn hover_in_view(
    t: &Terminal,
    x: u16,
    y: u16,
    policy: CustomSchemes,
    edge: bool,
) -> Option<(Rows, String, Option<SharedString>)> {
    let (rows, found) = under_rows(t, x, y, policy, ViewRows::new(t, edge, false)?)?;
    let site = if found.complete { Url::parse(&found.url).ok().as_ref().and_then(web_origin_hint) } else { None };
    Some((rows, found.url, site.map(Into::into)))
}

/// Identifies the painted fractional grid. A selection press in its extra
/// row advances the viewport by one, but release must look up the original
/// wrapped line, not just the part left in the aligned viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Projection {
    pub stamp: crate::term::ViewStamp,
    pub advanced: bool,
}

impl Projection {
    pub fn under(self, t: &Terminal, x: u16, y: u16, policy: CustomSchemes) -> Option<(Rows, String)> {
        let (mut rows, url) = under_projected(t, x, y, policy, self.advanced)?;
        if !self.stamp.fractional() {
            let height = t.rows().ok()?;
            rows.retain(|&(row, _, _)| row < height);
        }
        Some((rows, url))
    }
}

fn under_projected(t: &Terminal, x: u16, y: u16, policy: CustomSchemes, advanced: bool) -> Option<(Rows, String)> {
    let (mut rows, found) = under_rows(t, x, y, policy, ViewRows::new(t, true, advanced)?)?;
    if advanced {
        rows.retain_mut(|(row, _, _)| {
            let Some(current) = row.checked_sub(1) else { return false };
            *row = current;
            true
        });
    }
    found.complete.then_some((rows, found.url))
}

fn under_rows(t: &Terminal, x: u16, y: u16, policy: CustomSchemes, view: ViewRows) -> Option<(Rows, Found)> {
    let (cols, rows) = (t.cols().ok()?, view.height.saturating_add(u16::from(view.edge.is_some())));
    if x >= cols || y >= rows {
        return None;
    }
    let row_ref = |y| t.grid_ref(view.point(0, y)?).ok()?.row().ok();
    let mut top = y;
    while top > 0 && row_ref(top - 1).is_some_and(|r| r.is_wrapped().unwrap_or(false)) {
        top -= 1;
    }
    let mut bottom = y;
    while bottom + 1 < rows && row_ref(bottom).is_some_and(|r| r.is_wrapped().unwrap_or(false)) {
        bottom += 1;
    }
    let mut glyphs = Vec::new();
    for row in top..=bottom {
        for col in 0..cols {
            let at = view.point(col, row)?;
            let Ok(g) = t.grid_ref(at) else { continue };
            let cell = usize::from(row - top) * usize::from(cols) + usize::from(col);
            if let Some(glyph) = glyph(&g, cell) {
                glyphs.push(glyph);
            }
        }
    }
    let at = usize::from(y - top) * usize::from(cols) + usize::from(x);
    let cut_edges = || {
        (
            row_ref(top).and_then(|r| r.is_wrap_continuation().ok()).unwrap_or(true),
            row_ref(bottom).and_then(|r| r.is_wrapped().ok()).unwrap_or(true),
        )
    };
    let found = link_at(&glyphs, at, cut_edges)
        .filter(|f| f.location || classify_terminal(&f.url).is_some_and(|t| shown(&t, policy)))?;
    let cols = usize::from(cols);
    let mut out = Vec::new();
    let (mut start, end) = (found.cells.start, found.cells.end);
    while start < end {
        let row = start / cols;
        let last = (end - 1).min(row * cols + cols - 1);
        out.push((top + row as u16, (start % cols) as u16, (last % cols) as u16));
        start = last + 1;
    }
    Some((out, found))
}

/// Link inputs before paint drops concealed text and image placeholders.
/// The wrap flag also determines which neighboring rows can change a URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkRowFingerprint {
    digest: u64,
    pub wraps: bool,
}

impl LinkRowFingerprint {
    pub(crate) fn live(t: &Terminal, y: u16, cols: u16) -> Option<Self> {
        let grid = |x| t.grid_ref(Point::Viewport(PointCoordinate { x, y: u32::from(y) })).ok();
        let mut fingerprint = LinkRowHasher::new(grid(0)?.row().ok()?)?;
        let mut small = ['\0'; 8];
        let mut large = Vec::new();
        let mut text = String::new();
        for x in 0..cols {
            let g = grid(x)?;
            let cell = g.cell().ok()?;
            let width = match cell.wide().ok()? {
                CellWide::SpacerHead | CellWide::SpacerTail => continue,
                CellWide::Wide => 2,
                CellWide::Narrow => 1,
            };
            text.clear();
            if cell.has_text().ok()? {
                text.extend(read_with_scratch(&mut small, &mut large, |buf| g.graphemes(buf)).ok()?);
            }
            fingerprint.push(x, width, &text, Some(cell), || Some(g))?;
        }
        Some(fingerprint.finish())
    }
}

pub(crate) struct LinkRowHasher {
    hash: DefaultHasher,
    wraps: bool,
    has_links: bool,
    long_uri: Vec<u8>,
}

impl LinkRowHasher {
    pub(crate) fn new(row: Row) -> Option<Self> {
        // Terminal output controls the bytes, so use a process-local key.
        static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        Some(Self {
            hash: KEY.build_hasher(),
            wraps: row.is_wrapped().ok()?,
            has_links: row.has_hyperlink().ok()?,
            long_uri: Vec::new(),
        })
    }

    pub(crate) fn push<'t>(
        &mut self,
        col: u16,
        width: u16,
        text: &str,
        cell: Option<Cell>,
        grid: impl FnOnce() -> Option<GridRef<'t>>,
    ) -> Option<()> {
        // Only linked cells need a live grid lookup during row building.
        let mut small;
        let uri = if self.has_links && cell?.has_hyperlink().ok()? {
            small = [0; 256];
            let g = grid()?;
            read_with_scratch(&mut small, &mut self.long_uri, |buf| g.hyperlink_uri(buf)).ok()?
        } else {
            &[]
        };
        // Blank cells break a plain URL; wide spacers aren't recorded at all.
        (col, width, text, uri).hash(&mut self.hash);
        Some(())
    }

    pub(crate) fn finish(self) -> LinkRowFingerprint {
        LinkRowFingerprint { digest: self.hash.finish(), wraps: self.wraps }
    }
}

/// The glyph starting at a cell; `None` for the spacer cells a wide
/// character leaves behind it or at the end of a wrapped row.
fn glyph(g: &GridRef<'_>, cell: usize) -> Option<Glyph> {
    let c = g.cell().ok()?;
    let width = match c.wide().unwrap_or(CellWide::Narrow) {
        CellWide::SpacerTail | CellWide::SpacerHead => return None,
        CellWide::Wide => 2,
        CellWide::Narrow => 1,
    };
    let text = if c.has_text().unwrap_or(false) { graphemes(g) } else { String::new() };
    let uri = if c.has_hyperlink().unwrap_or(false) { hyperlink(g) } else { None };
    Some(Glyph { text, cell, width, uri })
}

fn graphemes(g: &GridRef<'_>) -> String {
    read_with_scratch(&mut ['\0'; 8], &mut Vec::new(), |buf| g.graphemes(buf))
        .map(|chars| chars.iter().collect())
        .unwrap_or_default()
}

fn hyperlink(g: &GridRef<'_>) -> Option<String> {
    let mut small = [0; 256];
    let mut large = Vec::new();
    let uri = read_with_scratch(&mut small, &mut large, |buf| g.hyperlink_uri(buf)).ok()?;
    (!uri.is_empty()).then(|| String::from_utf8_lossy(uri).into_owned())
}

fn read_with_scratch<'a, T: Copy + Default>(
    small: &'a mut [T],
    large: &'a mut Vec<T>,
    read: impl Fn(&mut [T]) -> Result<usize, Error>,
) -> Result<&'a [T], Error> {
    let n = match read(if large.is_empty() { small } else { large }) {
        Ok(n) => n,
        Err(Error::OutOfSpace { required }) => {
            large.resize(required, T::default());
            read(large)?
        }
        Err(err) => return Err(err),
    };
    Ok(if large.is_empty() { &small[..n] } else { &large[..n] })
}

#[cfg(test)]
mod tests {
    use ghostty_vt::terminal::Options;

    use super::*;

    /// Glyphs for plain text, one cell each, double-width for CJK.
    fn line(s: &str) -> Vec<Glyph> {
        let mut cell = 0;
        s.chars()
            .map(|c| {
                let width = if ('\u{3000}'..='\u{9fff}').contains(&c) || ('\u{ff00}'..='\u{ffef}').contains(&c) {
                    2
                } else {
                    1
                };
                let g = Glyph { text: c.to_string(), cell, width, uri: None };
                cell += usize::from(width);
                g
            })
            .collect()
    }

    fn url(s: &str) -> Option<String> {
        let lower = s.to_ascii_lowercase();
        let at = ["http", "file", "mailto"].iter().filter_map(|p| lower.find(p)).min()?;
        url_at(s, at).map(|r| s[r].to_owned())
    }

    #[test]
    fn trailing_punctuation_stays_with_the_sentence() {
        assert_eq!(url("see https://example.com."), Some("https://example.com".into()));
        assert_eq!(url("go to https://example.com/a?b=1, then"), Some("https://example.com/a?b=1".into()));
        assert_eq!(url("https://example.com/x!?"), Some("https://example.com/x".into()));
        assert_eq!(url("https://example.com:8080/"), Some("https://example.com:8080/".into()));
        assert_eq!(url("<https://example.com/a>"), Some("https://example.com/a".into()));
        assert_eq!(url("'https://example.com/q'"), Some("https://example.com/q".into()));
    }

    #[test]
    fn brackets_close_only_when_unbalanced() {
        assert_eq!(url("(see https://example.com/a)"), Some("https://example.com/a".into()));
        assert_eq!(
            url("https://en.wikipedia.org/wiki/Rust_(language)"),
            Some("https://en.wikipedia.org/wiki/Rust_(language)".into())
        );
        assert_eq!(
            url("(https://en.wikipedia.org/wiki/Rust_(language))."),
            Some("https://en.wikipedia.org/wiki/Rust_(language)".into())
        );
        assert_eq!(url("[https://example.com/[1]]"), Some("https://example.com/[1]".into()));
    }

    #[test]
    fn a_url_is_read_from_where_its_scheme_starts() {
        assert_eq!(url("file:///etc/hosts"), Some("file:///etc/hosts".into()));
        assert_eq!(url("mailto:a@b.org"), Some("mailto:a@b.org".into()));
        assert_eq!(url("HTTPS://EXAMPLE.COM"), Some("HTTPS://EXAMPLE.COM".into()));
        assert_eq!(url_at("https:// nothing", 0), None);
        // A word glued to a direct scheme makes it another scheme, read
        // whole, never the https:// link inside it.
        assert_eq!(url_at("xhttps://example.com", 2), Some(0..20));
        assert_eq!(url_at("xhttps://example.com", 10), Some(0..20));
        assert_eq!(url_at("ftp://example.com", 0), Some(0..17));
        assert_eq!(url_at("go git+ssh://host/repo now", 12).map(|r| r.start), Some(3));
    }

    #[test]
    fn a_token_that_is_not_a_url_hides_what_is_inside_it() {
        // A scheme can't start with a digit, so the whole token is refused.
        assert_eq!(url_at("1ssh://host/https://example.com", 20), None);
        assert_eq!(url_at("1ssh://host/https://example.com", 2), None);
        // Glued to a word in another script.
        assert_eq!(url_at("日ssh://host", 4), None);
        assert_eq!(url_at("xmailto:a@b.org", 3), None);
        assert_eq!(url_at("a-mailto:a@b.org", 4), None);
        // A mailto: inside a URL is part of it.
        let s = "https://example.com/?to=mailto:a@b.org";
        assert_eq!(url_at(s, 30), Some(0..s.len()));
        // Bare name:value text is never guessed at.
        assert_eq!(url_at("rex-fixture:example", 3), None);
        assert_eq!(url_at("see rex-fixture://example.invalid/a.", 8), Some(4..35));
    }

    #[test]
    fn the_url_must_cover_the_pointer() {
        let s = "a https://one.example b https://two.example";
        assert_eq!(url_at(s, 0), None);
        assert_eq!(url_at(s, 2), Some(2..21));
        assert_eq!(url_at(s, 22), None);
        assert_eq!(url_at(s, 30).map(|r| &s[r]), Some("https://two.example"));
    }

    #[test]
    fn wide_characters_end_a_url_and_keep_their_columns() {
        let g = line("漢字 https://example.com/路径。次");
        // 漢字 take cells 0-3, the space 4, the URL starts at cell 5.
        let found = link_at(&g, 7).unwrap();
        assert_eq!(found.url, "https://example.com/路径");
        // "https://example.com/" is 20 cells and 路径 four more.
        assert_eq!(found.cells, 5..29);
        // The second cell of a wide character is part of it.
        assert_eq!(link_at(&g, 28).map(|f| f.cells), Some(5..29));
        assert_eq!(link_at(&g, 29), None);
        assert_eq!(link_at(&g, 1), None);
        let framed = line("│https://example.com│");
        assert_eq!(link_at(&framed, 3).map(|f| f.url), Some("https://example.com".into()));
    }

    #[test]
    fn a_hyperlink_wins_over_the_text_it_shows() {
        let mut g = line("open https://shown.example now");
        for gl in &mut g[5..26] {
            gl.uri = Some("https://real.example/".into());
        }
        let found = link_at(&g, 10).unwrap();
        assert_eq!((found.url.as_str(), found.cells.clone()), ("https://real.example/", 5..26));
        // Unlinked neighbours never read hyperlinked text as part of a URL.
        let mut g = line("xx https://plain.example/path");
        for gl in &mut g[3..8] {
            gl.uri = Some("https://elsewhere.example".into());
        }
        assert_eq!(link_at(&g, 12), None);
        let mut g = line("docs and more");
        for gl in &mut g[0..4] {
            gl.uri = Some("https://docs.example".into());
        }
        assert_eq!(link_at(&g, 2).map(|f| f.cells), Some(0..4));
        assert_eq!(link_at(&g, 6), None);
    }

    #[test]
    fn only_safe_schemes_open() {
        assert!(openable("https://example.com"));
        assert!(openable("HTTP://example.com"));
        assert!(openable("file:///tmp/x"));
        assert!(openable("mailto:a@b.org"));
        assert!(!openable("javascript:alert(1)"));
        assert!(!openable("ssh://host"));
        assert!(!openable("https://exa mple.com"));
        assert!(!openable("https://example.com/\x07"));
        assert!(!openable("https:"));
        assert!(!openable("example.com"));
    }

    #[test]
    fn local_file_links_drop_the_host() {
        assert_eq!(local_file("file://box/home/a.txt", "box"), "file:///home/a.txt");
        assert_eq!(local_file("file://localhost/etc", "box"), "file:///etc");
        assert_eq!(local_file("file:///etc", "box"), "file:///etc");
        assert_eq!(local_file("file://other/etc", "box"), "file://other/etc");
        assert_eq!(local_file("https://box/etc", "box"), "https://box/etc");
    }

    #[test]
    fn web_origin_hints_show_only_the_ascii_site() {
        for (target, site) in [
            ("http://example.invalid/a#part", "http://example.invalid"),
            ("http://example.invalid:80/a", "http://example.invalid"),
            ("http://example.invalid:8080/a", "http://example.invalid:8080"),
            ("https://example.invalid:443/a", "https://example.invalid"),
            ("https://display.invalid@actual.example:8443/a?token=private", "https://actual.example:8443"),
            ("https://fake:secret@actual.example/a?token=private#part", "https://actual.example"),
            ("https://[2001:db8::1]:8443/a", "https://[2001:db8::1]:8443"),
            ("https://bücher.example/a", "https://xn--bcher-kva.example"),
        ] {
            assert_eq!(web_origin_hint(&Url::parse(target).unwrap()).as_deref(), Some(site), "{target}");
        }
    }

    #[test]
    fn non_web_links_have_no_site_hint() {
        for target in [
            "file:///notes.md",
            "mailto:a@example.invalid",
            "ssh://example.invalid/a",
            "ftp://example.invalid/a",
            "blob:https://example.invalid/a",
        ] {
            assert_eq!(web_origin_hint(&Url::parse(target).unwrap()), None, "{target}");
        }
    }

    #[test]
    fn labels_name_the_destination() {
        assert_eq!(label("https://user@example.com:8/a?b"), "example.com:8");
        assert_eq!(label("mailto:a@b.org?subject=x"), "a@b.org");
        assert_eq!(label("file:///home/a/notes.md"), "notes.md");
        assert_eq!(label("file://box/"), "/");
    }

    fn link_at(glyphs: &[Glyph], at: usize) -> Option<Found> {
        super::link_at(glyphs, at, || (false, false))
    }

    fn terminal(cols: u16, bytes: &[u8]) -> Terminal {
        let mut t = Terminal::new(Options { cols, rows: 4, max_scrollback: 10 }).unwrap();
        t.vt_write(bytes);
        t
    }

    #[test]
    fn plain_source_locations_wrap_and_never_replace_an_osc8_target() {
        let t = terminal(10, "go src/工作.rs:4:8.".as_bytes());
        let policy = CustomSchemes::NeverOpen;
        for (x, y) in [(3, 0), (8, 0), (2, 1), (8, 1)] {
            let (rows, text) = under(&t, x, y, policy).unwrap();
            assert_eq!(text, "src/工作.rs:4:8");
            assert_eq!(rows, vec![(0, 3, 9), (1, 0, 8)]);
        }
        let t = terminal(40, b"\x1b]8;;https://example.invalid/\x07src/a.c:3\x1b]8;;\x07");
        assert_eq!(under(&t, 1, 0, policy).unwrap().1, "https://example.invalid/");
        let t = terminal(40, b"\x1b]8;;src/a.c:3\x07src/a.c:3\x1b]8;;\x07");
        assert_eq!(under(&t, 1, 0, policy), None);
        let t = terminal(40, b"\x1b]8;;https://example.invalid/\x07label\x1b]8;;\x07src/a.c:3");
        assert_eq!(under(&t, 6, 0, policy), None);
    }

    #[test]
    fn a_url_wrapped_across_rows_is_found_whole() {
        let t = terminal(16, b"go https://example.com/long/path ok");
        let (rows, url) = under(&t, 2, 1, CustomSchemes::AskFirst).unwrap();
        assert_eq!(url, "https://example.com/long/path");
        assert_eq!(rows, vec![(0, 3, 15), (1, 0, 15)]);
        assert_eq!(under(&t, 0, 0, CustomSchemes::AskFirst), None);
        assert_eq!(under(&t, 1, 2, CustomSchemes::AskFirst), None);
    }

    #[test]
    fn loopback_targets_survive_wraps_and_override_osc8_labels() {
        let t = terminal(16, b"go http://localhost:5173/ready ok");
        let (rows, url) = under(&t, 2, 1, CustomSchemes::AskFirst).unwrap();
        assert_eq!(url, "http://localhost:5173/ready");
        assert_eq!(rows, [(0, 3, 15), (1, 0, 13)]);

        let t = terminal(40, b"\x1b]8;;https://[::1]:5173/ready\x1b\\https://label.invalid/a\x1b]8;;\x1b\\");
        assert_eq!(under(&t, 3, 0, CustomSchemes::AskFirst).unwrap().1, "https://[::1]:5173/ready");
    }

    #[test]
    fn a_clipped_wrap_does_not_turn_an_inner_url_into_a_site_hint() {
        let mut t = Terminal::new(Options { cols: 64, rows: 2, max_scrollback: 10 }).unwrap();
        let path = format!("https://outer.example/{}", "x".repeat(42));
        assert_eq!(path.len(), 64);
        t.vt_write(format!("{path}https://inner.example/a https://independent.example\r\nend").as_bytes());
        let policy = CustomSchemes::AskFirst;
        let (_, url, site) = hover_in_view(&t, 0, 0, policy, false).unwrap();
        assert_eq!(url, "https://inner.example/a");
        assert_eq!(site, None);
        assert_eq!(under_in_view(&t, 0, 0, policy, false), None);
        let (_, _, site) = hover_in_view(&t, 30, 0, policy, false).unwrap();
        assert_eq!(site.as_deref(), Some("https://independent.example"));
        assert_eq!(under_in_view(&t, 30, 0, policy, false).unwrap().1, "https://independent.example");
    }

    #[test]
    fn a_cut_end_before_a_delimiter_disqualifies_plain_text_even_after_trimming() {
        use ghostty_vt::terminal::ScrollViewport;

        let mut t = Terminal::new(Options { cols: 20, rows: 2, max_scrollback: 10 }).unwrap();
        t.vt_write(b"first\r\n       https://u.io.@actual.example/a");
        t.scroll_viewport(ScrollViewport::Top);
        let policy = CustomSchemes::AskFirst;
        let (_, url, site) = hover_in_view(&t, 10, 1, policy, false).unwrap();
        assert_eq!(url, "https://u.io");
        assert_eq!(site, None);
        assert_eq!(under_in_view(&t, 10, 1, policy, false), None);
        assert_eq!(under_projected(&t, 10, 1, policy, false).unwrap().1, "https://u.io.@actual.example/a");
        let (_, _, site) = hover_in_view(&t, 10, 1, policy, true).unwrap();
        assert_eq!(site.as_deref(), Some("https://actual.example"));
    }

    #[test]
    fn an_osc8_label_can_cross_a_viewport_edge_without_cutting_its_url() {
        use ghostty_vt::terminal::ScrollViewport;

        let mut t = Terminal::new(Options { cols: 8, rows: 2, max_scrollback: 10 }).unwrap();
        t.vt_write(b"first\r\n\x1b]8;;https://actual.example/path\x1b\\Read the notes\x1b]8;;\x1b\\");
        t.scroll_viewport(ScrollViewport::Top);
        let (_, _, site) = hover_in_view(&t, 0, 1, CustomSchemes::AskFirst, false).unwrap();
        assert_eq!(site.as_deref(), Some("https://actual.example"));
        assert_eq!(under_in_view(&t, 0, 1, CustomSchemes::AskFirst, false).unwrap().1, "https://actual.example/path");
    }

    #[test]
    fn clipped_custom_link_is_not_an_activation_target() {
        use ghostty_vt::terminal::ScrollViewport;

        let mut t = Terminal::new(Options { cols: 20, rows: 2, max_scrollback: 10 }).unwrap();
        t.vt_write(b"first\r\n       x-app://host/path/continues");
        t.scroll_viewport(ScrollViewport::Top);
        let policy = CustomSchemes::AskFirst;
        assert!(hover_in_view(&t, 10, 1, policy, false).is_some());
        assert_eq!(under_in_view(&t, 10, 1, policy, false), None);
        assert_eq!(under_in_view(&t, 10, 1, policy, true).unwrap().1, "x-app://host/path/continues");
        t.scroll_viewport(ScrollViewport::Delta(1));
        assert_eq!(under_projected(&t, 10, 1, policy, true).unwrap().1, "x-app://host/path/continues");
    }

    #[test]
    fn a_fractional_projection_does_not_activate_a_still_clipped_link() {
        use ghostty_vt::terminal::ScrollViewport;

        let mut t = Terminal::new(Options { cols: 20, rows: 2, max_scrollback: 10 }).unwrap();
        t.vt_write(format!("first\r\n       x-app://host/{}", "a".repeat(70)).as_bytes());
        t.scroll_viewport(ScrollViewport::Top);
        let policy = CustomSchemes::AskFirst;
        assert_eq!(under_in_view(&t, 10, 1, policy, true), None);
        t.scroll_viewport(ScrollViewport::Delta(1));
        assert_eq!(under_projected(&t, 10, 1, policy, true), None);
    }

    #[test]
    fn a_wide_character_pushed_to_the_next_row_stays_in_the_url() {
        // 漢 doesn't fit in the last column, which becomes a spacer the
        // underline runs through to the next row.
        let t = terminal(10, "https://a漢b c".as_bytes());
        let (rows, url) = under(&t, 0, 1, CustomSchemes::AskFirst).unwrap();
        assert_eq!(url, "https://a漢b");
        assert_eq!(rows, vec![(0, 0, 9), (1, 0, 2)]);
    }

    #[test]
    fn an_osc8_hyperlink_is_read_from_the_cells() {
        let t = terminal(40, b"see \x1b]8;;https://real.example/x\x1b\\the docs\x1b]8;;\x1b\\ here");
        let (rows, url) = under(&t, 6, 0, CustomSchemes::AskFirst).unwrap();
        assert_eq!(url, "https://real.example/x");
        assert_eq!(rows, vec![(0, 4, 11)]);
        assert_eq!(under(&t, 13, 0, CustomSchemes::AskFirst), None);
        let unsafe_link = terminal(40, b"\x1b]8;;javascript:alert(1)\x1b\\click\x1b]8;;\x1b\\");
        assert_eq!(under(&unsafe_link, 1, 0, CustomSchemes::AskFirst), None);
    }

    #[test]
    fn the_extra_row_resolves_its_own_osc8_link_and_no_other_rows() {
        let mut t = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 128 << 10 }).unwrap();
        t.vt_write(b"one\r\ntwo\r\n\x1b]8;;https://example.invalid/before\x1b\\before\x1b]8;;\x1b\\\r\n\x1b]8;;https://example.invalid/edge\x1b\\edge\x1b]8;;\x1b\\");
        assert!(under_in_view(&t, 0, 3, CustomSchemes::AskFirst, true).is_none());
        t.scroll_viewport(ghostty_vt::terminal::ScrollViewport::Delta(-1));
        assert_eq!(under(&t, 0, 2, CustomSchemes::AskFirst).unwrap().1, "https://example.invalid/before");
        assert!(under(&t, 0, 3, CustomSchemes::AskFirst).is_none());
        assert_eq!(
            under_in_view(&t, 0, 3, CustomSchemes::AskFirst, true).unwrap(),
            (vec![(3, 0, 3)], "https://example.invalid/edge".into())
        );
        assert!(under_in_view(&t, 0, 4, CustomSchemes::AskFirst, true).is_none());
    }

    #[test]
    fn a_wrapped_link_resolves_in_the_original_projection_after_press_aligns() {
        use ghostty_vt::terminal::ScrollViewport;

        let mut t = Terminal::new(Options { cols: 16, rows: 3, max_scrollback: 128 << 10 }).unwrap();
        let url = "https://example.invalid/rex";
        t.vt_write(format!("one\r\ntwo\r\nthree\r\n{url}").as_bytes());
        t.scroll_viewport(ScrollViewport::Delta(-1));
        let policy = CustomSchemes::AskFirst;
        let (press_rows, press_url) = under_in_view(&t, 4, 2, policy, true).unwrap();
        assert_eq!(press_url, url);
        assert_ne!(under(&t, 4, 2, policy).map(|(_, url)| url), Some(press_url.clone()));
        // A press in the last ordinary row aligns without moving the base.
        assert_eq!(under_projected(&t, 4, 2, policy, false), Some((press_rows, press_url.clone())));
        // A press in the trailing row advances the base. Keep the original
        // pressed coordinate for lookup and translate only the decoration.
        t.scroll_viewport(ScrollViewport::Delta(1));
        assert_eq!(under_projected(&t, 4, 3, policy, true), Some((vec![(1, 0, 15), (2, 0, 10)], press_url)));
    }

    fn custom(s: &str) -> Option<String> {
        match classify_terminal(s)? {
            TerminalTarget::Custom(uri) => Some(uri.as_str().to_owned()),
            TerminalTarget::Direct(_) => None,
        }
    }

    #[test]
    fn direct_links_keep_their_checks_and_their_spelling() {
        assert_eq!(
            classify_terminal("HTTPS://Example.com/A"),
            Some(TerminalTarget::Direct("HTTPS://Example.com/A".into()))
        );
        assert_eq!(classify_terminal("mailto:a@b.org"), Some(TerminalTarget::Direct("mailto:a@b.org".into())));
        assert_eq!(classify_terminal("file://box/etc"), Some(TerminalTarget::Direct("file://box/etc".into())));
        // A direct scheme that fails its checks is invalid, never a link to an app.
        assert_eq!(classify_terminal("https:"), None);
        assert_eq!(classify_terminal("https://exa mple.com"), None);
        assert_eq!(classify_terminal("file://x/\x07"), None);
        // The direct opener still takes only the four schemes.
        for uri in ["ssh://host", "rex-fixture://example.invalid/a", "javascript:alert(1)", "news:comp.lang"] {
            assert!(!openable(uri), "{uri}");
        }
    }

    #[test]
    fn only_the_scheme_of_a_link_to_an_app_is_normalized() {
        assert_eq!(custom("rex-fixture://example.invalid/a"), Some("rex-fixture://example.invalid/a".into()));
        assert_eq!(
            custom("REX-Fixture://User@Example.INVALID:22/P%2Fq?A=1&b=%7E#Frag"),
            Some("rex-fixture://User@Example.INVALID:22/P%2Fq?A=1&b=%7E#Frag".into())
        );
        // Url would rewrite these; what was shown is what is opened.
        assert_eq!(custom("x-app://h/a/../b"), Some("x-app://h/a/../b".into()));
        assert_eq!(custom("x-app:opaque%41"), Some("x-app:opaque%41".into()));
        assert_eq!(custom("ssh://user@host:2222"), Some("ssh://user@host:2222".into()));
    }

    #[test]
    fn blocked_and_malformed_links_to_apps_never_open() {
        for blocked in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "vbscript:x",
            "data:text/html,x",
            "blob:https://a/b",
            "about:blank",
            "view-source:https://a",
            "chrome://settings",
            "chrome-extension://abc/x",
            "resource://x",
            "jar:file:///a!/b",
            "intent://x#Intent;end",
            "rex://session/x",
            "REX://session/x",
        ] {
            assert_eq!(classify_terminal(blocked), None, "{blocked}");
        }
        for malformed in [
            "ssh:",
            "ssh://",
            "1ssh://host",
            "ssh://host:99999",
            "ssh://ho st",
            "ssh://host/\u{e9}",
            "ssh://host/<x>",
            "ssh://host/a\"b",
            "ssh://host/%",
            "ssh://host/%4",
            "ssh://host/%zz",
            "ssh://host/%0a",
            "ssh://host/%1F",
            "ssh://host/%7f",
            "ssh://host/\n",
            "s_h://host",
        ] {
            assert_eq!(classify_terminal(malformed), None, "{malformed:?}");
        }
        let long = format!("x-app://h/{}", "a".repeat(MAX_CUSTOM_URI - 10));
        assert_eq!(long.len(), MAX_CUSTOM_URI);
        assert!(custom(&long).is_some());
        assert_eq!(classify_terminal(&format!("{long}a")), None);
        let scheme = format!("a{}", "b".repeat(64));
        assert_eq!(classify_terminal(&format!("{scheme}://h")), None);
        assert!(custom(&format!("{}://h", &scheme[..64])).is_some());
    }

    #[test]
    fn the_decision_table() {
        use Decision::*;

        let direct = classify_terminal("https://example.com").unwrap();
        let app = classify_terminal("rex-fixture://example.invalid/a").unwrap();
        let yes = |_: &CustomUri| true;
        let no = |_: &CustomUri| false;
        for policy in CustomSchemes::ALL.iter().copied() {
            // Off beats every policy, even for a web link or a trusted one.
            assert_eq!(terminal_decision(&direct, LinkHandling::Off, policy, yes), Block);
            assert_eq!(terminal_decision(&app, LinkHandling::Off, policy, yes), Block);
            for handling in [LinkHandling::CtrlClick, LinkHandling::Click] {
                assert_eq!(terminal_decision(&direct, handling, policy, no), Direct);
            }
        }
        let h = LinkHandling::CtrlClick;
        assert_eq!(terminal_decision(&app, h, CustomSchemes::AskFirst, no), Ask);
        assert_eq!(terminal_decision(&app, h, CustomSchemes::AskFirst, yes), AllowedCustom);
        assert_eq!(terminal_decision(&app, h, CustomSchemes::AlwaysOpen, no), AllowedCustom);
        // Never Open beats a trusted link.
        assert_eq!(terminal_decision(&app, h, CustomSchemes::NeverOpen, yes), Block);
        // The trusted links are read only under Ask First.
        let unread = |_: &CustomUri| -> bool { panic!("trusted links read") };
        assert_eq!(terminal_decision(&app, h, CustomSchemes::AlwaysOpen, unread), AllowedCustom);
        assert_eq!(terminal_decision(&app, h, CustomSchemes::NeverOpen, unread), Block);
        assert_eq!(terminal_decision(&direct, h, CustomSchemes::AskFirst, unread), Direct);
    }

    #[test]
    fn links_to_apps_are_found_in_text_and_osc8() {
        let t = terminal(40, b"run rex-fixture://example.invalid/a now");
        let (rows, url) = under(&t, 10, 0, CustomSchemes::AskFirst).unwrap();
        assert_eq!(url, "rex-fixture://example.invalid/a");
        assert_eq!(rows, vec![(0, 4, 34)]);
        assert_eq!(under(&t, 10, 0, CustomSchemes::AlwaysOpen).map(|f| f.1), Some(url.clone()));
        // Never Open leaves it plain text, with no underline or pointer.
        assert_eq!(under(&t, 10, 0, CustomSchemes::NeverOpen), None);

        // An OSC 8 link to an app, labelled like a web link: the target counts.
        let t = terminal(40, b"\x1b]8;;x-app:open%20it\x1b\\https://safe.example\x1b]8;;\x1b\\");
        assert_eq!(under(&t, 3, 0, CustomSchemes::AskFirst).map(|f| f.1), Some("x-app:open%20it".into()));
        assert_eq!(under(&t, 3, 0, CustomSchemes::NeverOpen), None);
        // A refused target is never read from the label instead.
        let t = terminal(40, b"\x1b]8;;rex://x\x1b\\https://safe.example\x1b]8;;\x1b\\");
        assert_eq!(under(&t, 3, 0, CustomSchemes::AlwaysOpen), None);
        let t = terminal(40, b"\x1b]8;;ssh://ho st\x1b\\https://safe.example\x1b]8;;\x1b\\");
        assert_eq!(under(&t, 3, 0, CustomSchemes::AlwaysOpen), None);
        // A blocked scheme written as text is never a link.
        let t = terminal(40, b"chrome://settings");
        assert_eq!(under(&t, 3, 0, CustomSchemes::AlwaysOpen), None);
    }

    #[test]
    fn a_wrapped_link_to_an_app_is_found_whole() {
        let t = terminal(16, b"go x-app://example.invalid/long ok");
        let (rows, url) = under(&t, 2, 1, CustomSchemes::AskFirst).unwrap();
        assert_eq!(url, "x-app://example.invalid/long");
        assert_eq!(rows, vec![(0, 3, 15), (1, 0, 14)]);
        let t = terminal(12, "漢 x-app://a漢b c".as_bytes());
        // 漢 in a link to an app is not a URI character, so the link is refused.
        assert_eq!(under(&t, 5, 0, CustomSchemes::AskFirst), None);
    }

    #[test]
    fn link_handling_modes_gate_hover_and_clicks() {
        use crate::settings::LinkHandling;

        assert!(!hover_active(LinkHandling::CtrlClick, false));
        assert!(hover_active(LinkHandling::CtrlClick, true));
        assert!(hover_active(LinkHandling::Click, false));
        assert!(hover_active(LinkHandling::Click, true));
        assert!(!hover_active(LinkHandling::Off, false));
        assert!(!hover_active(LinkHandling::Off, true));

        assert!(opens_on_press(LinkHandling::CtrlClick, true));
        assert!(!opens_on_press(LinkHandling::CtrlClick, false));
        assert!(opens_on_press(LinkHandling::Click, true));
        assert!(!opens_on_press(LinkHandling::Click, false));
        assert!(!opens_on_press(LinkHandling::Off, true));

        assert!(!opens_on_click_release(LinkHandling::CtrlClick, false));
        assert!(opens_on_click_release(LinkHandling::Click, false));
        assert!(!opens_on_click_release(LinkHandling::Click, true));
        assert!(!opens_on_click_release(LinkHandling::Off, false));
    }
}
