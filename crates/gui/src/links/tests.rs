use ghostty_vt::terminal::Options;

use super::*;

/// Glyphs for plain text, one cell each, double-width for CJK.
fn line(s: &str) -> Vec<Glyph> {
    let mut cell = 0;
    s.chars()
        .map(|c| {
            let width =
                if ('\u{3000}'..='\u{9fff}').contains(&c) || ('\u{ff00}'..='\u{ffef}').contains(&c) { 2 } else { 1 };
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
fn cjk_delimiters_stay_outside_the_wrapped_source_link() {
    let t = terminal(14, "错误：src/工作.rs:9:2。次".as_bytes());
    let hit = |x, y| under(&t, x, y, CustomSchemes::NeverOpen);
    for (x, y) in [(6, 0), (11, 0), (13, 0), (0, 1), (6, 1)] {
        let (rows, text) = hit(x, y).unwrap();
        assert_eq!(text, "src/工作.rs:9:2");
        assert_eq!(rows, [(0, 6, 13), (1, 0, 6)]);
    }
    for (x, y) in [(4, 0), (5, 0), (7, 1), (8, 1)] {
        assert_eq!(hit(x, y), None);
    }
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
