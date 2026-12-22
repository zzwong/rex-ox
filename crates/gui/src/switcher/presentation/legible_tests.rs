use super::*;

#[::core::prelude::v1::test]
fn retry_reconnect_and_matches_read_on_the_card() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::{test_workspace_child, test_workspace_root},
    };
    if !test_workspace_child(module_path!(), "retry_reconnect_and_matches_read_on_the_card", |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    for theme in [false, true].map(faint_tones) {
        let mut probe = ToneProbe::new();
        let window = probe.open([600.0, 400.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
        let workspace = window.update(&mut probe.app, |_, _, cx| cx.entity()).unwrap();
        let ground = theme.raised;
        let seen = probe.swatches(ground, move |_, cx| {
            let text = str::to_owned;
            let header = Entry::HostHeader {
                host_canonical: text("lab.invalid"),
                host_address: text("lab.invalid"),
                host_name: text("Lab Alpha"),
                host_icon: IconName::Globe,
                is_current_host: false,
                online: false,
                reconnect: true,
                status: None,
            };
            let retry = Entry::RetryHost {
                host_canonical: text("lab.invalid"),
                host_address: text("lab.invalid"),
                host_name: text("Lab Alpha"),
                reason: "Offline",
                show_host: false,
            };
            let session = Entry::Session {
                host_canonical: text("lab.invalid"),
                host_address: text("lab.invalid"),
                host_name: text("Lab Alpha"),
                is_current_host: true,
                offline: false,
                id: text("lab"),
                label: text("Lab"),
                current: false,
                label_matches: vec![0, 1, 2],
            };
            [header, retry, session]
                .iter()
                .map(|entry| {
                    let row = PickerRow {
                        theme: &theme,
                        lit: false,
                        surface: None,
                        number_hint: None,
                        new_keys: None,
                        mark: None,
                        context: None,
                    };
                    let row = workspace.update(cx, |_, cx| row.render(entry, None, cx));
                    div().w(px(400.0)).child(row).into_any_element()
                })
                .collect()
        });
        assert!(seen >= 1 + "Reconnect".len() + "Retry".len() + "Lab".len(), "{seen}");
    }
}
