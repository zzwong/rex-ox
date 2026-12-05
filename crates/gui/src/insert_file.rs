//! Insert File picks local files and asks Rex to type their paths as one batch.

use std::{cell::Cell, path::PathBuf, rc::Rc};

use gpui_kit::{prelude::*, *};
use rex_core::{control, upload};

use super::{Workspace, image_paste::PasteTarget};

const STOPPED: &str = "Insert File stopped because the target changed. No files were sent.";
const UNCONFIRMED: &str = "Rex didn't confirm Insert File. Check the pane before inserting again.";

pub(super) struct FileChoice {
    origin: EntityId,
    target: PasteTarget,
    navigation: u64,
    tab: Option<String>,
    focused: Option<String>,
    retired: Cell<bool>,
}

impl FileChoice {
    fn still_aimed_at(&self, ws: &Workspace) -> bool {
        !self.retired.get()
            && self.navigation == ws.navigation
            && ws.file_target_ready()
            && self.target.is_current(ws)
            && ws.current_control(self.target.connection)
            && self.tab.as_deref() == ws.main_tab_id()
            && self.focused.as_deref() == ws.chosen_pane()
    }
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

    fn file_target_ready(&self) -> bool {
        !self.is_switching()
            && self.switches.host.is_none()
            && self.last_direct_epoch() == self.accepted_epoch()
            && !self.main_tab_creation_pending()
            && self.pending_pane_focus().is_none_or(|focus| focus.block.is_some() && !focus.unanswered())
    }

    pub(super) fn retire_file_choice_if_moved(&self) {
        // Don't revive a choice just because the user went back to its pane.
        if let Some(choice) = &self.file_choice
            && !choice.still_aimed_at(self)
        {
            choice.retired.set(true);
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
        let choice = Rc::new(FileChoice {
            origin: cx.entity_id(),
            target,
            navigation: self.navigation,
            tab: self.main_tab_id().map(str::to_owned),
            focused,
            retired: Cell::new(false),
        });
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
                let target = &choice.target;
                let ctl = ws.installed_control().cloned().expect("checked live control");
                let generation = target.connection;
                let send = upload::send_on_connection(
                    &ctl,
                    generation,
                    target.server.clone(),
                    &target.session,
                    &target.block,
                    files,
                );
                Some(rt.spawn(async move {
                    send.await.err().map(|error| failure_message(&error, ctl.is_up() && ctl.connection() == generation))
                }))
            }) else {
                return;
            };
            let Some(message) = send.await.unwrap_or(Some(UNCONFIRMED)) else { return };
            let _ = window.update(cx, |ws, _, cx| ws.insert_file_notice(message, cx));
        })
        .detach();
    }

    fn owns_file_choice(&self, choice: &Rc<FileChoice>) -> bool {
        self.file_choice.as_ref().is_some_and(|current| Rc::ptr_eq(current, choice))
    }

    fn check_file_choice(&mut self, choice: &Rc<FileChoice>, cx: &mut Context<Self>) -> bool {
        if !self.owns_file_choice(choice) {
            return false;
        }
        if choice.origin != cx.entity_id() || !choice.still_aimed_at(self) {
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

fn failure_message(error: &anyhow::Error, still_connected: bool) -> &'static str {
    if control::is_unanswered(error) || upload::is_outcome_unknown(error) {
        UNCONFIRMED
    } else if error.is::<upload::Refused>() || control::rpc_error_code(error).is_some() {
        "Rex refused Insert File. No paths were inserted."
    } else if !still_connected || control::is_outcome_unknown(error) {
        "Insert File stopped because the Rex connection changed."
    } else if error.is::<tokio::time::error::Elapsed>() {
        "Insert File timed out sending the files."
    } else {
        "Insert File couldn't finish sending the files: the upload stream failed."
    }
}

#[cfg(test)]
#[path = "insert_file/tests.rs"]
mod tests;
