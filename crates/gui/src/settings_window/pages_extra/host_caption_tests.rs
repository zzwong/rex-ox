use std::cell::RefCell;

use gpui_kit::{AppContext, Bounds, Global, Pixels, SharedString, px};
use rex_core::server::{Transport, test_support::bare_host_choice};

use super::super::host_edit_tests::with_saved_remote;

#[derive(Default)]
pub(super) struct PaintedCaptions(RefCell<[Option<SharedString>; 2]>);
impl Global for PaintedCaptions {}

impl PaintedCaptions {
    pub(super) fn record(&self, idx: usize, fallback: bool, text: &SharedString, bounds: Bounds<Pixels>) {
        if idx == 0 && bounds.size.width > px(0.) && bounds.size.height > px(0.) {
            self.0.borrow_mut()[usize::from(fallback)] = Some(text.clone());
        }
    }
}

#[test]
fn drawn_host_row_keeps_the_saved_address_and_only_describes_fallbacks() {
    const ADDRESS: &str = "Caption.Example.Test";
    with_saved_remote(
        module_path!(),
        "drawn_host_row_keeps_the_saved_address_and_only_describes_fallbacks",
        |settings, cx| {
            for (transport, port, expected) in [
                (Transport::Https, 443, None),
                (Transport::Https, 7297, Some("HTTPS, port 7297")),
                (Transport::Http, 7297, Some("HTTP, port 7297 · not encrypted by Rex")),
            ] {
                let _choice = bare_host_choice(ADDRESS, transport, port);
                cx.set_global(PaintedCaptions::default());
                settings
                    .update(cx, |sw, _, cx| {
                        sw.data.remote_hosts[0].address = ADDRESS.into();
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(*settings, |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                let painted = cx.global::<PaintedCaptions>().0.borrow();
                assert_eq!(painted[0].as_deref(), Some(ADDRESS));
                assert_eq!(painted[1].as_deref(), expected);
            }
        },
    );
}

#[test]
fn drawn_host_row_marks_a_plain_remote_address_as_not_encrypted() {
    with_saved_remote(
        module_path!(),
        "drawn_host_row_marks_a_plain_remote_address_as_not_encrypted",
        |settings, cx| {
            for (address, expected) in [
                ("http://192.168.0.20:7297", Some("Not encrypted")),
                ("ws://rex.example.com:7297", Some("Not encrypted")),
                ("https://rex.example.com", None),
                ("wss://rex.example.com:7297", None),
                ("http://127.0.0.1:7297", None),
                ("http://localhost:7297", None),
                ("http://100.101.102.103:7297", None),
                ("http://lab.tail1234.ts.net:7297", None),
            ] {
                cx.set_global(PaintedCaptions::default());
                settings
                    .update(cx, |sw, _, cx| {
                        sw.data.remote_hosts[0].address = address.into();
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(*settings, |_, window, cx| {
                    let _ = window.draw(cx);
                })
                .unwrap();
                let painted = cx.global::<PaintedCaptions>().0.borrow();
                assert_eq!(painted[0].as_deref(), Some(address));
                assert_eq!(painted[1].as_deref(), expected, "{address}");
            }
        },
    );
}

#[test]
fn drawn_synced_host_marks_a_plain_remote_address_as_not_encrypted() {
    use super::super::model::HostOrigin;

    const ADDRESS: &str = "http://192.168.0.20:7297";
    with_saved_remote(
        module_path!(),
        "drawn_synced_host_marks_a_plain_remote_address_as_not_encrypted",
        |settings, cx| {
            cx.set_global(PaintedCaptions::default());
            settings
                .update(cx, |sw, _, cx| {
                    sw.data.remote_hosts[0].home_key = Some("lab-alpha".into());
                    sw.data.remote_hosts[0].address = ADDRESS.into();
                    assert_eq!(sw.host_origin(&sw.data.remote_hosts[0]), HostOrigin::Shared);
                    cx.notify();
                })
                .unwrap();
            cx.update_window(*settings, |_, window, cx| {
                let _ = window.draw(cx);
            })
            .unwrap();
            let painted = cx.global::<PaintedCaptions>().0.borrow();
            assert_eq!(painted[0].as_deref(), Some(ADDRESS));
            assert_eq!(painted[1].as_deref(), Some("Not encrypted"));
        },
    );
}
