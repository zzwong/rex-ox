use gpui_kit::{App, Context, Window, WindowHandle};

use super::SettingsWindow;
use crate::workspace::Workspace;

impl SettingsWindow {
    /// The port forwards a window on `address` holds, which the Edit sheet
    /// lists. A forward needs the connection it runs over, so it belongs to
    /// the window that made it.
    pub(super) fn host_forwards(address: &str, cx: &App) -> Vec<(WindowHandle<Workspace>, crate::forward::Running)> {
        let mut rows = Vec::new();
        for window in crate::workspace::workspace_windows(cx) {
            if let Ok(ws) = window.read(cx)
                && rex_core::server::same_server(ws.endpoint(), address)
            {
                rows.extend(ws.running_forwards().into_iter().map(|forward| (window, forward)));
            }
        }
        rows
    }

    pub(super) fn host_forward_window(address: &str, cx: &App) -> Option<WindowHandle<Workspace>> {
        if crate::host_link::is_disconnected(address) {
            return None;
        }
        crate::workspace::workspace_windows(cx).into_iter().find(|w| {
            w.read(cx)
                .is_ok_and(|ws| rex_core::server::same_server(ws.endpoint(), address) && ws.forward_connection_ready())
        })
    }

    /// Starts a forward from this computer's port to the same port on the
    /// host, through the window that shows it.
    pub(super) fn add_host_forward(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(port) = parse_host_forward_port(&self.host_forward_input.read(cx).value()) else {
            self.toast("Enter a port to forward, such as 5173", cx);
            return;
        };
        if let Some(owner) = Self::host_forward_window(address, cx)
            && owner
                .update(cx, |ws, _, cx| {
                    if !ws.forward_connection_ready() {
                        return false;
                    }
                    ws.start_forward("127.0.0.1".to_owned(), port, cx);
                    true
                })
                .unwrap_or(false)
        {
            self.host_forward_input.update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
        } else {
            self.toast("Open a session on this host to add a forward", cx);
        }
    }

    pub(super) fn remove_host_forward(
        &mut self,
        owner: WindowHandle<Workspace>,
        address: &str,
        block: &str,
        cx: &mut Context<Self>,
    ) {
        let _ = owner.update(cx, |ws, _, cx| {
            if rex_core::server::same_server(ws.endpoint(), address)
                && ws.forwards.iter().any(|f| f.tunnel.block == block)
            {
                ws.stop_forward(block, cx);
            }
        });
        // A click on a stale row should still redraw the list.
        cx.notify();
    }
}

pub(super) fn parse_host_forward_port(input: &str) -> Option<u16> {
    let input = input.trim();
    if !input.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    input.parse().ok().filter(|&port| port != 0)
}

#[cfg(test)]
mod tests {
    use super::parse_host_forward_port;

    #[::core::prelude::v1::test]
    fn accepts_trimmed_nonzero_u16_ports() {
        for (input, port) in [("1", 1), ("65535", 65535), (" \t05173\n", 5173)] {
            assert_eq!(parse_host_forward_port(input), Some(port), "{input:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn rejects_invalid_ports_and_host_port_targets() {
        for input in
            ["", " \t", "0", "65536", "+5173", "-1", "web", "５１７３", "51 73", "localhost:5173", "[::1]:5173"]
        {
            assert_eq!(parse_host_forward_port(input), None, "{input:?}");
        }
    }
}
