//! The first crossing can ask for a copy. Only a fresh native drag can offer one.

use std::{fmt, sync::Arc};

use gpui_kit::{App, Global};
use rex_core::{
    fs_transfer::{Progress, TransferCommit, browser},
    server,
    terminal_drop::Terminal,
};

use super::*;
use crate::block_view::FILE_BROWSER;

mod storage;
use storage::Copy;

const READY_FOR: Duration = Duration::from_secs(120);
const READ_FOR: Duration = Duration::from_secs(300);
const MAX_HANDOFFS: usize = 4;

#[derive(PartialEq, Eq)]
struct Origin {
    control: u64,
    navigation: u64,
    connection: u64,
    session: String,
    block: String,
    host_id: String,
    guest: Option<String>,
}

impl Origin {
    fn new(ws: &Workspace, pane: &PasteTarget) -> Option<Self> {
        let block = ws.snapshot().block(&pane.block)?;
        let row = block.raw();
        let server_host = ws.file_drag_host()?;
        let host_id = row["host_id"].as_str().filter(|id| !id.trim().is_empty())?;
        let guest = match &row["host"] {
            Value::Null if host_id == server_host && !server::same_server(&pane.server, &ws.local_server) => None,
            Value::String(id) if !id.trim().is_empty() && host_id != server_host => Some(id.clone()),
            // In particular, failure of a local proof is never authority to download.
            _ => return None,
        };
        (block.creator() == Some("com.superlogical.fs")
            && block.flavor() == Some(FILE_BROWSER)
            && row["drag"] == true
            && pane.is_current(ws)
            && ws.current_control(pane.connection))
        .then(|| Self {
            control: ws.incarnation(),
            navigation: ws.navigation,
            connection: pane.connection,
            session: pane.session.clone(),
            block: pane.block.clone(),
            host_id: host_id.to_owned(),
            guest,
        })
    }
}

pub(super) struct Remote {
    origin: Origin,
    ready_at_press: Option<FileDropId>,
    item: Option<(Selection, browser::Item)>,
}

#[derive(PartialEq, Eq)]
struct Selection {
    name: String,
    folder: String,
    directory: bool,
    size: Option<u64>,
}

fn selected(reply: &Value, rows: &BrowserRows) -> Option<(Selection, browser::Item)> {
    let directory = reply["items"][0]["kind"] == "directory";
    let item = exact_item(reply, rows, directory)?;
    let path = item["path"].as_str()?;
    let folder = Path::new(path).parent()?.to_str()?;
    // Only the remote server can expand ~. Show its full answer in the confirmation.
    if rows.folder.contains('…') || !rows.holds(path) || (!rows.folder.starts_with('~') && rows.folder != folder) {
        return None;
    }
    let selection = Selection {
        name: item["name"].as_str()?.into(),
        folder: folder.into(),
        directory,
        size: item["size"].as_u64(),
    };
    Some((selection, browser::Item::parse(item)?))
}

#[derive(PartialEq, Eq)]
struct Source {
    origin: Origin,
    grid: (u64, u64),
    line: u16,
    rows: BrowserRows,
    selection: Selection,
}

impl Source {
    fn current(&self, ws: &Workspace) -> bool {
        let block = &self.origin.block;
        ws.file_pane_ready(block, true)
            && ws.main_focused_block() == Some(block.as_str())
            && ws.pending_pane_focus().is_none()
            && ws.pane_paste_target(Some(block.clone())).and_then(|pane| Origin::new(ws, &pane)).as_ref()
                == Some(&self.origin)
            && ws.terminals.get(block).is_some_and(|term| term.grid_identity() == self.grid)
            && ws.browser_rows(block, self.line).as_ref() == Some(&self.rows)
    }
}

impl Remote {
    pub(super) fn pressed(ws: &Workspace, pane: &PasteTarget) -> Option<Self> {
        let origin = Origin::new(ws, pane)?;
        let ready_at_press = ws.file_transfer.ready_export.as_ref().map(|ready| ready.copy.id);
        Some(Self { origin, ready_at_press, item: None })
    }

    pub(super) fn current(&self, ws: &Workspace, pane: &PasteTarget) -> bool {
        Origin::new(ws, pane).as_ref() == Some(&self.origin)
    }

    pub(super) fn named(&mut self, reply: Option<&Value>, rows: &BrowserRows) {
        self.item = reply.and_then(|reply| selected(reply, rows));
    }

    pub(super) fn offer(
        self,
        ws: &mut Workspace,
        press: FileDropId,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> bool {
        let Some(drag) = &ws.surface.file_drag else { return false };
        let Some((selection, item)) = self.item else { return false };
        let source =
            Source { origin: self.origin, grid: drag.grid, line: drag.line, rows: drag.rows.clone(), selection };
        if !source.current(ws) || !matches!(drag.answer, Answer::Files(_)) || ws.transfer_exit_pending(cx) {
            return false;
        }
        if cx.try_global::<Handoffs>().is_some_and(|held| held.0.len() >= MAX_HANDOFFS) {
            ws.file_drag_notice("Temporary copies are still in use. Try again in five minutes.", cx);
            return false;
        }
        if let Some(ready) = &ws.file_transfer.ready_export
            && self.ready_at_press == Some(ready.copy.id)
            && source == *ready.copy.source
            && cx.background_executor().now() < ready.expires
        {
            let copy = &ready.copy;
            if !copy.local.unchanged() {
                ws.file_transfer.ready_export = None;
                ws.file_drag_notice("The temporary copy changed. Drag again to download a new copy.", cx);
                return false;
            }
            let paths = FileDragPaths::new([(copy.local.path.clone(), source.selection.directory)]);
            if !window.start_file_copy(press, &paths, cx) {
                return false;
            }
            Handoffs::retain(copy.clone(), cx);
            ws.file_transfer.ready_export = None;
            return true;
        }
        ws.cancel_file_drag();
        ws.confirm_file_export(ExportDownload { source: Arc::new(source), item }, window, cx);
        false
    }
}

#[derive(Clone)]
pub(in crate::workspace) struct ExportDownload {
    source: Arc<Source>,
    item: browser::Item,
}

impl fmt::Debug for ExportDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportDownload").finish_non_exhaustive()
    }
}

impl ExportDownload {
    pub(in crate::workspace) fn current(&self, ws: &Workspace) -> bool {
        self.source.current(ws)
    }
    pub(in crate::workspace) fn block(&self) -> &str {
        &self.source.origin.block
    }
    pub(in crate::workspace) fn folder(&self) -> &str {
        &self.source.selection.folder
    }
    pub(in crate::workspace) fn name(&self) -> &String {
        &self.source.selection.name
    }
    pub(in crate::workspace) fn directory(&self) -> bool {
        self.source.selection.directory
    }

    pub(in crate::workspace) async fn download(
        self,
        from: Terminal<'_>,
        commit: &TransferCommit,
        report: impl FnMut(Progress) + Send,
    ) -> anyhow::Result<Arc<Prepared>> {
        let local = Copy::download(from, &self.item, commit, report).await?;
        Ok(Arc::new(Prepared { id: FileDropId::allocate(), source: self.source, local }))
    }
}

pub(in crate::workspace) struct Prepared {
    id: FileDropId,
    source: Arc<Source>,
    local: Copy,
}

impl PartialEq for Prepared {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for Prepared {}

pub(in crate::workspace) struct Ready {
    copy: Arc<Prepared>,
    expires: Instant,
}

impl Prepared {
    pub(in crate::workspace) fn current(&self, ws: &Workspace) -> bool {
        self.source.current(ws)
    }

    pub(in crate::workspace) fn ready(self: Arc<Self>, cx: &mut Context<Workspace>) -> Ready {
        let id = self.id;
        let expires = cx.background_executor().now() + READY_FOR;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READY_FOR).await;
            let _ = this.update(cx, |ws, _| {
                if let Some(copy) = ws.file_transfer.ready_export.take_if(|ready| ready.copy.id == id) {
                    ws.rt.spawn_blocking(move || drop(copy));
                }
            });
        })
        .detach();
        Ready { copy: self, expires }
    }
}

// A target may read the URI after the drag ends or the source window closes.
#[derive(Default)]
struct Handoffs(Vec<Arc<Prepared>>);
impl Global for Handoffs {}

impl Handoffs {
    fn retain(copy: Arc<Prepared>, cx: &mut App) {
        let id = copy.id;
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
            cx.on_app_quit(|cx| {
                cx.global_mut::<Self>().0.clear();
                async {}
            })
            .detach();
        }
        cx.global_mut::<Self>().0.push(copy);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(READ_FOR).await;
            let expired = cx.update(|cx| {
                let held = &mut cx.global_mut::<Self>().0;
                held.iter().position(|p| p.id == id).map(|index| held.swap_remove(index))
            });
            cx.background_executor().spawn(async move { drop(expired) }).await;
        })
        .detach();
    }
}
