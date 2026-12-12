use super::{App, Endpoint, GONE, HANDLED, REJECTED, Result, WindowHandle, Windows, Workspace, listen};
use crate::quick_terminal::{self, Trigger};

pub(crate) fn publish_quick(handle: WindowHandle<Workspace>, rt: &tokio::runtime::Handle, cx: &mut App) -> Result<()> {
    let Some(scope) = cx.try_global::<Windows>().map(|w| w.scope.clone()) else { return Ok(()) };
    let entry = listen(&scope, Endpoint::Quick, handle, rt, cx)?;
    cx.global_mut::<Windows>().quick = Some((handle.window_id(), entry));
    Ok(())
}

pub(super) fn submit(handle: WindowHandle<Workspace>, token: Option<String>, cx: &mut App) -> u8 {
    // The window may have closed while this request waited on the UI thread.
    let windows = cx.global::<Windows>();
    let id = handle.window_id();
    if !windows.entries.contains_key(&id) && !windows.owns_quick(id) {
        return GONE;
    }
    if quick_terminal::toggle(Trigger { source: Some(handle), wayland_token: token, x11_time: None }, cx) {
        HANDLED
    } else {
        REJECTED
    }
}
