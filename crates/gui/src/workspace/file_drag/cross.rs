//! The release binds both machines. A delayed answer may not turn insertion into a copy or vice versa.

use std::{cell::Cell, collections::HashSet, rc::Rc};

use rex_core::{fs_transfer::browser::Item, revision::BROWSER_COPY, terminal_drop::Destination};

use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Machine {
    id: String,
    guest: Option<String>,
}

impl Machine {
    pub(super) fn at(ws: &Workspace, block: &str) -> Option<Self> {
        let raw = ws.snapshot().block(block)?.raw();
        let workspace = ws.file_drag_host()?;
        let id = raw["host_id"].as_str().filter(|id| !id.trim().is_empty())?;
        let guest = match &raw["host"] {
            Value::Null if id == workspace => None,
            Value::String(record)
                if id != workspace
                    && !record.trim().is_empty()
                    && BROWSER_COPY.contains(ws.current_control_revision()?) =>
            {
                Some(record.clone())
            }
            _ => return None,
        };
        Some(Self { id: id.into(), guest })
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Route {
    Insert,
    Copy { machine: Machine, grid: (u64, u64), destination: Destination, folder: Option<String> },
}

impl Route {
    pub(super) fn to(ws: &Workspace, source: &Machine, block: &str) -> Option<Self> {
        let machine = Machine::at(ws, block)?;
        let raw = ws.snapshot().block(block)?.raw();
        let shell = raw["flavor"] == session::SHELL_FLAVOR;
        if machine.id == source.id {
            return (shell && machine == *source).then_some(Self::Insert);
        }
        if machine.guest == source.guest {
            return None;
        }
        let term = ws.terminals.get(block)?;
        let (destination, folder) = if shell && raw["creator_name"] == "com.superlogical.terminal" {
            (Destination::Terminal, None)
        } else if raw["flavor"] == FILE_BROWSER && raw["creator_name"] == "com.superlogical.fs" {
            let line = links::row_text(term.pane.terminal()?, 0)?;
            if line.trim().is_empty() || line.contains('…') {
                return None;
            }
            (Destination::Browser, Some(line))
        } else {
            return None;
        };
        Some(Self::Copy { machine, grid: term.grid_identity(), destination, folder })
    }

    pub(super) fn accepts(&self, drag: &FileDrag) -> bool {
        match self {
            Self::Insert => true,
            Self::Copy { destination, .. } => {
                drag.contents.as_ref().is_some_and(|items| *destination == Destination::Terminal || items.len() == 1)
            }
        }
    }
}

pub(super) struct Release {
    pub(super) target: FileTarget,
    pub(super) route: Route,
}

/// Recheck the exact source stream and release pane after reading, before the first destination mutation.
pub(in crate::workspace) struct CopyGuard {
    source: FileTarget,
    target: Rc<FileTarget>,
    retired: Cell<bool>,
    machine: Machine,
    grid: (u64, u64),
    route: Route,
    files: Vec<Dragged>,
}

impl CopyGuard {
    pub(in crate::workspace) fn source(&self) -> &str {
        &self.source.pane.block
    }

    pub(super) fn retire_removed(&self, removed: impl Fn(&str) -> bool) {
        if removed(self.source()) || removed(&self.target.pane.block) {
            self.retired.set(true);
        }
    }

    pub(in crate::workspace) fn current(&self, ws: &Workspace) -> bool {
        let source = self.source();
        let block = &self.target.pane.block;
        !self.retired.get()
            && self.source.is_current_drop(ws)
            && self.target.is_current_drop(ws)
            && ws.snapshot().block(source).is_some_and(|row| {
                let raw = row.raw();
                raw["creator_name"] == "com.superlogical.fs" && raw["flavor"] == FILE_BROWSER && raw["drag"] == true
            })
            && ws.terminals.follows(source)
            && !ws.terminals.is_suppressed(source)
            && ws.term_error(source).is_none()
            && Machine::at(ws, source).as_ref() == Some(&self.machine)
            && ws.terminals.get(source).is_some_and(|term| term.grid_identity() == self.grid)
            && ws.file_pane_ready(block, false)
            && ws.pane_takes(block, &self.files)
            && Route::to(ws, &self.machine, block).as_ref() == Some(&self.route)
    }
}

// Rex follows a link at the root of a drag, even when it sends ordinary links inside an archive.
fn exact_row(row: &str, file: &Dragged) -> bool {
    let mut cells = row.chars();
    let Some(icon) = cells.next() else { return false };
    if icon == '\u{f0c1}' || icon.is_whitespace() || row.contains(['…', '→', char::REPLACEMENT_CHARACTER]) {
        return false;
    }
    let Some(rest) = cells.as_str().strip_prefix(' ').and_then(|s| s.strip_prefix(&file.name)) else { return false };
    let rest = if file.kind == "directory" {
        let Some(rest) = rest.strip_prefix('/') else { return false };
        rest
    } else {
        rest
    };
    if rest.trim_matches(' ').is_empty() {
        return true;
    }
    let Some(columns) = rest.strip_prefix("  ") else { return false };
    let mut fields = columns.split_ascii_whitespace();
    let (Some(size), Some(month), Some(day), Some(time), Some(mode), None) =
        (fields.next(), fields.next(), fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    let size_matches = if file.kind == "directory" {
        size == "-"
    } else {
        size.starts_with(|c: char| c.is_ascii_digit()) && size.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
    };
    size_matches
        && month.len() == 3
        && month.chars().all(|c| c.is_ascii_alphabetic())
        && day.parse::<u8>().is_ok_and(|day| (1..=31).contains(&day))
        && matches!(time.len(), 4 | 5)
        && time.chars().all(|c| c.is_ascii_digit() || c == ':')
        && mode.len() == 9
        && mode.chars().all(|c| "rwx-".contains(c))
}

impl Workspace {
    pub(in crate::workspace) fn check_staged_copy(&self) {
        if let Some(copy) = self.file_transfer.inspecting_copy.upgrade()
            && !copy.current(self)
        {
            copy.retired.set(true);
        }
    }

    pub(super) fn copy_items(&self, drag: &FileDrag, answer: &Answer, reply: &Value) -> Option<Vec<Item>> {
        let Answer::Files(files) = answer else { return None };
        let block = &drag.source.pane.block;
        let raw = self.snapshot().block(block)?.raw();
        if raw["creator_name"] != "com.superlogical.fs" || drag.rows.folder.contains('…') {
            return None;
        }
        let mut names = HashSet::new();
        let terminal = self.terminals.get(block)?.pane.terminal()?;
        let mut pressed = false;
        for file in files {
            if file.name.trim() != file.name
                || file.name.contains("  ")
                || !names.insert(&file.name)
                || file.path.chars().any(dirs::unsafe_to_type)
                || !file.path.strip_prefix('/')?.split('/').all(|part| !matches!(part, "" | "." | ".."))
            {
                return None;
            }
            if exact_row(&drag.rows.pressed, file) {
                pressed = true;
            } else if !(1..terminal.rows().ok()?)
                .any(|line| self.browser_rows(block, line).is_some_and(|row| exact_row(&row.pressed, file)))
            {
                return None;
            }
        }
        let mut refs = HashSet::new();
        let items = reply["items"].as_array()?;
        if !pressed || !items.iter().all(|item| refs.insert(item["ref"].as_str())) {
            return None;
        }
        items.iter().map(Item::parse).collect()
    }

    pub(super) fn finish_file_release(&mut self, drag: FileDrag, cx: &mut Context<Self>) {
        let Phase::Released { at, release } = drag.phase else { return };
        let Release { target, route } = *release;
        if cx.background_executor().now().saturating_duration_since(at) >= FILE_DROP_GRACE {
            return self.file_drag_notice(TIMED_OUT, cx);
        }
        match drag.answer {
            Answer::Refused(notice) => self.file_drag_notice(notice, cx),
            Answer::Files(files) if self.pane_takes(&target.pane.block, &files) => match route {
                Route::Insert => {
                    if self.paste_dragged_files(&target.pane, &files, cx).is_none() {
                        self.file_drag_notice(NOT_INSERTED, cx);
                    }
                }
                Route::Copy { destination, .. } => {
                    let Some(items) = drag.contents else {
                        return self.file_drag_notice("Can’t verify the file or folder. Nothing copied.", cx);
                    };
                    if destination == Destination::Browser && items.len() != 1 {
                        return self.file_drag_notice("Drop one item at a time on a file browser.", cx);
                    }
                    let names = files.iter().map(|file| file.name.clone()).collect();
                    let target = Rc::new(target);
                    let guard = CopyGuard {
                        source: drag.source,
                        target: target.clone(),
                        retired: Cell::new(false),
                        machine: drag.machine,
                        grid: drag.grid,
                        route,
                        files,
                    };
                    self.run_browser_copy(target, guard, destination, names, items, cx);
                }
            },
            _ => {}
        }
    }
}
