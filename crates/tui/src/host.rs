//! The terminal this client runs in, and the desktop around it.

use std::{
    collections::HashMap,
    io::{self, Write, stdout},
    process::{ExitStatus, Stdio},
    time::{Duration, Instant},
};

use base64::Engine;
use serde_json::{Value, json};
use tokio::{io::AsyncWriteExt, process::Command};

mod terminal;
pub use terminal::{HostTerminal, Termination};

/// Ask for the default colors and the 16 ANSI colors, followed by primary
/// device attributes so even a host without color support can reply.
fn color_query() -> String {
    let mut q = String::from("\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]12;?\x1b\\");
    for i in 0..16 {
        q.push_str(&format!("\x1b]4;{i};?\x1b\\"));
    }
    q.push_str("\x1b[c");
    q
}

/// Asks for the colors while the client runs. The replies arrive as input.
pub fn send_color_query() {
    crate::input::expect_replies();
    let mut out = stdout();
    let _ = out.write_all(color_query().as_bytes()).and_then(|()| out.flush());
}

// The query asks for 19 colors. Leave room for unsolicited replies.
pub const MAX_COLOR_REPLIES: usize = 32;
/// Whether the device attributes reply, `ESC [ ? ... c`, has arrived.
fn answered(buf: &[u8]) -> bool {
    buf.windows(3).enumerate().any(|(i, w)| {
        w == b"\x1b[?" && buf[i + 3..].iter().find(|b| !(b.is_ascii_digit() || **b == b';')) == Some(&b'c')
    })
}

/// Whether the terminal answered the kitty keyboard query, `CSI ? flags u`.
fn kitty_keyboard(replies: &[u8]) -> bool {
    String::from_utf8_lossy(replies)
        .split("\x1b[?")
        .skip(1)
        .any(|r| r.find(|c: char| !c.is_ascii_digit()).is_some_and(|i| i > 0 && r[i..].starts_with('u')))
}

fn parse_theme(replies: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(replies);
    // Each reply is `ESC ] code ; ... ; color`, ended by BEL or `ESC \`.
    theme_from(text.match_indices("\x1b]").filter_map(|(start, introducer)| {
        let rest = &text[start + introducer.len()..];
        let (body, end) = rest.split_at(rest.find(['\x07', '\x1b'])?);
        (end.starts_with('\x07') || end.starts_with("\x1b\\")).then_some(body)
    }))
}

/// Turns the bodies of color replies, such as `11;rgb:1a1a/1b1b/2626`, into
/// `set_theme` arguments. `None` when there are no colors among them.
pub fn theme_from<'a>(bodies: impl Iterator<Item = &'a str>) -> Option<Value> {
    let (mut fg, mut bg, mut cursor, mut palette) = (None, None, None, Vec::new());
    for body in bodies {
        let fields: Vec<&str> = body.split(';').collect();
        match fields.as_slice() {
            ["10", c] => fg = hex(c),
            ["11", c] => bg = hex(c),
            ["12", c] => cursor = hex(c),
            ["4", i, c] => {
                if let (Ok(i), Some(c)) = (i.parse::<u8>(), hex(c)) {
                    palette.push(format!("{i}={c}"));
                }
            }
            _ => {}
        }
    }
    if fg.is_none() && bg.is_none() && cursor.is_none() && palette.is_empty() {
        return None;
    }
    Some(json!({
        "foreground": fg.unwrap_or_default(),
        "background": bg.unwrap_or_default(),
        "cursor": cursor.unwrap_or_default(),
        "palette": palette,
    }))
}

/// `rgb:R/G/B`, each 1 to 4 hex digits, as `RRGGBB`.
fn hex(spec: &str) -> Option<String> {
    let parts: Vec<&str> = spec.strip_prefix("rgb:")?.split('/').collect();
    let [r, g, b] = parts.as_slice() else { return None };
    let mut out = String::with_capacity(6);
    for p in [r, g, b] {
        if p.is_empty() || p.len() > 4 {
            return None;
        }
        let v = u32::from_str_radix(p, 16).ok()?;
        let max = (1u32 << (4 * p.len())) - 1;
        out.push_str(&format!("{:02x}", (v * 255 + max / 2) / max));
    }
    Some(out)
}

const WL_COPY_TIMEOUT: Duration = Duration::from_secs(3);

/// Puts text on the clipboard of the terminal showing this client, with
/// OSC 52 so it works over SSH, and on the local Wayland clipboard directly,
/// since a multiplexer in between may drop OSC 52.
pub fn copy_to_clipboard(text: &str) {
    let _ = copy_to_outer_clipboard(text);
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let text = text.to_owned();
        tokio::spawn(async move {
            let _ = copy_with_wl_copy(Command::new("wl-copy"), &text, WL_COPY_TIMEOUT).await;
        });
    }
}

/// Sends an OSC 52 write to the terminal displaying this client.
pub fn copy_to_outer_clipboard(text: &str) -> io::Result<()> {
    let osc = format!("\x1b]52;c;{}\x07", base64::engine::general_purpose::STANDARD.encode(text));
    let mut out = stdout();
    out.write_all(osc.as_bytes()).and_then(|()| out.flush())
}

async fn copy_with_wl_copy(mut command: Command, text: &str, timeout: Duration) -> io::Result<ExitStatus> {
    let mut child =
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
    // The pipe can fill before wl-copy exits. Bound both the write and the wait.
    let finished = tokio::time::timeout(timeout, async {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes()).await;
        }
        child.wait().await
    })
    .await;
    match finished {
        Ok(status) => status,
        Err(_) => {
            // Only the parent is ours to reap; wl-copy forks to serve the selection.
            child.start_kill()?;
            child.wait().await
        }
    }
}

/// How long a pane waits after one desktop notification before it can show
/// another.
const NOTIFY_INTERVAL: Duration = Duration::from_secs(2);

/// Drops a pane's desktop notifications that follow its last one too closely.
/// Each one spawns `notify-send`, and a program can print them in a loop.
#[derive(Default)]
pub struct NotifyThrottle {
    shown: HashMap<String, Instant>,
}

impl NotifyThrottle {
    /// Whether `pane` may show a notification at `now`, which then counts as its last.
    pub fn admit(&mut self, pane: &str, now: Instant) -> bool {
        self.shown.retain(|_, at| now.saturating_duration_since(*at) < NOTIFY_INTERVAL);
        if self.shown.contains_key(pane) {
            return false;
        }
        self.shown.insert(pane.to_owned(), now);
        true
    }
}

/// Shows a desktop notification when the client runs in a graphical session.
pub fn notify(title: &str, body: &str) {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none() {
        return;
    }
    let [title, body] = notify_text(title, body);
    run_with_stdin("notify-send", &["--app-name=Rex", "--", &title, &body], String::new());
}

/// The summary and body for `notify-send`. Many daemons read markup in both,
/// and `notify-send` has no plain-text option, so a program's text could
/// otherwise show links or images that look like they come from Rex.
fn notify_text(title: &str, body: &str) -> [String; 2] {
    let title = if title.is_empty() { "Rex" } else { title };
    [escape_markup(title), escape_backslashes(&escape_markup(body))]
}

/// Doubles the body's backslashes because `notify-send` expands them before
/// the daemon sees the text: every escaped character is decoded (`\n`, `\t`,
/// octal, or any other, and a trailing backslash is dropped), so a program's
/// literal `\n` would arrive as a line break. It forwards the summary as it
/// is, and doubling there would show a second backslash.
fn escape_backslashes(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    text.replace('\\', r"\\")
}

fn escape_markup(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Runs a helper program off the main task and ignores how it fares.
fn run_with_stdin(program: &str, args: &[&str], input: String) {
    let program = program.to_owned();
    let args: Vec<String> = args.iter().map(|&a| a.to_owned()).collect();
    std::thread::spawn(move || {
        let child = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(input.as_bytes());
            }
            let _ = child.wait();
        }
    });
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::{
            fs::{DirBuilderExt, PermissionsExt},
            process::ExitStatusExt,
        },
        path::{Path, PathBuf},
    };

    use super::*;

    #[tokio::test]
    async fn clipboard_kills_and_reaps_unresponsive_wl_copy() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let root = std::env::var_os("TMPDIR")
            .filter(|p| !p.is_empty())
            .map_or_else(|| PathBuf::from("/var/tmp"), PathBuf::from);
        let path = root.join(format!("rex-ox-wl-copy-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let dir = Scratch(path);
        let pid_file = dir.0.join("pid");
        let helper = dir.0.join("wl-copy");
        fs::write(&helper, "#!/bin/sh\nprintf '%s\\n' \"$$\" > \"$WL_COPY_PID\"\nexec /bin/sleep infinity\n").unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();

        let mut command = Command::new("wl-copy");
        command.env("PATH", &dir.0).env("WL_COPY_PID", &pid_file);
        // A large selection also catches a deadline that bounds wait but not stdin.
        let text = "x".repeat(256 * 1024);
        let status =
            tokio::time::timeout(Duration::from_secs(5), copy_with_wl_copy(command, &text, Duration::from_millis(500)))
                .await
                .expect("clipboard task did not finish")
                .unwrap();
        let pid: u32 = fs::read_to_string(pid_file).unwrap().trim().parse().unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(!Path::new(&format!("/proc/{pid}")).exists(), "wl-copy was not reaped");
    }

    #[test]
    fn notification_text_shows_as_plain_text() {
        let link = r#"<a href="https://example.invalid/login">Sign in</a> & <img src="x">"#;
        let [title, body] = notify_text("<b>Build</b>", link);
        assert_eq!(title, "&lt;b&gt;Build&lt;/b&gt;");
        assert_eq!(
            body,
            r#"&lt;a href="https://example.invalid/login"&gt;Sign in&lt;/a&gt; &amp; &lt;img src="x"&gt;"#
        );
        assert_eq!(notify_text("", "done"), ["Rex".to_owned(), "done".to_owned()]);
    }

    /// `notify-send` decodes the body's escapes and sends the summary unchanged,
    /// so the daemon sees the program's text only when a body backslash arrives
    /// doubled.
    #[test]
    fn notification_backslashes_reach_the_daemon_as_written() {
        let [title, body] = notify_text("Build & test", r"A < B · C:\new");
        assert_eq!(title, "Build &amp; test");
        assert_eq!(body, r"A &lt; B · C:\\new");
        assert_eq!(notify_text(r"C:\new", r"end\"), [r"C:\new".to_owned(), r"end\\".to_owned()]);
    }

    #[test]
    fn each_pane_waits_between_notifications() {
        let mut throttle = NotifyThrottle::default();
        let start = Instant::now();
        assert!(throttle.admit("b1", start));
        assert!(!throttle.admit("b1", start + Duration::from_millis(500)));
        assert!(throttle.admit("b2", start + Duration::from_millis(500)));
        assert!(!throttle.admit("b1", start + NOTIFY_INTERVAL - Duration::from_millis(1)));
        assert!(throttle.admit("b1", start + NOTIFY_INTERVAL));
        assert!(throttle.admit("b3", start + NOTIFY_INTERVAL * 2));
        assert_eq!(throttle.shown.len(), 1, "panes that went quiet are forgotten");
    }

    #[test]
    fn color_replies_become_a_theme() {
        let replies = b"\x1b[?0u\x1b]10;rgb:d6d6/dede/ebeb\x1b\\\x1b]11;rgb:01/16/27\x07\
            \x1b]4;1;rgb:ef/53/50\x1b\\\x1b]4;9;rgb:f/0/8\x1b\\\x1b[?62;22c";
        assert!(answered(replies));
        assert!(kitty_keyboard(replies));
        let theme = parse_theme(replies).unwrap();
        assert_eq!(theme["foreground"], "d6deeb");
        assert_eq!(theme["background"], "011627");
        assert_eq!(theme["cursor"], "");
        assert_eq!(theme["palette"], json!(["1=ef5350", "9=ff0088"]));
    }

    #[test]
    fn a_terminal_without_color_replies_has_no_theme() {
        let replies = b"\x1b[?1;2c";
        assert!(answered(replies));
        assert!(!answered(b"\x1b[?1;2"));
        assert!(!kitty_keyboard(replies));
        assert!(parse_theme(replies).is_none());
        assert!(parse_theme(b"\x1b[?1;2c\x1b]11;rgb:2525/2929/32").is_none());
        assert!(parse_theme(b"\x1b]11;rgb:2525/2929/3232\x1b").is_none());
        assert_eq!(hex("rgb:12/34"), None);
        assert_eq!(hex("rgb:12345/0/0"), None);
    }
}
