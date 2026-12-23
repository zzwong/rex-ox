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

/// The text a viewport row shows, with a space for each blank cell.
pub(crate) fn row_text(t: &Terminal, y: u16) -> Option<String> {
    let mut text = String::new();
    for x in 0..t.cols().ok()? {
        let at = Point::Viewport(PointCoordinate { x, y: u32::from(y) });
        if let Some(glyph) = glyph(&t.grid_ref(at).ok()?, 0) {
            text.push_str(if glyph.text.is_empty() { " " } else { &glyph.text });
        }
    }
    Some(text)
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
mod tests;
