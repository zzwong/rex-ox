use super::*;

impl Workspace {
    pub(super) fn choose_upload(
        &mut self,
        binding: Binding,
        dir: String,
        folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_transfer_control(&binding, cx).is_none() {
            return;
        }
        let flow = self.file_transfer.wait(Wait::Chooser);
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                if !ws.file_transfer.waited(flow) || !crate::server_restart::is_window_root(window, cx) {
                    return;
                }
                // An abandoned chooser must not even inspect the paths in a late reply.
                if ws.current_transfer_control(&binding, cx).is_none() {
                    return;
                }
                match chosen {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        ws.prepare_upload(binding, dir, paths.into(), window, cx);
                    }
                    Ok(Err(e)) => {
                        ws.toast(format!("Couldn't open the file chooser: {e:#}"), true);
                        cx.notify();
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    pub(super) fn prepare_upload(
        &mut self,
        binding: Binding,
        dir: String,
        paths: Arc<[PathBuf]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::updates::idle::interrupt(cx);
        let flow = self.file_transfer.wait(Wait::Work);
        let task = self.rt.spawn_blocking(move || What::upload(&paths));
        cx.spawn_in(window, async move |this, cx| {
            let read = task.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                if !ws.file_transfer.waited(flow)
                    || !crate::server_restart::is_window_root(window, cx)
                    || ws.current_transfer_control(&binding, cx).is_none()
                {
                    return;
                }
                if ws.file_transfer.running().is_some() {
                    return;
                }
                let what = match read {
                    Ok(Ok(what)) => what,
                    Ok(Err(e)) => return ws.transfer_not_started(Direction::Upload, &binding, reason(&e), cx),
                    Err(e) => return ws.transfer_not_started(Direction::Upload, &binding, e.to_string(), cx),
                };
                let offer = Offer { id: ws.file_transfer.next(), binding, dir, what };
                ws.open_palette(Mode::Transfer(Page::Confirm(Box::new(offer))), window, cx);
            });
        })
        .detach();
    }

    pub(super) fn choose_download_folder(&mut self, mut offer: Offer, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_transfer_control(&offer.binding, cx).is_none() {
            return;
        }
        let flow = self.file_transfer.wait(Wait::Chooser);
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update_in(cx, |ws, window, cx| {
                if !ws.file_transfer.waited(flow) || !crate::server_restart::is_window_root(window, cx) {
                    return;
                }
                match chosen {
                    Ok(Ok(Some(mut paths))) if !paths.is_empty() => {
                        if let What::Download { to, .. } = &mut offer.what {
                            *to = paths.swap_remove(0);
                        }
                    }
                    Ok(Err(e)) => {
                        ws.toast(format!("Couldn't open the file chooser: {e:#}"), true);
                        cx.notify();
                        return;
                    }
                    // Cancelled: the confirmation comes back as it was, and
                    // still has to be answered.
                    _ => {}
                }
                if ws.current_transfer_control(&offer.binding, cx).is_none() {
                    return;
                }
                offer.id = ws.file_transfer.next();
                ws.open_palette(Mode::Transfer(Page::Confirm(Box::new(offer))), window, cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
