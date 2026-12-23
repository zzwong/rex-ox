use super::{captions::keybinding_placeholder, *};
use crate::{
    commands::commands,
    switcher::{ListedHost, SESSION_PLACEHOLDER},
};

/// The rows of the rename list for `name` as typed so far.
pub(super) fn rename_rows(target: &Target, name: &str, restore: Option<RestoreBinding>) -> Vec<Item> {
    let mut items = Vec::new();
    if !name.is_empty() {
        items.push(Item::new(&format!("Rename to “{name}”"), Action::Rename(target.clone(), name.to_owned())));
    }
    match target {
        Target::Session(id) => {
            if let Some(binding) = restore {
                items.push(Item::new("Restore Generated Name", Action::RestoreSessionName(id.clone(), binding)));
            }
        }
        Target::Tab(_) | Target::Pane(_) => {
            items.push(Item::new("Restore Default Title", Action::Rename(target.clone(), String::new())));
        }
    }
    items
}

/// The keys a shortcut entry has, each marked as its default, as the Change
/// Keybinding step lists them. Enter on a key takes that one away.
pub(super) fn key_rows(entry: Option<&crate::settings::ShortcutEntry>) -> Vec<Item> {
    let Some(entry) = entry else { return Vec::new() };
    entry
        .effective_keys()
        .into_iter()
        .map(|keys| Item {
            tail: entry.custom_keys.is_none().then(|| "Default".to_owned()),
            ..Item::new(
                &crate::keybind::Chord::parse(keys).map_or_else(|| keys.to_owned(), |chord| chord.to_string()),
                Action::ClearShortcut(entry.id.clone(), keys.to_owned()),
            )
        })
        .collect()
}

/// Puts `rows` in `group` after the row that does `after`, or at the end.
fn insert_after(items: &mut Vec<Item>, after: &Action, rows: Vec<Item>, group: Group) {
    let at = items.iter().position(|i| i.action == *after).map_or(items.len(), |n| n + 1);
    items.splice(at..at, rows.into_iter().map(|i| Item { group, ..i }));
}

/// The current session's tabs and panes, and the other sessions.
pub fn anything(ws: &Workspace) -> Vec<Item> {
    let mut items = Vec::new();
    for (i, w) in session::windows(ws.snapshot().raw()).enumerate() {
        let name = ws.window_name(w, i);
        let id = w["window_id"].as_str().unwrap_or_default().to_owned();
        items.push(Item {
            detail: Some(format!("Tab {} in {}", i + 1, ws.session_label())),
            glyph: Glyph::Icon(IconName::AppWindow),
            ..Item::new(&name, Action::Tab(id))
        });
        for b in session::window_blocks(w) {
            let Some(block) = b["block_id"].as_str() else { continue };
            let p = ws.block_presentation(block);
            let title = if p.view == rex_core::block_view::View::Terminal {
                let Some(title) = ws.terminals.get(block).and_then(|t| t.pane.title()) else { continue };
                title
            } else {
                p.title
            };
            if title == name {
                continue;
            }
            items.push(Item {
                detail: Some(format!("Pane in {name}")),
                glyph: Glyph::Icon(p.icon),
                ..Item::new(&title, Action::Pane(block.to_owned()))
            });
        }
    }
    items.extend(
        sessions(ws)
            .into_iter()
            .filter(|i| !matches!(&i.action, Action::Switch(id) if id == ws.shown_id()))
            .map(|i| Item { glyph: Glyph::Icon(IconName::Layers2), detail: Some("Session".to_owned()), ..i }),
    );
    items
}

fn script_rows(ws: &Workspace) -> Vec<Item> {
    let Some(map) = &ws.server_keymap else { return Vec::new() };
    script_items(map, !ws.key_state.modes.is_empty(), &ws.actions)
}

fn enter_mode_item(title: &str, name: &str) -> Item {
    Item::new(title, Action::Script(crate::actions::MODE_ENTER.to_owned(), Some(json!({"name": name}))))
}

pub(super) fn mode_items(map: Option<&crate::server_keymap::ServerKeymap>) -> Vec<Item> {
    let mut copy = Item::new("copy", Action::Run(Command::CopyMode));
    let modes = map.into_iter().flat_map(|map| &map.modes);
    if modes.clone().any(|mode| mode.name == "copy") {
        copy.detail = Some("Built-in".into());
    }
    std::iter::once(copy).chain(modes.map(|m| enter_mode_item(&m.name, &m.name))).collect()
}

/// Rows for the actions `init.lua` defines, and for its key modes, each
/// with the key that runs it, if one does.
fn script_items(
    map: &crate::server_keymap::ServerKeymap,
    in_mode: bool,
    actions: &crate::actions::ClientActions,
) -> Vec<Item> {
    use crate::actions::{MODE_EXIT, MODE_EXIT_ALL};
    let mut items: Vec<Item> = map
        .actions
        .iter()
        .map(|a| Item {
            keywords: a.keywords.clone(),
            sub: a.description.clone(),
            detail: Some(a.category.clone()),
            ..Item::new(&a.title, Action::Script(a.name.clone(), None))
        })
        .collect();
    items.extend(map.modes.iter().map(|m| enter_mode_item(&format!("Enter Mode: {}", m.name), &m.name)));
    if in_mode {
        items.push(Item::new("Exit Mode", Action::Script(MODE_EXIT.to_owned(), None)));
        items.push(Item::new("Exit All Modes", Action::Script(MODE_EXIT_ALL.to_owned(), None)));
    }
    for item in &mut items {
        if let Action::Script(name, args) = &item.action {
            item.keys = map.key_for(name, args.as_ref(), |name| actions.performs(name)).map(|key| key.hint());
        }
    }
    items
}

/// A row for each floating pane tucked away, to bring it back.
fn minimized_floats(ws: &Workspace) -> Vec<Item> {
    let Some(w) = ws.stage_tab() else { return Vec::new() };
    let tab = ws.shelf_tab();
    crate::float_shelf::minimized_layers(w.raw())
        .map(|layer| {
            let block = tab
                .map_or_else(|| layer.representative(None), |tab| ws.surface.float_shelf.representative(tab, &layer));
            let p = ws.block_presentation(block);
            Item {
                glyph: Glyph::Icon(p.icon),
                ..Item::new(&format!("Restore {}", p.title), Action::Run(Command::RestoreFloat(layer.id.to_owned())))
            }
        })
        .collect()
}

fn shelf_overflow(ws: &Workspace) -> Vec<Item> {
    use crate::float_shelf::RESTORE_LENT;
    let mut rows = Vec::new();
    if let Some(id) = ws.stage_tab().and_then(|w| w.id())
        && let Some(tab) = ws.stage_shelf_tab(id)
    {
        rows.extend(ws.shelf_loans(id).into_iter().filter_map(|lent| {
            let title = ws.block_presentation(ws.lent_title_block(&lent)?).title;
            Some(Item {
                glyph: Glyph::Icon(IconName::ExternalLink),
                sub: Some(RESTORE_LENT.to_owned()),
                ..Item::new(&title, Action::RestoreLent(tab.clone(), lent))
            })
        }));
    }
    rows.extend(minimized_floats(ws));
    rows
}

pub fn themes(ws: &Workspace) -> Vec<Item> {
    let entries = crate::themes::catalog();
    let dark = ws.settings.effective_dark(ws.system_dark);
    let choices = ws.settings.themes();
    let slot = choices.followed(dark);
    let followed = slot.filter(|slot| {
        !slot.catalog_name().is_some_and(|name| {
            entries.iter().any(|e| e.name == name) && crate::themes::load(name).is_some_and(|theme| theme.dark == dark)
        })
    });
    let saved = slot.map_or_else(|| ws.saved_theme_name(), |slot| slot.catalog_name().unwrap_or_default().to_owned());
    theme_rows_with_followed(entries, &saved, followed)
}

/// The Change Theme rows: the saved theme first, each under its label, with
/// the hint that tells a theme from another one reading the same.
#[cfg(test)]
fn theme_rows(entries: Vec<crate::themes::Entry>, saved: &str) -> Vec<Item> {
    theme_rows_with_followed(entries, saved, None)
}

fn theme_rows_with_followed(
    mut entries: Vec<crate::themes::Entry>,
    saved: &str,
    followed: Option<&crate::ghostty_config::source::follow::Slot>,
) -> Vec<Item> {
    // The saved theme comes first, so the picker opens on it even under an editor preview.
    if let Some(i) = entries.iter().position(|e| e.name == saved) {
        let current = entries.remove(i);
        entries.insert(0, current);
    }
    let mut rows: Vec<Item> = entries
        .into_iter()
        .map(|e| Item {
            current: followed.is_none() && e.name == saved,
            detail: e.hint.map(str::to_owned),
            ..Item::new(&e.label, Action::Theme(e.name.clone()))
        })
        .collect();
    if let Some(slot) = followed {
        let mut swatch = [0; 8];
        swatch.copy_from_slice(&slot.theme.ansi[..8]);
        rows.insert(
            0,
            Item {
                sub: Some("Following Ghostty · Read-only".into()),
                current: true,
                theme_swatch: Some(swatch),
                ..Item::new(&slot.label, Action::FollowedTheme)
            },
        );
    }
    rows
}

pub fn sessions(ws: &Workspace) -> Vec<Item> {
    ws.sessions
        .entries
        .iter()
        .map(|s| {
            let current = s.id == ws.shown_id();
            let title = if s.label.is_empty() { "untitled" } else { s.label.as_str() };
            Item {
                glyph: if current { Glyph::Icon(IconName::Check) } else { Glyph::None },
                ..Item::new(title, Action::Switch(s.id.clone()))
            }
        })
        .collect()
}

pub(super) fn setting_step(name: &'static str) -> Option<Mode> {
    let kind = crate::setting_actions::find(name)?.activity_kind();
    crate::setting_actions::row_asks(name).then(|| kind.map_or(Mode::Setting(name), Mode::StatusOptions))
}

pub(super) fn status_title(kind: ActivityKind) -> String {
    format!("{} Status", kind.label())
}

pub(super) fn status_rows(kind: ActivityKind, rule: &ActivityRule) -> Vec<Item> {
    let toggle = |title, on, edit| Item {
        tail: Some(if on { "On" } else { "Off" }.to_owned()),
        ..Item::new(title, Action::EditStatus(kind, edit))
    };
    let mut rows = vec![
        toggle("Enable status", rule.enabled, StatusEdit::Enabled),
        toggle("Show activity in tabs", rule.tabs, StatusEdit::Tabs),
        toggle("Show system notifications", rule.notifications, StatusEdit::Notifications),
        toggle("Badge Dock icon", rule.dock_badge, StatusEdit::DockBadge),
        toggle("Play sound", rule.play_sound, StatusEdit::PlaySound),
    ];
    if rule.play_sound {
        rows.push(Item {
            tail: Some(rule.sound.label().to_owned()),
            ..Item::new("Sound", Action::OpenStatusSound(kind))
        });
    }
    rows
}

pub(super) fn status_sound_rows(kind: ActivityKind, sound: SoundChoice) -> Vec<Item> {
    SoundChoice::OFFERED
        .iter()
        .map(|&choice| Item {
            current: choice == sound,
            ..Item::new(choice.label(), Action::EditStatus(kind, StatusEdit::Sound(choice)))
        })
        .collect()
}

pub(super) fn refresh_status_tails(items: &mut [Item], settings: &Settings) {
    for item in items {
        if let Action::Run(Command::Setting(name, None)) = &item.action
            && let Some(decl) = crate::setting_actions::find(name).filter(|d| d.activity_kind().is_some())
        {
            item.tail = Some(decl.palette_tail(settings));
        }
    }
}

impl Workspace {
    /// A list's rows, the index from which rows wait for typing, and the
    /// field's placeholder. `None`, with a toast saying why, when the list
    /// would have nothing to offer.
    pub(super) fn page(
        &mut self,
        mode: &Mode,
        quick_switch: Option<QuickSwitch>,
    ) -> Option<(Vec<Item>, usize, SharedString)> {
        if self.is_quick_terminal()
            && !matches!(
                mode,
                Mode::Commands
                    | Mode::RestoreFloats
                    | Mode::Rename(Target::Pane(_))
                    | Mode::Transfer(_)
                    | Mode::Dirs(_)
            )
        {
            return None;
        }
        let all = usize::MAX;
        Some(match mode {
            Mode::Commands => {
                let mut items = commands(&self.keys, &self.settings);
                if !crate::updates::RunningCopy::detect().can_relaunch() {
                    items.retain(|item| {
                        !matches!(item.action, Action::Run(Command::InstallAndRelaunch | Command::RelaunchWhenIdle))
                    });
                }
                let front = self.main_tab_id();
                if front.is_some_and(|w| self.tab_flags(w).muted)
                    && let Some(row) = items.iter_mut().find(|i| i.action == Action::Run(Command::ToggleMuteTab(None)))
                {
                    row.title = "Unmute Tab".into();
                }
                // Disconnect and Remove name a host, so the Mac leaves them
                // out until there is one to name.
                leave_out_empty_host_rows(&mut items, &self.listed_hosts());
                let mut floats = minimized_floats(self);
                floats.extend(self.pane_window_loans().into_iter().filter_map(|(tab, lent)| {
                    let title = self.block_presentation(self.lent_title_block(&lent)?).title;
                    Some(Item {
                        glyph: Glyph::Icon(IconName::ExternalLink),
                        sub: Some(title),
                        ..Item::new("Restore Pane to This Window", Action::RestoreLent(tab, lent))
                    })
                }));
                insert_after(&mut items, &Action::Run(Command::MinimizeFloats), floats, Group::Pane);
                if self.is_quick_terminal() {
                    items.retain(|row| row.action.shortcut_command().is_some_and(|cmd| self.allows_quick_command(cmd)));
                    return Some((items, all, "Search commands…".into()));
                }
                insert_after(&mut items, &Action::OpenStep(Mode::Modes), script_rows(self), Group::Keys);
                let typed_only = items.len();
                items.extend(anything(self).into_iter().map(|i| {
                    let group = if matches!(i.action, Action::Switch(_)) { Group::Sessions } else { Group::Tabs };
                    Item { group, ..i }
                }));
                (items, typed_only, "Search commands, sessions, and tabs…".into())
            }
            Mode::Anything => {
                if quick_switch.is_none() {
                    self.favorite_tabs = crate::anything::favorites::load();
                }
                self.read_unlisted_sessions();
                (
                    crate::anything::items(self, quick_switch.is_some()),
                    all,
                    "Go to a session, tab, pane or program…".into(),
                )
            }
            Mode::RestoreFloats => (shelf_overflow(self), all, "Restore Floating Window…".into()),
            Mode::Themes => (themes(self), all, "Select Theme…".into()),
            Mode::Modes => (mode_items(self.server_keymap.as_ref()), all, "Search modes...".into()),
            Mode::MoveToTab(block) => {
                let targets = session::move_targets(self.snapshot().raw(), block);
                if targets.is_empty() {
                    self.toast("No other tabs", false);
                    return None;
                }
                let windows: Vec<&Value> = session::windows(self.snapshot().raw()).collect();
                let items = targets
                    .into_iter()
                    .filter_map(|(i, id)| {
                        let name = self.window_name(windows.get(i)?, i);
                        Some(Item {
                            detail: Some(format!("Tab {}", i + 1)),
                            glyph: Glyph::Icon(IconName::AppWindow),
                            ..Item::new(&name, Action::MoveToTab(block.clone(), id))
                        })
                    })
                    .collect();
                (items, all, "Move pane to tab…".into())
            }
            Mode::MoveTabToSession(source) => (self.tab_session_rows(source), all, "Search sessions…".into()),
            Mode::Rename(target) => {
                let current = match target {
                    Target::Tab(w) => session::windows(self.snapshot().raw())
                        .enumerate()
                        .find(|(_, x)| x["window_id"] == w.as_str())
                        .map(|(i, x)| self.window_name(x, i)),
                    Target::Session(id) => Some(self.session_name(id)),
                    Target::Pane(block) => Some(self.block_presentation(block).title),
                };
                (Vec::new(), all, current.unwrap_or_else(|| "Name this tab".to_owned()).into())
            }
            Mode::Sessions => (Vec::new(), all, SESSION_PLACEHOLDER.into()),
            Mode::AddHost => (Vec::new(), all, ADD_HOST_PLACEHOLDER.into()),
            Mode::Confirm(cmd) => {
                let (question, action) = self.confirm_question(cmd)?;
                let items = vec![Item::new(confirm_title(cmd), action), Item::new("Cancel", Action::Back)];
                (items, all, question.into())
            }
            Mode::CheckingRestart => (
                vec![Item::new("Cancel", Action::Back)],
                all,
                crate::server_restart::Unavailable::Checking.message().into(),
            ),
            Mode::RestartServer(target) => (
                vec![
                    Item::new("Cancel", Action::Back),
                    Item::new("Restart Server", Action::RestartServer(target.clone())),
                ],
                all,
                "Restart the Rex server?".into(),
            ),
            Mode::Transfer(page) => {
                let (items, placeholder) = page.rows();
                (items, all, placeholder.into())
            }
            Mode::Dirs(_) => (Vec::new(), all, "~/".into()),
            Mode::Forward => (Vec::new(), all, "Type a port or host:port".into()),
            Mode::Hosts(verb) => {
                let hosts = self.listed_hosts();
                let items = crate::host_picker::rows(*verb, &hosts, &|h| self.host_list_tail(h));
                if items.is_empty() {
                    self.toast(verb.nothing(), false);
                    return None;
                }
                (items, all, verb.placeholder().into())
            }
            Mode::Setting(name) => {
                let decl = crate::setting_actions::find(name)?;
                (decl.values(&self.settings), all, decl.placeholder().into())
            }
            Mode::StatusOptions(kind) => (
                status_rows(*kind, self.settings.activity_rule(*kind)),
                all,
                format!("Search {}…", status_title(*kind)).into(),
            ),
            Mode::StatusSound(kind) => {
                let rule = self.settings.activity_rule(*kind);
                if !rule.play_sound {
                    return None;
                }
                (status_sound_rows(*kind, rule.sound), all, "Select Sound…".into())
            }
            Mode::Keybinding { id, title } => {
                let entry = self.settings.shortcuts.iter().find(|e| e.id == *id);
                (key_rows(entry), all, keybinding_placeholder(title).into())
            }
            // A question opens from the server's event, with `Palette::ask`.
            Mode::Prompt(_) => return None,
        })
    }
}

/// Leaves out the host rows with nothing to act on, as the Mac does with
/// Disconnect and Remove while no remote host is configured.
fn leave_out_empty_host_rows(items: &mut Vec<Item>, hosts: &[ListedHost]) {
    items.retain(|i| match &i.action {
        Action::Run(Command::Host(verb, None)) => !crate::host_picker::hidden(*verb, hosts),
        _ => true,
    });
}

#[cfg(test)]
mod tests;
