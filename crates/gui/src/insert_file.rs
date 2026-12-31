//! Insert File and desktop file drops ask Rex to type local paths as one batch.

use std::{
    cell::Cell,
    path::{Path, PathBuf},
    pin::pin,
    rc::Rc,
    time::Instant,
};

use futures::future::{Either, select};
use gpui_kit::{prelude::*, *};
use rex_core::{control, input::PasteReservation, revision, server, terminal_drop, upload};
use tokio::sync::oneshot;

use super::{
    Workspace,
    file_drag::DropOutline,
    image_paste::{PasteContent, PasteTarget},
    same_machine::{self, Claim, PROVE_WITHIN},
};
use crate::{dirs, motion};

/// Whether a drop of 1 to 16 files on This Computer pastes their own paths. `false` sends copies instead.
const PASTE_SMALL_FILE_DROPS: bool = true;

const STOPPED: &str = "Insert File stopped because the target changed. No files were sent.";
pub(super) const DROP_STOPPED: &str = "Couldn't confirm the drop target. No files were sent.";
const UNCONFIRMED: &str = "Rex didn't confirm Insert File. Check the pane before inserting again.";
const UNSUPPORTED: &str = "This Rex server doesn't support Insert File. Update the server to insert files.";
const UNSEEN: &str = "Rex Ox couldn't confirm that this server sees these files. Nothing was sent.";
const UNSEEN_UPLOAD: &str =
    "Rex Ox couldn't confirm that this server sees these files. Use Upload to Pane Folder… to copy them.";
const TOO_LONG: &str = "Too many files for one drop.";
const UNREADABLE: &str = "Couldn't read the files. Check that they are available and try again.";

#[derive(Clone, Copy)]
enum Source {
    Chooser,
    Drop,
}

/// Which items the pane's terminal takes in a drop.
#[derive(Clone, Copy, Default)]
struct Takes {
    files: bool,
    folders: bool,
}

enum DropSelection {
    /// For the pane's terminal to copy. Also says whether an upload could take them instead.
    Items(Vec<PathBuf>, bool),
    TooManyItems,
    Files(Vec<upload::Outgoing>),
    WithFolder(Vec<PathBuf>),
    TooMany,
}

/// Copies need no typed path, so a drop that can be copied is never refused for an unsafe name.
fn pastes_own_paths(paths: &[PathBuf]) -> bool {
    let copyable = paths.len() <= upload::MAX_BATCH_FILES && !paths.iter().any(|path| path.is_dir());
    !copyable || (PASTE_SMALL_FILE_DROPS && typed_paths(paths).is_ok())
}

/// Each path followed by a space, or the name in the first path that can't be typed.
fn typed_paths(paths: &[PathBuf]) -> Result<String, String> {
    paths
        .iter()
        .map(|path| dirs::typed_path(path).map(|typed| typed + " ").ok_or_else(|| untypeable_name(path)))
        .collect()
}

fn untypeable_name(path: &Path) -> String {
    let name = path.iter().find(|part| dirs::typed_path(Path::new(part)).is_none()).unwrap_or(path.as_os_str());
    name.to_string_lossy().replace(dirs::unsafe_to_type, "\u{fffd}")
}

fn inspect_drop(paths: Vec<PathBuf>, takes: Takes) -> anyhow::Result<DropSelection> {
    let folders = paths.iter().filter(|path| path.is_dir()).count();
    let taken = (folders == 0 || takes.folders) && (folders == paths.len() || takes.files);
    let small = folders == 0 && paths.len() <= upload::MAX_BATCH_FILES;
    // An upload cleans a name that a drop would refuse.
    let named = || paths.iter().all(|path| path.file_name().is_some_and(terminal_drop::takes_name));
    if taken && (!small || named()) {
        return Ok(if paths.len() > terminal_drop::MAX_ITEMS {
            DropSelection::TooManyItems
        } else {
            DropSelection::Items(paths, small)
        });
    }
    if folders > 0 {
        return Ok(DropSelection::WithFolder(paths));
    }
    if paths.len() > upload::MAX_BATCH_FILES {
        return Ok(DropSelection::TooMany);
    }
    upload::outgoing(&paths).map(DropSelection::Files)
}

pub(super) struct FileTarget {
    origin: EntityId,
    pub(super) pane: PasteTarget,
    navigation: u64,
    tab: Option<String>,
    retired: Cell<bool>,
}

impl FileTarget {
    pub(super) fn new(ws: &Workspace, pane: PasteTarget, cx: &Context<Workspace>) -> Self {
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

    pub(super) fn is_current_drop(&self, ws: &Workspace) -> bool {
        self.is_current(ws)
            && ws
                .snapshot()
                .window_of(&self.pane.block)
                .and_then(|tab| tab.id())
                .is_some_and(|tab| Some(tab) == self.tab.as_deref())
            && ws.pane_availability(&self.pane.block).is_none()
    }

    /// Whether `ws` can still send the drop. A host switch gives the window another workspace.
    fn takes_drop(&self, ws: &Workspace, cx: &Context<Workspace>) -> bool {
        self.origin == cx.entity_id() && self.is_current_drop(ws)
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

/// After a key, GPUI ignores the pointer and any drop until the mouse moves, and a drag from another app isn't a move.
fn count_as_pointer_input(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    if !window.last_input_was_keyboard() {
        return;
    }
    window.defer(cx, move |window, cx| {
        if cx.has_active_drag() {
            let pressed_button = Some(MouseButton::Left);
            let moved = MouseMoveEvent { position, pressed_button, modifiers: Default::default() };
            window.dispatch_event(PlatformInput::MouseMove(moved), cx);
        }
    });
}

/// Files that another app holds over the window.
pub(crate) struct DesktopDrag {
    pointer: Point<Pixels>,
    outline: DropOutline,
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
        self.surface.desktop_drag = None;
        match *event {
            FileDropEvent::Released { id, position } => {
                count_as_pointer_input(position, window, cx);
                self.released_drop = self
                    .drop_pane_at(position, window)
                    .map(|block| ReleasedDrop { id, target: self.file_drop_target(block, cx) });
            }
            FileDropEvent::ReleaseFinished { id } if self.released_drop.as_ref().is_some_and(|drop| drop.id == id) => {
                self.released_drop = None;
            }
            FileDropEvent::Exited => self.released_drop = None,
            _ => {}
        }
    }

    fn file_drop_target(&self, block: String, cx: &Context<Self>) -> Option<FileTarget> {
        let target = FileTarget::new(self, self.pane_paste_target(Some(block))?, cx);
        target.is_current_drop(self).then_some(target)
    }

    pub(crate) fn desktop_drag_moved(
        &mut self,
        drag: &DragMoveEvent<ExternalPaths>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pointer = drag.event.position;
        count_as_pointer_input(pointer, window, cx);
        // Files already released can wait for their list, and the pointer no longer chooses the pane.
        if self.released_drop.is_some() {
            return;
        }
        self.surface.desktop_drag.get_or_insert_with(|| DesktopDrag { pointer, outline: Default::default() }).pointer =
            pointer;
        cx.notify();
    }

    /// Outlines the pane that would take the files. Returns whether it is still fading in.
    pub(crate) fn paint_desktop_drag(
        &mut self,
        floating: bool,
        (hovered, dark): (bool, bool),
        style: motion::Style,
        now: Instant,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> bool {
        // GPUI drops its record of a drag that ends elsewhere, so an outline can't outlive it.
        let Some(mut drag) = self.surface.desktop_drag.take().filter(|_| cx.has_active_drag()) else { return false };
        let target = self
            .drop_pane_at(drag.pointer, window)
            .filter(|block| {
                hovered && self.made_by_terminal(block) && self.file_drop_target(block.clone(), cx).is_some()
            })
            .and_then(|block| self.painted_bounds(&block).map(|bounds| (block, bounds)));
        let above = target.as_ref().is_some_and(|(block, _)| self.surface.placement.float_of(block).is_some());
        let moving = (target.is_none() || above == floating) && drag.outline.paint(target, dark, style, now, window);
        self.surface.desktop_drag = Some(drag);
        moving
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
        let target = Rc::new(target);
        self.inspecting_drops.retain(|drop| drop.strong_count() > 0);
        self.inspecting_drops.push(Rc::downgrade(&target));
        let paths = paths.paths().to_vec();
        match self.same_machine_claim(&target.pane) {
            Some(claim) => self.paste_if_same_machine(target, claim, paths, cx),
            None => self.copy_dropped_files(target, paths, cx),
        }
    }

    /// Pastes the files' own paths once the server is known to see them, and copies the files otherwise.
    fn paste_if_same_machine(
        &mut self,
        target: Rc<FileTarget>,
        claim: Claim,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let Some(ctl) = self.installed_control().cloned() else { return self.copy_dropped_files(target, paths, cx) };
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        let upload = Self::hold_terminal_upload(cx);
        let (proc, dropped, claimed) = (same_machine::proc_root(cx), paths.clone(), claim.clone());
        let mut proof = self.rt.spawn(async move {
            let wanted = tokio::task::spawn_blocking(move || pastes_own_paths(&dropped)).await;
            wanted.is_ok_and(|wanted| wanted) && same_machine::prove(ctl, claimed, proc).await
        });
        // Keys typed after the drop wait behind this place until the proof settles.
        let (holder, place) = oneshot::channel();
        self.queue_pane_paste(Some(target.pane.block.clone()), PasteContent::Place(holder), cx);
        cx.spawn(async move |_, cx| {
            let _upload = upload;
            let bound = cx.background_executor().timer(PROVE_WITHIN);
            let proven = matches!(select(&mut proof, pin!(bound)).await, Either::Left((Ok(true), _)));
            if proven {
                let place = place.await.ok();
                let _ = window.update(cx, |ws, _, cx| ws.paste_own_paths(&target, &claim, place, &paths, cx));
            } else {
                proof.abort();
                drop(place);
                let _ = window.update(cx, |ws, _, cx| ws.copy_dropped_files(target, paths, cx));
            }
        })
        .detach();
    }

    fn paste_own_paths(
        &mut self,
        target: &FileTarget,
        claim: &Claim,
        place: Option<(PasteTarget, PasteReservation)>,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        let proven = target.takes_drop(self, cx) && self.same_machine_claim(&target.pane).as_ref() == Some(claim);
        let Some((pane, place)) = place.filter(|_| proven) else { return self.insert_file_notice(DROP_STOPPED, cx) };
        let text = match typed_paths(paths) {
            Ok(text) => text,
            Err(name) => {
                self.toast_wrapped(
                    format!("“{name}” has a character that can't be typed safely. Nothing was inserted."),
                    true,
                );
                return cx.notify();
            }
        };
        if self.fits_one_paste(&pane, &text) == Some(false) {
            return self.insert_file_notice(TOO_LONG, cx);
        }
        // The program may have changed its paste mode while the proof ran.
        let place = self.terminals.get(&pane.block).and_then(|term| place.with_current_mode(&term.pane));
        if !place.is_some_and(|place| self.send_pane_paste(&pane, place, &text, cx)) {
            self.insert_file_notice(DROP_STOPPED, cx);
        }
    }

    /// Why a folder or a large drop was refused on This Computer, where these usually paste their paths.
    fn unseen_files_notice(&self, block: &str) -> Option<&'static str> {
        let here = server::same_server(self.endpoint(), &self.local_server)
            && self.snapshot().block(block)?.raw()["host"].is_null();
        here.then(|| if self.transfer_unavailable(Some(block)).is_none() { UNSEEN_UPLOAD } else { UNSEEN })
    }

    pub(super) fn take_retired_file_drop(&mut self) -> Option<ReleasedDrop> {
        // The window still owns the transfer, but a new workspace can only report its rejection.
        self.released_drop.take().map(|drop| ReleasedDrop { id: drop.id, target: None })
    }

    fn copy_dropped_files(&mut self, target: Rc<FileTarget>, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let takes = self.takes_in_drop(&target.pane.block);
        self.inspect_dropped_files(target, paths, takes, cx);
    }

    fn inspect_dropped_files(
        &mut self,
        target: Rc<FileTarget>,
        paths: Vec<PathBuf>,
        takes: Takes,
        cx: &mut Context<Self>,
    ) {
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        let upload = Self::hold_terminal_upload(cx);
        let selection = self.rt.spawn_blocking(move || inspect_drop(paths, takes));
        cx.spawn(async move |_, cx| {
            let _upload = upload;
            let selection = selection.await;
            let _ = window.update(cx, |ws, window, cx| {
                if !target.takes_drop(ws, cx) {
                    return ws.insert_file_notice(DROP_STOPPED, cx);
                }
                let unseen = ws.unseen_files_notice(&target.pane.block);
                match (selection, unseen) {
                    (Ok(Ok(DropSelection::Items(paths, true))), _) if ws.transfer_busy(cx) => {
                        ws.inspect_dropped_files(target, paths, Takes::default(), cx);
                    }
                    (Ok(Ok(DropSelection::Items(paths, small))), _) => ws.run_drop(target, paths, small, cx),
                    (Ok(Ok(DropSelection::TooManyItems)), _) => {
                        let most = terminal_drop::MAX_ITEMS;
                        ws.insert_file_notice(format!("Drop up to {most} files and folders at a time."), cx);
                    }
                    (Ok(Ok(DropSelection::WithFolder(_) | DropSelection::TooMany)), Some(notice)) => {
                        ws.toast_wrapped(notice, true);
                        cx.notify();
                    }
                    (Ok(Ok(DropSelection::WithFolder(paths))), None) => {
                        ws.drop_to_pane_folder(target.pane.block.clone(), paths, window, cx);
                    }
                    (Ok(Ok(DropSelection::TooMany)), None) => {
                        ws.insert_file_notice(format!("Drop up to {} files at a time.", upload::MAX_BATCH_FILES), cx);
                    }
                    (Ok(Ok(DropSelection::Files(files))), _) => ws.upload_dropped_files(&target, files, cx),
                    _ => ws.insert_file_notice(UNREADABLE, cx),
                }
            });
        })
        .detach();
    }

    /// Copies the files with the upload that **Insert File…** uses. The caller has checked the target in this turn.
    pub(super) fn upload_dropped_files(
        &mut self,
        target: &FileTarget,
        files: Vec<upload::Outgoing>,
        cx: &mut Context<Self>,
    ) {
        let window = self.surface.window_handle.downcast::<Self>().expect("workspace window");
        let upload = Self::hold_terminal_upload(cx);
        let send = self.send_insert_files(&target.pane, files, Source::Drop);
        cx.spawn(async move |_, cx| {
            let _upload = upload;
            if let Some(message) = send.await.unwrap_or(Some(UNCONFIRMED)) {
                let _ = window.update(cx, |ws, _, cx| ws.insert_file_notice(message, cx));
            }
        })
        .detach();
    }

    fn takes_in_drop(&self, block: &str) -> Takes {
        if !self.current_control_revision().is_some_and(|r| revision::TERMINAL_DROP.contains(r))
            || !self.made_by_terminal(block)
        {
            return Takes::default();
        }
        let row = self.snapshot().block(block).map(|row| row.raw());
        let kinds = row.and_then(|row| row["drop"].as_array());
        let takes = |kind| kinds.is_some_and(|kinds| kinds.iter().any(|k| k == kind));
        Takes { files: takes("file"), folders: takes("directory") }
    }

    fn file_target_ready(&self) -> bool {
        !self.is_switching()
            && self.switches.host.is_none()
            && self.last_direct_epoch() == self.accepted_epoch()
            && !self.main_tab_creation_pending()
            && self.pending_pane_focus().is_none_or(|focus| focus.block.is_some() && !focus.unanswered())
    }

    pub(super) fn retire_file_targets_if_moved(&self) {
        self.check_staged_copy();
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
pub(super) mod tests;

#[cfg(test)]
#[path = "insert_file/remote_drop_tests.rs"]
pub(super) mod remote_drop_tests;

#[cfg(test)]
#[path = "insert_file/local_drop_tests.rs"]
mod local_drop_tests;
