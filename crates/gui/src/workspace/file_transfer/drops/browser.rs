//! Read every source ref into private staging before asking the destination for any copies.

use std::{fs::Permissions, os::unix::fs::PermissionsExt};

use anyhow::{Result, ensure};
use rex_core::fs_transfer::browser;
use tempfile::TempDir;

use super::*;
use crate::workspace::file_drag::CopyGuard;

pub(super) struct Read {
    pub(super) destination: Destination,
    ctl: Control,
    connection: u64,
    server: String,
    session: String,
    source: String,
    items: Vec<browser::Item>,
    retirement: watch::Receiver<bool>,
}

impl Workspace {
    pub(in crate::workspace) fn run_browser_copy(
        &mut self,
        target: Rc<FileTarget>,
        guard: CopyGuard,
        destination: terminal_drop::Destination,
        names: Vec<String>,
        items: Vec<browser::Item>,
        cx: &mut Context<Self>,
    ) {
        let Some(ctl) = self.installed_control().cloned() else { return };
        let pane = &target.pane;
        let read = Read {
            destination,
            ctl,
            connection: pane.connection,
            server: pane.server.clone(),
            session: pane.session.clone(),
            source: guard.source().into(),
            retirement: guard.retirement(),
            items,
        };
        self.run_drop_job(target, names, Input::Browser(Box::new(read)), Some(guard), cx);
    }
}

impl Read {
    pub(super) async fn prepare(
        mut self,
        commit: &TransferCommit,
        progress: &watch::Sender<Progress>,
    ) -> Result<(DropPlan, Arc<TempDir>)> {
        let scratch =
            tempfile::Builder::new().prefix("rex-copy-").permissions(Permissions::from_mode(0o700)).tempdir()?;
        let scratch = Arc::new(scratch);
        let mut batch = browser::Batch::new(scratch.clone());
        let mut paths = Vec::new();
        let mut size = 0;
        for item in self.items {
            let source = terminal_drop::Terminal {
                ctl: &self.ctl,
                connection: self.connection,
                server: &self.server,
                session: &self.session,
                block: &self.source,
            };
            let dir = scratch.path().join(paths.len().to_string());
            std::fs::create_dir(&dir)?;
            let downloaded = tokio::select! {
                biased;
                _ = self.retirement.changed() => anyhow::bail!("the source or destination changed"),
                result = browser::stage_after(source, &item, &dir, &mut batch, commit, |reading| {
                    progress.send_modify(|p| p.done = size + reading.done);
                }) => result?,
            };
            size += downloaded.counts.size;
            paths.push(downloaded.path);
        }
        // Repack only validated regular files and folders, never relay untrusted archive headers.
        tokio::task::spawn_blocking(move || {
            let plan = DropPlan::new(&paths)?;
            ensure!(plan.skipped == 0 && plan.size == size, "the staged copy changed");
            Ok((plan, scratch))
        })
        .await?
    }
}
