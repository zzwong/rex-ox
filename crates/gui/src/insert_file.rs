//! Insert File and desktop file drops ask Rex to type local paths as one batch.

use std::{cell::Cell, path::PathBuf, rc::Rc};

use gpui_kit::{prelude::*, *};
use rex_core::{control, upload};

use super::{Workspace, image_paste::PasteTarget};

const STOPPED: &str = "Insert File stopped because the target changed. No files were sent.";
const DROP_STOPPED: &str = "Couldn't confirm the drop target. No files were sent.";
const UNCONFIRMED: &str = "Rex didn't confirm Insert File. Check the pane before inserting again.";
const UNSUPPORTED: &str = "This Rex server doesn't support Insert File. Update the server to insert files.";
const UNREADABLE: &str = "Couldn't read the files. Check that they are available and try again.";

#[derive(Clone, Copy)]
enum Source {
    Chooser,
    Drop,
}

enum DropSelection {
    Files(Vec<upload::Outgoing>),
    WithFolder(Vec<PathBuf>),
    TooMany,
}

fn inspect_drop(paths: Vec<PathBuf>) -> anyhow::Result<DropSelection> {
    if paths.iter().any(|path| path.is_dir()) {
        return Ok(DropSelection::WithFolder(paths));
    }
    if paths.len() > upload::MAX_BATCH_FILES {
        return Ok(DropSelection::TooMany);
    }
    upload::outgoing(&paths).map(DropSelection::Files)
}

pub(super) struct FileTarget {
    origin: EntityId,
    pane: PasteTarget,
    navigation: u64,
    tab: Option<String>,
    retired: Cell<bool>,
}

impl FileTarget {
    fn new(ws: &Workspace, pane: PasteTarget, cx: &Context<Workspace>) -> Self {
        Self {
            origin: cx.entity_id(),
            pane,
            navigation: ws.navigation,
            tab: ws.main_tab_id().map(str::to_owned),
            retired: Cell::new(false),
        }
    }

    fn is_current(&self, ws: &Workspace) -> bool {
        !self.retired.get()
            && self.navigation == ws.navigation
            && ws.file_target_ready()
            && self.pane.is_current(ws)
            && ws.current_control(self.pane.connection)
            && self.tab.as_deref() == ws.main_tab_id()
    }

    fn is_current_drop(&self, ws: &Workspace) -> bool {
        self.is_current(ws)
            && ws
                .snapshot()
                .window_of(&self.pane.block)
                .and_then(|tab| tab.id())
                .is_some_and(|tab| Some(tab) == self.tab.as_deref())
    }
}

pub(super) struct FileChoice {
    target: FileTarget,
    focused: Option<String>,
}

impl FileChoice {
    fn still_aimed_at(&self, ws: &Workspace) -> bool {
        self.target.is_current(ws) && self.focused.as_deref() == ws.chosen_pane()
    }
}

pub(super) struct ReleasedDrop {
    id: FileDropId,
    target: Option<FileTarget>,
}

impl Workspace {
    pub(super) fn insert_file(&mut self, cx: &mut Context<Self>) {
        self.choose_insert_files(
            |cx| {
                let chosen = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: true,
                    prompt: Some("Insert".into()),
                });
                async move { chosen.await.unwrap_or(Ok(None)) }
            },
            cx,
        );
    }

    pub(crate) fn file_drop_lifecycle(&mut self, event: &FileDropEvent, window: &mut Window, cx: &mut Context<Self>) {
        match *event {
            FileDropEvent::Released { id, position } => {
                self.released_drop = self.drop_pane_at(position, window).map(|block| ReleasedDrop {
                    id,
                    target: self
                        .pane_paste_target(Some(block))
                        .map(|pane| FileTarget::new(self, pane, cx))
                        .filter(|target| target.is_current_drop(self)),
                });
            }
            FileDropEvent::ReleaseFinished { id } if self.released_drop.as_ref().is_some_and(|drop| drop.id == id) => {
                self.released_drop = None;
            }
            FileDropEvent::Exited => self.released_drop = None,
            _ => {}
        }
    }

    pub(crate) fn drop_on_stage(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let Some(release) = self.released_drop.take_if(|drop| Some(drop.id) == window.submitting_file_drop()) else {
            return;
        };
        if paths.paths().is_empty() {
            return;
        }
        let Some(target) = release.target.filter(|target| target.is_current_drop(self)) else {
            self.insert_file_notice(DROP_STOPPED, cx);
            return;
        };
        self.inspect_dropped_files(Rc::new(target), paths.paths().to_vec(), cx);
    }

    pub(super) fn take_retired_file_drop(&mut self) -> Option<ReleasedDrop> {
        // The window still owns the transfer, but a new workspace can only report its rejection.
        self.released_drop.take().map(|drop| ReleasedDrop { id: drop.id, target: None })
    }

    fn inspect_dropped_files(&mut self, target: Rc<FileTarget>, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.inspecting_drops.retain(|drop| drop.strong_count() > 0);
        self.inspecting_drops.push(Rc::downgrade(&target));
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        let upload = Self::hold_terminal_upload(cx);
        let selection = self.rt.spawn_blocking(move || inspect_drop(paths));
        cx.spawn(async move |_, cx| {
            let _upload = upload;
            let selection = selection.await;
            let Ok(Some(send)) = window.update(cx, |ws, window, cx| {
                if target.origin != cx.entity_id() || !target.is_current_drop(ws) {
                    ws.insert_file_notice(DROP_STOPPED, cx);
                    return None;
                }
                let files = match selection {
                    Ok(Ok(DropSelection::WithFolder(paths))) => {
                        ws.drop_to_pane_folder(target.pane.block.clone(), paths, window, cx);
                        return None;
                    }
                    Ok(Ok(DropSelection::TooMany)) => {
                        ws.insert_file_notice(format!("Drop up to {} files at a time.", upload::MAX_BATCH_FILES), cx);
                        return None;
                    }
                    _ if ws.current_control_revision().is_some_and(|revision| revision < upload::MIN_REVISION) => {
                        ws.insert_file_notice(UNSUPPORTED, cx);
                        return None;
                    }
                    Ok(Ok(DropSelection::Files(files))) => files,
                    _ => {
                        ws.insert_file_notice(UNREADABLE, cx);
                        return None;
                    }
                };
                Some(ws.send_insert_files(&target.pane, files, Source::Drop))
            }) else {
                return;
            };
            drop(target);
            if let Some(message) = send.await.unwrap_or(Some(UNCONFIRMED)) {
                let _ = window.update(cx, |ws, _, cx| ws.insert_file_notice(message, cx));
            }
        })
        .detach();
    }

    fn file_target_ready(&self) -> bool {
        !self.is_switching()
            && self.switches.host.is_none()
            && self.last_direct_epoch() == self.accepted_epoch()
            && !self.main_tab_creation_pending()
            && self.pending_pane_focus().is_none_or(|focus| focus.block.is_some() && !focus.unanswered())
    }

    pub(super) fn retire_file_targets_if_moved(&self) {
        // Don't revive an outstanding selection just because the user went back to its pane.
        if let Some(choice) = &self.file_choice
            && !choice.still_aimed_at(self)
        {
            choice.target.retired.set(true);
        }
        if let Some(target) = self.released_drop.as_ref().and_then(|drop| drop.target.as_ref())
            && !target.is_current_drop(self)
        {
            target.retired.set(true);
        }
        for drop in self.inspecting_drops.iter().filter_map(std::rc::Weak::upgrade) {
            if !drop.is_current_drop(self) {
                drop.retired.set(true);
            }
        }
    }

    fn choose_insert_files<F: Future<Output = anyhow::Result<Option<Vec<PathBuf>>>> + 'static>(
        &mut self,
        prompt: impl FnOnce(&mut Context<Self>) -> F,
        cx: &mut Context<Self>,
    ) {
        // A second invocation replaces the previous chooser, not its target.
        self.file_choice = None;
        if !self.current_control(self.accepted_epoch()) {
            self.insert_file_notice("Insert File needs a Rex connection.", cx);
            return;
        }
        let focused = self.chosen_pane().map(str::to_owned);
        let block = self.surface.target.clone().or_else(|| focused.clone());
        let target = if self.has_presenter_windows() && block.is_none() { None } else { self.pane_paste_target(block) };
        let Some(target) = target.filter(|_| self.file_target_ready()) else {
            self.insert_file_notice("Insert File needs a live terminal pane that isn't switching.", cx);
            return;
        };
        let choice = Rc::new(FileChoice { target: FileTarget::new(self, target, cx), focused });
        self.file_choice = Some(choice.clone());
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        let rt = self.rt.clone();
        let chosen = prompt(cx);
        cx.spawn(async move |_, cx| {
            let reply = chosen.await;
            let Ok(Some(paths)) = window.update(cx, |ws, _, cx| {
                if !ws.owns_file_choice(&choice) {
                    return None;
                }
                match reply {
                    Ok(Some(paths)) if !paths.is_empty() => ws.check_file_choice(&choice, cx).then_some(paths),
                    result => {
                        ws.file_choice = None;
                        if let Err(error) = result {
                            ws.insert_file_notice(format!("Couldn't open the file chooser: {error:#}"), cx);
                        }
                        None
                    }
                }
            }) else {
                return;
            };
            let _upload = cx.update(Self::hold_terminal_upload);
            let files = rt.spawn_blocking(move || upload::outgoing(&paths)).await;
            let Ok(Some(send)) = window.update(cx, |ws, _, cx| {
                if !ws.check_file_choice(&choice, cx) {
                    return None;
                }
                ws.file_choice = None;
                let files = match files {
                    Ok(Ok(files)) => files,
                    Ok(Err(error)) => {
                        ws.insert_file_notice(format!("Insert File: {error:#}"), cx);
                        return None;
                    }
                    Err(_) => {
                        ws.insert_file_notice("Insert File couldn't inspect the selected files.", cx);
                        return None;
                    }
                };
                Some(ws.send_insert_files(&choice.target.pane, files, Source::Chooser))
            }) else {
                return;
            };
            let Some(message) = send.await.unwrap_or(Some(UNCONFIRMED)) else { return };
            let _ = window.update(cx, |ws, _, cx| ws.insert_file_notice(message, cx));
        })
        .detach();
    }

    fn send_insert_files(
        &self,
        target: &PasteTarget,
        files: Vec<upload::Outgoing>,
        source: Source,
    ) -> tokio::task::JoinHandle<Option<&'static str>> {
        let ctl = self.installed_control().cloned().expect("checked live control");
        let generation = target.connection;
        let send =
            upload::send_on_connection(&ctl, generation, target.server.clone(), &target.session, &target.block, files);
        self.rt.spawn(async move {
            send.await.err().map(|error| failure_message(&error, ctl.is_up() && ctl.connection() == generation, source))
        })
    }

    fn owns_file_choice(&self, choice: &Rc<FileChoice>) -> bool {
        self.file_choice.as_ref().is_some_and(|current| Rc::ptr_eq(current, choice))
    }

    fn check_file_choice(&mut self, choice: &Rc<FileChoice>, cx: &mut Context<Self>) -> bool {
        if !self.owns_file_choice(choice) {
            return false;
        }
        if choice.target.origin != cx.entity_id() || !choice.still_aimed_at(self) {
            self.file_choice = None;
            self.insert_file_notice(STOPPED, cx);
            return false;
        }
        true
    }

    fn insert_file_notice(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast(message, true);
        cx.notify();
    }
}

fn failure_message(error: &anyhow::Error, still_connected: bool, source: Source) -> &'static str {
    if control::is_unanswered(error) || upload::is_outcome_unknown(error) {
        UNCONFIRMED
    } else if matches!(source, Source::Drop) && control::is_method_unavailable(error) {
        UNSUPPORTED
    } else if error.is::<upload::Refused>() || control::rpc_error_code(error).is_some() {
        "Rex refused Insert File. No paths were inserted."
    } else if !still_connected || control::is_outcome_unknown(error) {
        "Insert File stopped because the Rex connection changed."
    } else if error.is::<tokio::time::error::Elapsed>() {
        match source {
            Source::Chooser => "Insert File timed out sending the files.",
            Source::Drop => "Insert File timed out. Try sending the files again.",
        }
    } else {
        match source {
            Source::Chooser => "Insert File couldn't finish sending the files: the upload stream failed.",
            Source::Drop => {
                "Insert File couldn't finish sending the files. Check the files and connection before trying again."
            }
        }
    }
}

#[cfg(test)]
#[path = "insert_file/tests.rs"]
mod tests;
