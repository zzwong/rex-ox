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
