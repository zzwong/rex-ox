//! Behavior both clients rely on from the linked libghostty-vt release.

use ghostty_vt::{
    Terminal, build_info,
    fmt::{Format, Formatter, FormatterOptions},
    terminal::Options,
};

#[test]
fn links_libghostty_vt_1_1() {
    assert_eq!(build_info::version_string().unwrap(), "1.1.0");
    assert_eq!((build_info::major_version().unwrap(), build_info::minor_version().unwrap()), (1, 1));
}

/// What both clients print and About Rex Ox shows is what the linked library
/// says, and that is the release Cargo resolved: the vendored build script
/// refuses a crate version whose build metadata differs from the source it
/// builds.
#[test]
fn the_reported_version_is_the_linked_one() {
    let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap();
    let pinned = lock
        .split("[[package]]")
        .find(|package| package.contains("name = \"ghostty-vt-sys\"\n"))
        .and_then(|package| package.split_once("+ghostty-vt."))
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(version, _)| version)
        .expect("Cargo.lock pins ghostty-vt-sys with its libghostty-vt release");
    assert_eq!(build_info::version_string().unwrap(), pinned);
    assert_eq!(rex_core::version::libghostty_vt(), pinned);
    assert_eq!(
        rex_core::version::report("rex-tui", "0.1.0 (a488720)"),
        format!("rex-tui 0.1.0 (a488720) libghostty-vt {pinned}")
    );
}

fn terminal_after(steps: &[&[u8]]) -> Terminal {
    let mut t = Terminal::new(Options { cols: 40, rows: 10, ..Default::default() }).unwrap();
    for step in steps {
        t.vt_write(step);
    }
    t
}

const PROMPT: &[u8] = b"synthetic output 1\r\nsynthetic output 2\r\n\x1b]133;A\x07lab$ \x1b]133;B\x07";

/// Output a running command erases is not history, as in xterm. Only an
/// erase at the prompt keeps the screen.
#[test]
fn clear_in_a_running_command_keeps_the_erased_screen_out_of_scrollback() {
    let t = terminal_after(&[PROMPT, b"clear\r\n\x1b]133;C\x07", b"\x1b[H\x1b[2J"]);
    assert_eq!(t.scrollback_rows().unwrap(), 0);
}

/// At the prompt, erasing the display still keeps what it erased.
#[test]
fn clear_at_the_prompt_keeps_the_erased_screen_in_scrollback() {
    let t = terminal_after(&[PROMPT, b"\x1b[H\x1b[2J"]);
    assert_eq!(t.scrollback_rows().unwrap(), 3);
}

/// What bash 5.3 writes with a prompt that asks for `redraw=last`: the
/// prompt and a typed command line at 150 columns, then its redraw after
/// each narrowing resize. Recorded from a local bash with no rc files.
const BASH_REDRAWS: &[(u16, &[u8])] = &[
    (
        150,
        b"\x1b[?2004h\x1b]133;A;redraw=last\x07lab$ \x1b]133;B\x07\
          echo alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india-juliet",
    ),
    (
        75,
        b"\r\x1b[K\r\x1b]133;A;redraw=last\x07lab$ \x1b]133;B\x07\
          echo alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india-juliet",
    ),
    (
        49,
        b"\r\x1b[K\r\x1b]133;A;redraw=last\x07lab$ \x1b]133;B\x07\
          echo alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india-juliet",
    ),
    (
        36,
        b"\r\x1b[K\r\x1b[A\x1b[K\r\x1b]133;A;redraw=last\x07lab$ \x1b]133;B\x07\
          echo alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india-juliet \r",
    ),
];

/// The screen as text, with soft-wrapped rows joined into their lines.
fn unwrapped_text(t: &Terminal) -> String {
    let options = FormatterOptions::new().with_format(Format::Plain).with_trim(true).with_unwrap(true);
    let mut f = Formatter::new(t, options).unwrap();
    String::from_utf8_lossy(&f.format_alloc().unwrap()).trim_end().to_owned()
}

/// The shell redraws its prompt and command line after a resize, so the
/// mirror must not keep its own reflowed copy as well.
#[test]
fn narrowing_a_redraw_last_prompt_leaves_one_command_line() {
    let expected = "synthetic output one\nsynthetic output two\n\
                    lab$ echo alpha-bravo-charlie-delta-echo-foxtrot-golf-hotel-india-juliet";
    let mut t = Terminal::new(Options { cols: 150, rows: 24, ..Default::default() }).unwrap();
    t.vt_write(b"synthetic output one\r\nsynthetic output two\r\n");
    for &(cols, bytes) in BASH_REDRAWS {
        t.resize(cols, 24, 8, 16).unwrap();
        t.vt_write(bytes);
        assert_eq!(unwrapped_text(&t), expected, "after the redraw at {cols} columns");
    }
}
