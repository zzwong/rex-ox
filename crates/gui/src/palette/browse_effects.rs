use std::time::Duration;

use rex_core::server::permission_endpoint;

use super::*;
use crate::{
    dirs::{PathKind, RecentPath},
    workspace::{PathBrowserConnection, workspace_windows},
};

pub(super) const BROWSE_PREFIX_DELAY: Duration = Duration::from_millis(150);

impl Workspace {
    /// Starts the directory browser in the focused pane's directory, or in
    /// the directory of the pane a transfer is bound to.
    pub(super) fn begin_browse(&mut self, purpose: Purpose, window: &mut Window, cx: &mut Context<Self>) {
        let bound = self.file_transfer.take_browse().filter(|_| purpose.transfers());
        let binding = bound.as_ref().map(|b| &b.binding);
        let block = match binding {
            Some(binding) => Some(binding.block.clone()),
            // A transfer's browser opens only for the pane its action bound.
            None if purpose.transfers() => None,
            None => self.main_focused_block().map(str::to_owned),
        };
        let Some(block) = block else {
            self.toast("No pane to browse from", false);
            self.dismiss_palette(window, cx);
            return;
        };
        let ctl = match binding {
            Some(binding) => self.current_transfer_control(binding, cx),
            None => self.installed_control().cloned(),
        };
        let Some(ctl) = ctl else {
            self.dismiss_palette(window, cx);
            return;
        };
        let session = binding.map_or_else(|| self.shown_id().to_owned(), |b| b.session.clone());
        let Some(connection) = self.path_browser_connection(&session, &block) else {
            self.dismiss_palette(window, cx);
            return;
        };
        let host = (!purpose.transfers()).then(|| permission_endpoint(self.endpoint())).flatten();
        if self.settings.recent_paths {
            RecentPaths::use_host(cx, host.as_deref());
        }
        let Some(p) = self.palette.as_mut() else { return };
        let identity = Arc::new(());
        p.browse = Some(Browse {
            identity: identity.clone(),
            request: 0,
            purpose,
            block: block.clone(),
            start: String::new(),
            home: String::new(),
            listing: None,
            narrowed: None,
            asked: None,
            host,
            session: session.clone(),
            connection: connection.clone(),
            bound,
            picked: Default::default(),
        });
        let method = format!("{}process", session::TERMINAL_CREATOR);
        let payload = json!({"session_id": session, "block_id": block, "args": {}});
        let task =
            self.rt.spawn(async move { ctl.call_on_connection(connection.generation, &method, payload).await.ok() });
        cx.spawn_in(window, async move |this, cx| {
            let process = task.await.ok().flatten();
            let _ = this.update_in(cx, |ws, window, cx| ws.browse_started(&identity, process, window, cx));
        })
        .detach();
    }

    pub(crate) fn invalidate_path_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.as_ref().is_some_and(|p| matches!(p.mode, Mode::Dirs(Purpose::Go | Purpose::Insert))) {
            if matches!(self.pending_action, Some(PendingAction::Path { .. })) {
                self.pending_action = None;
            }
            self.dismiss_palette(window, cx);
        }
    }

    fn matching_browse(&self, identity: &Arc<()>) -> Option<&Browse> {
        let p = self.palette.as_ref()?;
        p.browse.as_ref().filter(|b| b.matches_step(&p.mode, identity))
    }

    /// A reply may arrive after the original connection, session or pane is no longer shown.
    fn browse_connection(&mut self, identity: &Arc<()>, cx: &mut Context<Self>) -> Option<PathBrowserConnection> {
        let browse = self.matching_browse(identity)?;
        let connection = browse.connection.clone();
        match browse.bound.as_ref().map(|b| b.binding.clone()) {
            Some(binding) => self.current_transfer_control(&binding, cx).map(|_| connection),
            None => self.path_browser_connection(&browse.session, &browse.block),
        }
    }

    fn browse_active(&mut self, identity: &Arc<()>, cx: &mut Context<Self>) -> bool {
        let Some(expected) = self.matching_browse(identity).map(|b| b.connection.clone()) else { return false };
        self.browse_connection(identity, cx) == Some(expected)
    }

    fn browse_started(
        &mut self,
        identity: &Arc<()>,
        process: Option<Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.browse_active(identity, cx) {
            return;
        }
        let Some(p) = self.palette.as_mut() else { return };
        let Some(b) = p.browse.as_mut() else { return };
        let process = process.unwrap_or_default();
        b.home = process["home"].as_str().unwrap_or_default().to_owned();
        // A diagnostic has already fixed the path on the clicked pane.
        // A later process sample must not rebase it onto another directory.
        let location = b.bound.as_ref().and_then(|bound| bound.location.as_ref());
        b.start = match location {
            Some(location) => dirs::split(&location.path).0.to_owned(),
            None => session::shell_cwd(&process).map_or_else(|| "~/".to_owned(), |cwd| dirs::field_text(&cwd, &b.home)),
        };
        let field = location.map_or(&b.start, |location| &location.path).clone();
        let start = b.start.clone();
        p.set_placeholder(start.into(), window, cx);
        if p.query(cx).is_empty() {
            p.input.update(cx, |i, cx| i.set_value(field, window, cx));
        }
        p.refilter(cx);
        self.browse_list(cx);
        cx.notify();
    }

    /// Asks the server for the directory the field names, unless that is
    /// already listed or on its way.
    pub fn browse_list(&mut self, cx: &mut Context<Self>) {
        let Some(b) = self.palette.as_ref().and_then(|p| p.browse.as_ref()) else { return };
        let identity = b.identity.clone();
        if !self.browse_active(&identity, cx) {
            return;
        }
        let Some(ctl) = self.installed_control().cloned() else { return };
        let Some(p) = self.palette.as_mut() else { return };
        let query = p.query(cx);
        let Some(b) = p.browse.as_mut() else { return };
        if b.start.is_empty() {
            return;
        }
        let wanted = b.wanted(&query);
        if b.asked.as_ref().is_some_and(|asked| asked.matches(wanted)) {
            return;
        }
        let asked = dirs::ListQuery::new(wanted.0, wanted.1);
        b.asked = Some(asked.clone());
        b.request += 1;
        if asked.prefix.is_empty() {
            b.narrowed = None;
        }
        if b.current(&query).is_some() {
            return;
        }
        let request = b.request;
        let mut args = json!({"path": asked.path, "files": b.purpose.lists_files(), "limit": dirs::LIST_LIMIT});
        let narrowing = !asked.prefix.is_empty();
        if narrowing {
            args["prefix"] = json!(asked.prefix);
        }
        let payload = json!({"session_id": b.session, "block_id": b.block, "args": args});
        let connection = b.connection.generation;
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            if narrowing {
                cx.background_executor().timer(BROWSE_PREFIX_DELAY).await;
            }
            if !this.update(cx, |ws, cx| ws.browse_read_is_current(&identity, request, &asked, cx)).unwrap_or(false) {
                return;
            }
            let method = format!("{}list_dir", session::TERMINAL_CREATOR);
            let reply = rt
                .spawn(async move { ctl.call_on_connection(connection, &method, payload).await.ok() })
                .await
                .ok()
                .flatten();
            let _ = this.update(cx, |ws, cx| ws.browse_listed(&identity, request, asked, reply, cx));
        })
        .detach();
    }

    fn browse_read_is_current(
        &mut self,
        identity: &Arc<()>,
        request: u64,
        asked: &dirs::ListQuery,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(connection) = self.browse_connection(identity, cx) else { return false };
        self.palette.as_ref().is_some_and(|p| {
            p.browse
                .as_ref()
                .is_some_and(|b| b.accepts_snapshot(&p.mode, identity, connection, request, asked, &p.query(cx)))
        })
    }

    fn browse_listed(
        &mut self,
        identity: &Arc<()>,
        request: u64,
        asked: dirs::ListQuery,
        reply: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        if !self.browse_read_is_current(identity, request, &asked, cx) {
            return;
        }
        let p = self.palette.as_mut().unwrap();
        let listing = match reply {
            Some(v) => dirs::parse_listing(asked, &v),
            None => dirs::Listing::failed(asked),
        };
        p.replace_listing(listing, cx);
        // The user may already have entered a prefix before finding out the directory is partial.
        self.browse_list(cx);
        cx.notify();
    }

    /// Puts `text` in the browser's field and lists what it names.
    pub(super) fn browse_field(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut() else { return };
        p.input.update(cx, |i, cx| i.set_value(text, window, cx));
        p.refilter(cx);
        self.browse_list(cx);
        cx.notify();
    }

    pub(super) fn browse_to(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.palette.as_ref().and_then(|p| p.browse.as_ref()) else { return };
        let text = dirs::field_text(path, &b.home);
        self.browse_field(text, window, cx);
    }

    /// Lists the directory above the one in the field.
    pub(super) fn browse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_ref() else { return };
        let Some(b) = p.browse.as_ref() else { return };
        let query = p.query(cx);
        let text = match b.current(&query).filter(|l| !l.path.is_empty()) {
            Some(l) => dirs::parent(&l.path).map(|up| dirs::field_text(&up, &b.home)),
            // Not listed yet: drop the field's last part instead.
            None => {
                let dir = dirs::split(&query).0.trim_end_matches('/');
                dir.rfind('/').map(|i| dir[..=i].to_owned())
            }
        };
        if let Some(text) = text {
            self.browse_field(text, window, cx);
        }
    }

    /// Goes to, or inserts, a row's path whatever kind of row it is.
    pub(super) fn browse_finish(&mut self, step: Step, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_ref() else { return };
        let Mode::Dirs(purpose) = p.mode else { return };
        let step = if purpose == Purpose::Download {
            let Some(step) = p.browse.as_ref().and_then(|b| b.download_step(&p.query(cx), step)) else { return };
            step
        } else {
            match step {
                Step::Open(path) => match purpose {
                    Purpose::Go => Step::Go(path),
                    Purpose::Insert => Step::Insert(RecentPath { path, kind: PathKind::Directory }),
                    Purpose::UploadTo => Step::UploadTo(path),
                    Purpose::Download => unreachable!(),
                },
                Step::Go(_) | Step::Insert(_) | Step::UploadTo(_) => step,
                Step::Pick { .. } | Step::Download { .. } => return,
            }
        };
        self.pending_action = self.palette_dispatch(Action::Dir(step), cx);
        self.palette_flash = Some(Instant::now());
        cx.notify();
    }

    pub(super) fn commit_browse_path(
        &mut self,
        identity: &Arc<()>,
        step: Step,
        choice: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(b) = self.matching_browse(identity).filter(|b| !b.purpose.transfers()) else { return };
        let (connection, session, block, record) =
            (b.connection.clone(), b.session.clone(), b.block.clone(), b.host.clone().zip(choice));
        self.after_palette_closed(window, cx, |ws, _, cx| {
            if ws.path_browser_connection(&session, &block).as_ref() != Some(&connection) {
                ws.toast("The pane changed; reopen the path browser", false);
                return;
            }
            let go = matches!(step, Step::Go(_));
            let path = match step {
                Step::Go(path) => RecentPath { path, kind: PathKind::Directory },
                Step::Insert(path) => path,
                _ => return,
            };
            if !dirs::typeable(&path.path) {
                ws.toast("That name has control characters; it can't be typed safely", true);
                return;
            }
            if ws.refuse_during_file_paste(Some(&block), cx) {
                return;
            }
            if go {
                ws.confirm_go_to_directory(connection, session, block, path, record, cx);
            } else if let Some(receipt) =
                ws.write_path_text(connection, &session, &block, &dirs::shell_word(&path.path), cx)
            {
                Self::record_recent_path_write(receipt, path, record, cx);
            }
        });
    }

    pub(crate) fn record_recent_path_write(
        receipt: tokio::sync::oneshot::Receiver<()>,
        path: RecentPath,
        record: Option<(String, u64)>,
        cx: &mut Context<Self>,
    ) {
        let Some((host, choice)) = record else { return };
        cx.to_async()
            .spawn(async move |cx| {
                if receipt.await.is_ok() {
                    cx.update(|cx| {
                        let evicted = RecentPaths::record(cx, &host, path, choice);
                        for handle in workspace_windows(cx) {
                            let _ = handle.update(cx, |ws, _, cx| {
                                ws.refresh_recent_path_rows(&host, cx);
                                if let Some(evicted) = &evicted {
                                    ws.refresh_recent_path_rows(evicted, cx);
                                }
                            });
                        }
                    });
                }
            })
            .detach();
    }

    fn refresh_recent_path_rows(&mut self, host: &str, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_mut().filter(|p| {
            matches!(p.mode, Mode::Dirs(Purpose::Go | Purpose::Insert))
                && p.settings.recent_paths
                && p.browse.as_ref().is_some_and(|b| b.host.as_deref() == Some(host))
        }) else {
            return;
        };
        p.refilter_preserving_selection(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
