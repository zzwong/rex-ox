use gpui_kit::{prelude::*, *};

use super::{SettingsWindow, host_add::broadcast, kit};
use crate::{
    bounds,
    settings::{RemoteHost, Settings, remote_control::HostIdentity},
    theme::{Theme, color},
};

impl SettingsWindow {
    pub(super) fn render_remote_control_toggle(
        &self,
        id: SharedString,
        host: Option<&RemoteHost>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row = div().flex().items_center().gap(px(8.0)).text_size(px(12.0)).text_color(color(theme.text));
        let Some(host) = self.data.remote_control_host(&self.local_server, host) else {
            return div().child(row.child("Remote Control requires a unique, saved host address."));
        };
        let allowed = self.data.remote_control_granted(&host);
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(row.child("Allow remote control").child(bounds::watching(
                kit::toggle_switch(
                    id.clone(),
                    "Allow remote control",
                    allowed,
                    theme,
                    cx.listener(move |sw, _, _, cx| sw.set_host_remote_control(host.clone(), !allowed, cx)),
                ),
                id,
            )))
            .child(
                div().text_size(px(11.0)).text_color(color(theme.muted)).child(
                    "Trust this server and the clients it admits to control a window connected to it. They can send keys, close windows and change shared settings.",
                ),
            )
    }

    fn set_host_remote_control(&mut self, host: HostIdentity, allowed: bool, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let saved = Settings::settings_path()
                .ok_or_else(|| "Could not find the settings file.".to_owned())
                .and_then(|path| Settings::set_remote_control_grant(&path, &host, allowed));
            match saved {
                Ok(saved) => broadcast(saved, None, cx),
                Err(err) => {
                    let _ = this.update(cx, |sw, cx| sw.toast(err, cx));
                }
            }
        });
    }
}
