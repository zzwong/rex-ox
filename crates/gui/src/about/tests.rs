use super::*;
use crate::updates::writer::tests::Held;
use tokio::runtime::Runtime;

pub(super) fn press(window: &mut Window, cx: &mut App, key: &'static str) {
    window.draw(cx).clear(cx);
    let keystroke = Keystroke::parse(key).unwrap();
    window.dispatch_keystroke(keystroke.clone(), cx);
    window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
}

thread_local! {
    pub(super) static CHECKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Counts checks on this thread and answers each one.
pub(super) fn counted() -> updates::Outcome {
    CHECKS.set(CHECKS.get() + 1);
    updates::Outcome::Current
}

pub(super) fn about_with(app: &mut TestAppContext, copy: RunningCopy) -> WindowHandle<AboutWindow> {
    let handle = app.open_window(size(px(WIDTH), px(HEIGHT)), |window, cx| {
        let report = crate::diagnostics::from_parts(|_| None, None, None, "", false, true);
        let mut about = AboutWindow::new(report, Theme::kiln(), window, cx);
        about._install_task = Task::ready(());
        about.install = InstallGuidance::Ready(Arc::new(copy));
        about
    });
    app.run_until_parked();
    handle
}

pub(super) fn copy_in(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> Arc<RunningCopy> {
    handle
        .update(app, |about, _, _| match &about.install {
            InstallGuidance::Ready(copy) => copy.clone(),
            InstallGuidance::Reading => panic!("the install is not known"),
        })
        .unwrap()
}

pub(super) fn hold_install(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> (Entity<Writer>, Held) {
    let writer = app.update(updates::writer::writer);
    let copy = copy_in(app, handle);
    let held = writer.update(app, |writer, cx| writer.hold_install("1.3.1", copy, cx));
    (writer, held)
}

/// The update card's line and the buttons it shows, as drawn.
pub(super) fn shown(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>) -> (String, Vec<&'static str>) {
    app.run_until_parked();
    let line = handle
        .update(app, |about, _, cx| {
            let InstallGuidance::Ready(copy) = &about.install else { panic!("the install is not known") };
            about.update_line(copy, cx)
        })
        .unwrap();
    let buttons = [
        "about-install-continues",
        "about-install-quits",
        "about-restart",
        "about-previous-version",
        "about-copy-update-command",
    ];
    (line, buttons.into_iter().filter(|button| drawn(app, handle, button)).collect())
}

pub(super) fn drawn(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>, selector: &'static str) -> bool {
    app.run_until_parked();
    let mut view = VisualTestContext::from_window(handle.into(), app);
    view.update(|window, cx| window.draw(cx).clear(cx));
    view.debug_bounds(selector).is_some()
}

pub(super) fn click(app: &mut TestAppContext, handle: WindowHandle<AboutWindow>, button: &'static str) {
    let mut view = VisualTestContext::from_window(handle.into(), app);
    view.update(|window, cx| window.draw(cx).clear(cx));
    let at = view.debug_bounds(button).unwrap_or_else(|| panic!("{button} is not shown")).center();
    view.simulate_mouse_move(at, None, Default::default());
    view.simulate_mouse_down(at, MouseButton::Left, Default::default());
    view.simulate_mouse_up(at, MouseButton::Left, Default::default());
}

/// A second window, so that closing About would not quit the app. The
/// runtime lives as long as the workspace needs it.
pub(super) fn beside_a_workspace(app: &mut TestAppContext) -> Runtime {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    app.add_window(|window, cx| crate::workspace::tests::test_workspace_root(rt.handle(), window, cx));
    rt
}

pub(super) const RESTART_LINE: &str =
    "Version 1.3.1 is installed. Restart Rex Ox to use it. Your sessions keep running.";

#[::core::prelude::v1::test]
fn status_icons_and_the_changelog_link_read() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::test_workspace_child,
    };
    if !test_workspace_child(module_path!(), "status_icons_and_the_changelog_link_read", |_, _| {}) {
        return;
    }
    for theme in [false, true].map(faint_tones) {
        let ground = theme.raised;
        let shown = theme.clone();
        let seen = ToneProbe::new().swatches(ground, move |_, _| {
            [Tone::Accent, Tone::Bad]
                .map(|tone| status_icon(IconName::Download, tone, &shown).into_any_element())
                .into()
        });
        assert_eq!(seen, 2);
        let mut probe = ToneProbe::new();
        let shown = theme.clone();
        let window = probe.open([WIDTH, 900.0], |window, cx| {
            let report = crate::diagnostics::local("fixture.invalid", false, false);
            AboutWindow::new(report, shown, window, cx)
        });
        assert!(probe.check(window, theme.chrome) >= CHANGELOG_LABEL.chars().filter(|c| *c != ' ').count());
    }
}
