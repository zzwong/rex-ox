use std::collections::HashMap;

use super::*;
use crate::{chrome::tab_drag::Scope, switcher::duplicate_session_suffixes, workspace::transfer_tab::NotSent};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabSessionSource {
    pub(super) scope: Scope,
    pub(super) tab: String,
}

impl Workspace {
    pub(crate) fn open_tab_session_picker(&mut self, tab: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab_session_picker_mode(tab) {
            Ok(mode) => self.open_palette(mode, window, cx),
            Err(why) => {
                self.toast(why.message(), false);
                cx.notify();
            }
        }
    }

    pub(crate) fn tab_session_picker_mode(&self, tab: Option<&str>) -> Result<Mode, NotSent> {
        let (scope, tab) = self.tab_session_picker_target(tab)?;
        Ok(Mode::MoveTabToSession(TabSessionSource { scope, tab: tab.to_owned() }))
    }

    pub(super) fn tab_session_rows(&self, source: &TabSessionSource) -> Vec<Item> {
        if !self.can_transfer_tab(&source.scope, &source.tab) {
            return Vec::new();
        }
        fn label(entry: &session::SessionEntry) -> &str {
            if entry.label.is_empty() { "untitled" } else { &entry.label }
        }
        let entries = &self.sessions.entries;
        let mut suffixes: HashMap<_, _> = duplicate_session_suffixes(
            entries
                .iter()
                .enumerate()
                .map(|(i, entry)| (i, source.scope.host.as_str(), label(entry), entry.id.as_str())),
        )
        .collect();
        entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.is_other_tab_session(&entry.id))
            .map(|(i, entry)| {
                let mut title = label(entry).to_owned();
                if let Some(suffix) = suffixes.remove(&i) {
                    title.push_str(&suffix);
                }
                Item {
                    glyph: Glyph::Icon(IconName::Layers2),
                    ..Item::new(&title, Action::MoveTabToSession(source.clone(), entry.id.clone()))
                }
            })
            .collect()
    }

    pub(super) fn refresh_tab_session_picker(&mut self, cx: &App) {
        let Some(p) = self.palette.as_ref() else { return };
        let Mode::MoveTabToSession(source) = &p.mode else { return };
        let rows = self.tab_session_rows(source);
        if rows.iter().map(|row| (&row.action, &row.title)).eq(p.items.iter().map(|row| (&row.action, &row.title))) {
            return;
        }
        if let Some(p) = self.palette.as_mut() {
            p.replace_items(rows, cx);
        }
    }
}
