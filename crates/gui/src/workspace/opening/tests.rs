use super::*;
use crate::{
    desktop_a11y,
    motion::{MotionUnknown, Style, SystemMotion},
    workspace::{
        attach_failure::{StartupFailure, Unconfirmed},
        tests::with_test_workspace,
    },
};

fn launch(destination: &Opening, template: WindowHandle<Workspace>, cx: &mut App) -> WindowHandle<Workspace> {
    let rt = template.read(cx).unwrap().rt.clone();
    cx.open_window_sync(WindowOptions::default(), |window, cx| {
        cx.new(|cx| {
            let host = "activity-test".to_owned();
            Workspace::build_base(rt, host.clone(), host, Default::default(), Some(destination), false, window, cx)
        })
    })
    .unwrap()
}

fn plays(destination: Opening, template: WindowHandle<Workspace>, cx: &mut App) -> bool {
    launch(&destination, template, cx).read(cx).unwrap().opening.is_some()
}

#[::core::prelude::v1::test]
fn the_first_launch_plays_the_opening_before_the_desktop_answers() {
    let name = "the_first_launch_plays_the_opening_before_the_desktop_answers";
    with_test_workspace(module_path!(), name, |template, cx| {
        desktop_a11y::expect_answer(cx);
        assert!(cx.global::<SystemMotion>().0 == Style::Off && cx.has_global::<MotionUnknown>());
        let state = crate::last_session::state_dir().unwrap();
        let start = |left: &[&str]| {
            let _ = std::fs::remove_dir_all(&state);
            std::fs::create_dir_all(&state).unwrap();
            left.iter().for_each(|name| std::fs::write(state.join(name), "{}").unwrap());
        };
        start(&["last-session.json"]);
        assert!(!plays(Opening::Welcome, template, cx), "an earlier version was in use");
        start(&[]);
        assert!(!plays(Opening::Pick(Some("lab".into())), template, cx), "an asked-for session has no walkthrough");
        assert!(!plays(Opening::Welcome, template, cx), "that was the first launch");
        start(&[]);
        assert!(plays(Opening::Welcome, template, cx));
        assert!(!plays(Opening::Welcome, template, cx), "a second window is no first launch");
    });
}

#[::core::prelude::v1::test]
fn welcome_requests_its_icon_before_the_first_paint() {
    let name = "welcome_requests_its_icon_before_the_first_paint";
    with_test_workspace(module_path!(), name, |template, cx| {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        let missing = dir.path().join("server.sock").to_str().unwrap().to_owned();
        let rt = template.read(cx).unwrap().rt.clone();
        let icon = Resource::Embedded(crate::icons::APP_LOGO.into());
        for opening in [Opening::Pick(None), Opening::Welcome] {
            let welcome = opening == Opening::Welcome;
            open_workspace(
                rt.clone(),
                missing.clone(),
                missing.clone(),
                opening,
                false,
                crate::activation::Publication::BestEffort,
                cx,
            )
            .unwrap();
            assert_eq!(cx.has_asset::<ImgResourceLoader>(&icon), welcome);
        }
    });
}

fn start_switch(ws: &mut Workspace) {
    ws.switches.host = Some(PendingHostSwitch {
        seq: 7,
        address: "https://lab-beta.example.invalid".into(),
        remote_control_host: None,
        target: session::HostTarget::Default,
        intent: SwitchIntent::Chosen,
        handle: ws.rt.spawn(std::future::pending::<()>()),
        sidebar_close: None,
        notification_raise: None,
    });
    ws.toast = Some(Toast { host_switch_seq: Some(7), ..Toast::message("Connecting to Lab Beta…", false) });
}

type Tell = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

#[::core::prelude::v1::test]
fn nothing_for_the_user_waits_behind_the_opening() {
    with_test_workspace(module_path!(), "nothing_for_the_user_waits_behind_the_opening", |template, cx| {
        let tell: [(&str, Tell); 5] = [
            ("an error", |ws, _, _| ws.toast("Lab error", true)),
            ("a refusal", |ws, _, _| ws.toast("Not in the lab", false)),
            ("plain HTTP", |ws, _, _| {
                // The switch's progress keeps the toast, so the warning has only its own field.
                start_switch(ws);
                ws.plain_http_warning = Some(Toast::message("Connected over plain HTTP", false));
            }),
            ("an SSH question", |ws, window, cx| ws.show_test_ssh_ask(window, cx)),
            ("a failed start", |ws, _, _| ws.on_initial_failure(StartupFailure::unconfirmed(Unconfirmed::Create))),
        ];
        for (what, tell) in tell {
            let window = launch(&Opening::Welcome, template, cx);
            let draw = |cx: &mut App| {
                cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                window.read(cx).unwrap().opening.is_some()
            };
            assert!(draw(cx) && draw(cx), "{what}");
            window.update(cx, |ws, _, _| start_switch(ws)).unwrap();
            assert!(draw(cx), "a host switch's progress is no news");
            window.update(cx, tell).unwrap();
            assert!(!draw(cx), "{what} was covered");
            let state = crate::last_session::state_dir().unwrap();
            std::fs::remove_file(state.join("opening-played")).unwrap();
        }
    });
}
