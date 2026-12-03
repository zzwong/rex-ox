use super::{pie_path, pie_svg};

#[::core::prelude::v1::test]
fn tab_shortcut_badge_skips_multiline_blocked_status() {
    use super::{FontWeight, tab_title_width};
    use crate::workspace::tests::with_test_workspace;

    with_test_workspace(module_path!(), "tab_shortcut_badge_skips_multiline_blocked_status", |handle, app| {
        handle
            .update(app, |_, window, _| {
                assert_eq!(
                    tab_title_width("Build", Some("Check the build\nthen approve"), 13.0, FontWeight::MEDIUM, window),
                    None
                );
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn pies_are_drawn_for_whole_percentages_only() {
    let svg = |p: u8| String::from_utf8(pie_svg(&pie_path(p)).unwrap()).unwrap();
    assert!(!svg(0).contains("<path") && !svg(0).contains("<circle"), "an empty ring");
    assert!(svg(100).contains("<circle"));
    // Past half, the arc takes the long way round.
    assert!(svg(42).contains(" 0 0 1 ") && svg(75).contains(" 0 1 1 "));
    assert_eq!(pie_path(250), pie_path(100));
    assert_eq!(pie_svg("progress/pie-101.svg"), None);
    assert_eq!(pie_svg("progress/pie-x.svg"), None);
    assert_eq!(pie_svg("icons/x.svg"), None);
}
