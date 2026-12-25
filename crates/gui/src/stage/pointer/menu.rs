use super::*;

impl Workspace {
    /// A keyboard opening has no pointer position. Start at the first live
    /// row and anchor the menu inside the pane it acts on.
    pub(crate) fn open_terminal_menu(
        &mut self,
        block: &str,
        at: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.pointer_pane_current(block) {
            return false;
        }
        let origin = match at {
            Some(position) => position,
            None => {
                let Some(bounds) = self.painted_bounds(block).filter(|_| !self.projected(block)) else { return false };
                bounds.center()
            }
        };
        if self.surface.key.allows_stage_input() {
            self.probe_transfer_support(cx);
        }
        let entries = self.terminal_menu(block);
        if entries.is_empty() {
            return false;
        }
        self.open_context_menu(entries, Some(block.to_owned()), origin, cx);
        if at.is_none()
            && let Some(menu) = self.surface.menu.as_mut()
        {
            menu.step(1);
        }
        true
    }

    pub fn terminal_menu(&self, block: &str) -> Vec<Entry> {
        let selected = self.terminals.get(block).is_some_and(|t| t.frame.selection.iter().any(Option::is_some));
        if !self.surface.key.allows_stage_input() {
            return if self.is_layer_stage() {
                pane_window_entries(
                    selected,
                    self.tiled_anchor(block).is_some(),
                    self.made_by_terminal(block),
                    &self.keys,
                )
            } else {
                Vec::new()
            };
        }
        let terminal = self.block_presentation(block).view == rex_core::block_view::View::Terminal;
        let clears = terminal && self.made_by_terminal(block);
        let transfer = self.transfer_unavailable(Some(block));
        super::terminal_entries(
            selected,
            self.surface.placement.float_of(block).is_some(),
            self.header_allow(block),
            &self.keys,
        )
        .into_iter()
        .filter(|entry| !matches!(entry, Entry::Item(item) if item.action.as_ref().is_some_and(|cmd| !self.allows_quick_command(cmd))))
        .map(|entry| match entry {
            Entry::Item(ref item) if item.action == Some(Command::ShowPaneWindow) => {
                match self.pane_window_scope(Some(block)) {
                    Ok(_) => entry,
                    Err(why) => entry.enabled(false).reason(why),
                }
            }
            Entry::Item(ref item) if item.action == Some(Command::ShowProgramResume) => {
                entry.enabled(self.resume_menu_ready(block))
            }
            Entry::Item(ref item) if crate::contextmenu::is_transfer(item.action.as_ref()) => match transfer {
                Some(why) => entry.enabled(false).hint(Some(why.brief().to_owned())),
                None => entry,
            },
            Entry::Item(ref item)
                if !terminal
                    && matches!(
                        item.action.as_ref(),
                        Some(Command::Copy) | Some(Command::Paste) | Some(Command::SelectAll)
                    ) =>
            {
                entry.enabled(false)
            }
            Entry::Item(ref item)
                if matches!(item.action.as_ref(), Some(Command::ClearTerminal) | Some(Command::ResetTerminal)) =>
            {
                entry.enabled(clears)
            }
            _ => entry,
        })
        .collect()
    }
}

fn copy_block_id_entry(keys: &crate::keybind::Keymap) -> Entry {
    Entry::item("Copy Block ID", Command::CopyPaneId).icon(IconName::Copy).hint(keys.hint(&Command::CopyPaneId))
}

/// The rows of a terminal pane's menu. Copy needs a selection; Float and
/// Zoom follow the same rules as the pane's header buttons, except that a
/// floating pane can always dock.
pub fn terminal_entries(
    selected: bool,
    floating: bool,
    allow: header::Allow,
    keys: &crate::keybind::Keymap,
) -> Vec<Entry> {
    let zoom = if allow.zoomed { "Unzoom Pane" } else { "Zoom Pane" };
    // The Mac's rows and groups, with this client's own rows in the group
    // each belongs to: Select All with Copy and Paste, and Rename and Clear
    // with the rows that act on the pane rather than its layout. File
    // transfers are a separate Linux workflow, after those groups.
    vec![
        Entry::item("Copy", Command::Copy).icon(IconName::Copy).hint(keys.hint(&Command::Copy)).enabled(selected),
        Entry::item("Paste", Command::Paste).icon(IconName::ClipboardPaste).hint(keys.hint(&Command::Paste)),
        Entry::item("Select All", Command::SelectAll).icon(IconName::LassoSelect).hint(keys.hint(&Command::SelectAll)),
        Entry::Separator,
        Entry::item("Split Right", Command::SplitRight).icon(IconName::Columns2).hint(keys.hint(&Command::SplitRight)),
        Entry::item("Split Left", Command::SplitLeft).icon(IconName::Columns2),
        Entry::item("Split Down", Command::SplitDown).icon(IconName::Rows2).hint(keys.hint(&Command::SplitDown)),
        Entry::item("Split Up", Command::SplitUp).icon(IconName::Rows2),
        Entry::item(if floating { "Dock Pane" } else { "Float Pane" }, Command::FloatPane)
            .icon(IconName::Layers2)
            .enabled(floating || allow.enabled(header::HeaderBtn::Float)),
        Entry::item(crate::commands::SHOW_PANE_WINDOW, Command::ShowPaneWindow)
            .icon(IconName::ExternalLink)
            .hint(keys.hint(&Command::ShowPaneWindow)),
        Entry::item(zoom, Command::Zoom)
            .icon(if allow.zoomed { IconName::Minimize2 } else { IconName::Maximize2 })
            .hint(keys.hint(&Command::Zoom))
            .enabled(!floating && allow.enabled(header::HeaderBtn::Zoom)),
        Entry::Separator,
        Entry::item("Rename Pane…", Command::RenamePane).icon(IconName::Pencil),
        copy_block_id_entry(keys),
        Entry::item(crate::workspace::resume_card::LABEL, Command::ShowProgramResume).icon(IconName::Info),
        Entry::item("Clear Terminal", Command::ClearTerminal)
            .icon(IconName::Eraser)
            .hint(keys.hint(&Command::ClearTerminal)),
        Entry::item("Close Pane", Command::ClosePane).icon(IconName::X).hint(keys.hint(&Command::ClosePane)).danger(),
        Entry::item("Reset Terminal", Command::ResetTerminal)
            .icon(IconName::RotateCcw)
            .hint(keys.hint(&Command::ResetTerminal)),
        Entry::Separator,
        Entry::item("Upload to Pane Folder…", Command::UploadToPane).icon(IconName::ArrowUp),
        Entry::item("Download from Pane…", Command::DownloadFromPane).icon(IconName::ArrowDown),
    ]
}

fn pane_window_entries(selected: bool, can_dock: bool, clears: bool, keys: &crate::keybind::Keymap) -> Vec<Entry> {
    let row = |title, cmd: Command, icon| {
        let hint = keys.hint(&cmd);
        Entry::item(title, cmd).hint(hint).icon(icon)
    };
    vec![
        row("Copy", Command::Copy, IconName::Copy).enabled(selected),
        row("Paste", Command::Paste, IconName::ClipboardPaste),
        row("Find…", Command::Find, IconName::Search),
        Entry::submenu(
            "Terminal",
            vec![
                row("Select All", Command::SelectAll, IconName::LassoSelect),
                row("Rename Pane…", Command::RenamePane, IconName::Pencil),
                copy_block_id_entry(keys),
                row("Clear Terminal", Command::ClearTerminal, IconName::Eraser).enabled(clears),
                row("Reset Terminal", Command::ResetTerminal, IconName::RotateCcw).enabled(clears),
            ],
        ),
        Entry::Separator,
        row("Dock Pane", Command::FloatPane, IconName::Layers2).enabled(can_dock),
        row("Minimize Floating Window", Command::MinimizePane, IconName::Minus),
        row("Close Pane", Command::ClosePane, IconName::X).danger(),
    ]
}
