use std::{
    collections::{HashMap, VecDeque},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rex_core::{server, session};

use super::{Msg, Workspace};

const MAX_ENTRIES: usize = 128;
const MAX_ACTIVE: usize = 4;
const REFRESH: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<String, Entry>,
    active: usize,
    queue: VecDeque<String>,
    refresh_scheduled: bool,
    last_evicted: Option<Instant>,
}

struct Entry {
    value: Option<(String, Option<String>)>,
    updated: Instant,
    pending: bool,
}

impl Entry {
    fn finish(&mut self, value: Option<(String, Option<String>)>, now: Instant) -> bool {
        self.pending = false;
        let changed = self.value != value;
        self.value = value;
        self.updated = now;
        changed
    }
}

impl Cache {
    fn reserve(&mut self, directory: &str, now: Instant) -> bool {
        if self.entries.contains_key(directory) || self.entries.len() < MAX_ENTRIES {
            return true;
        }
        if self.last_evicted.is_some_and(|last| now.duration_since(last) < REFRESH) {
            return false;
        }
        let oldest = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.pending)
            .min_by_key(|(_, entry)| entry.updated)
            .map(|(key, _)| key.clone());
        if let Some(oldest) = oldest {
            self.entries.remove(&oldest);
            self.last_evicted = Some(now);
            true
        } else {
            false
        }
    }
}

fn context_host(current: bool, connected: bool, endpoint: &str, local: &str) -> bool {
    current && connected && server::is_local(endpoint) && server::same_server(endpoint, local)
}

fn current_target<'a>(view: &'a serde_json::Value, tab: &str) -> Option<&'a str> {
    let window = session::windows(view).find(|w| w["window_id"] == tab)?;
    let block = window["focused_block_id"].as_str()?;
    rex_core::view::Window::of(window).block(block).filter(|b| session::is_terminal(b.raw()))?;
    Some(block)
}

fn cached_target<'a>(active: Option<&str>, tabs: &'a [crate::sidebar::CachedTab]) -> Option<&'a str> {
    let tab = tabs.iter().find(|t| Some(t.id.as_str()) == active)?;
    let block = tab.focused_block_id.as_deref()?;
    (tab.blocks.iter().any(|b| b == block) && tab.is_terminal(block)).then_some(block)
}

impl Workspace {
    pub(crate) fn session_context(&mut self, id: &str, current_host: bool, narrow: bool) -> Option<String> {
        if !context_host(current_host, self.is_connected(), self.endpoint(), &self.local_server) {
            return None;
        }
        let block = if id == self.shown_id() {
            current_target(self.snapshot().raw(), self.main_tab_id()?)?
        } else {
            let crate::sidebar::SessionTabsState::Loaded { active_window_id, tabs, .. } =
                self.sidebar_state.tabs_of(id)?
            else {
                return None;
            };
            cached_target(active_window_id.as_deref(), tabs)?
        }
        .to_owned();
        let terminal = self.activity.terminals.get(&block).filter(|t| t.session == id)?;
        let directory = terminal.titles.process.as_ref()?.raw_cwd.clone()?;
        let now = Instant::now();
        if !self.session_context.reserve(&directory, now) {
            return None;
        }
        let entry = self.session_context.entries.entry(directory.clone()).or_insert_with(|| Entry {
            value: None,
            updated: now - REFRESH,
            pending: false,
        });
        if !entry.pending && now.duration_since(entry.updated) >= REFRESH {
            entry.pending = true;
            self.session_context.queue.push_back(directory);
        }
        let label = entry.value.as_ref().map(|(folder, branch)| display_label(folder, branch.as_deref(), narrow));
        self.start_session_context_reads();
        label
    }

    fn start_session_context_reads(&mut self) {
        while self.session_context.active < MAX_ACTIVE {
            let Some(directory) = self.session_context.queue.pop_front() else { break };
            self.session_context.active += 1;
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                let path = directory.clone();
                let value = tokio::task::spawn_blocking(move || lookup(&path)).await.ok().flatten();
                let _ = tx.send(Msg::SessionContext { directory, value });
            });
        }
    }

    pub(super) fn finish_session_context(&mut self, directory: &str, value: Option<(String, Option<String>)>) -> bool {
        let Some(entry) = self.session_context.entries.get_mut(directory).filter(|entry| entry.pending) else {
            return false;
        };
        let changed = entry.finish(value, Instant::now());
        self.session_context.active -= 1;
        self.start_session_context_reads();
        if !self.session_context.refresh_scheduled {
            self.session_context.refresh_scheduled = true;
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                tokio::time::sleep(REFRESH).await;
                let _ = tx.send(Msg::SessionContextRefresh);
            });
        }
        changed
    }

    pub(super) fn refresh_session_context(&mut self) {
        self.session_context.refresh_scheduled = false;
    }
}

fn display_label(folder: &str, branch: Option<&str>, narrow: bool) -> String {
    match (narrow, branch) {
        (true, Some(branch)) => branch.to_owned(),
        (_, Some(branch)) => format!("{folder} · {branch}"),
        (_, None) => folder.to_owned(),
    }
}

fn read_small(path: &Path) -> Option<String> {
    if !std::fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let file =
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut contents = String::new();
    file.take(4097).read_to_string(&mut contents).ok()?;
    (contents.len() <= 4096).then_some(contents)
}

fn lookup(directory: &str) -> Option<(String, Option<String>)> {
    let path = Path::new(directory);
    if !path.is_absolute() || !path.is_dir() {
        return None;
    }
    let folder = path.file_name()?.to_str()?;
    if folder.is_empty() || folder.chars().any(char::is_control) {
        return None;
    }
    let mut branch_name = None;
    for ancestor in path.ancestors().take(32) {
        let dotgit = ancestor.join(".git");
        let metadata = match std::fs::symlink_metadata(&dotgit) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => break,
        };
        let gitdir = if metadata.is_dir() {
            Some(dotgit.clone())
        } else if metadata.is_file() {
            read_small(&dotgit).and_then(|s| {
                s.trim().strip_prefix("gitdir: ").map(|s| {
                    let p = PathBuf::from(s);
                    if p.is_absolute() { p } else { ancestor.join(p) }
                })
            })
        } else {
            None
        };
        if let Some(gitdir) = gitdir
            && let Some(head) = read_small(&gitdir.join("HEAD"))
        {
            let head = head.trim();
            let branch = head
                .strip_prefix("ref: refs/heads/")
                .or_else(|| (head.len() >= 7 && head.bytes().all(|b| b.is_ascii_hexdigit())).then(|| &head[..7]));
            if let Some(branch) = branch.filter(|s| !s.is_empty() && !s.chars().any(char::is_control)) {
                branch_name = Some(branch.to_owned());
            }
        }
        break;
    }
    Some((folder.to_owned(), branch_name))
}

#[cfg(test)]
mod tests {
    use super::{
        Cache, Entry, MAX_ENTRIES, REFRESH, cached_target, context_host, current_target, display_label, lookup,
        read_small,
    };
    use std::fs;
    use std::time::Instant;

    #[test]
    fn reads_folders_branches_worktrees_and_detached_heads() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("one/project");
        let worktree = root.path().join("two/project");
        let other = root.path().join("outside");
        let git = root.path().join("metadata/worktrees/project");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::create_dir_all(&git).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/alpha\n").unwrap();
        fs::write(worktree.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/beta\n").unwrap();
        let label = |path: &std::path::Path| {
            let (folder, branch) = lookup(path.to_str().unwrap()).unwrap();
            branch.map_or_else(|| folder.clone(), |branch| format!("{folder} · {branch}"))
        };
        assert_eq!(label(&repo), "project · alpha");
        assert_eq!(label(&worktree), "project · beta");
        assert_eq!(label(&other), "outside");
        let nested = repo.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join(".git"), "unavailable metadata\n").unwrap();
        assert_eq!(label(&nested), "nested");
        fs::write(git.join("HEAD"), "0123456789abcdef0123456789abcdef01234567\n").unwrap();
        assert_eq!(label(&worktree), "project · 0123456");
        fs::write(git.join("HEAD"), "ref: refs/heads/invalid\u{7}branch\n").unwrap();
        assert_eq!(label(&worktree), "project");
        assert_eq!(lookup("relative"), None);
    }

    #[test]
    fn cache_limits_eviction_when_more_directories_are_visible() {
        let now = Instant::now();
        let mut cache = Cache::default();
        for i in 0..MAX_ENTRIES {
            cache.entries.insert(i.to_string(), Entry { value: None, updated: now, pending: false });
        }
        assert!(cache.reserve("new", now));
        cache.entries.insert("new".into(), Entry { value: None, updated: now, pending: false });
        assert!(!cache.reserve("another", now));
        assert!(cache.reserve("another", now + REFRESH));
        assert_eq!(cache.entries.len(), MAX_ENTRIES - 1);
    }

    #[test]
    fn special_files_are_not_read() {
        let root = tempfile::tempdir().unwrap();
        let fifo = root.path().join("fifo");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        assert_eq!(read_small(&fifo), None);
    }

    #[test]
    fn only_the_connected_current_local_host_supplies_context() {
        let local = "/var/tmp/example/server.sock";
        assert!(context_host(true, true, local, local));
        assert!(!context_host(false, true, local, local));
        assert!(!context_host(true, false, local, local));
        assert!(!context_host(true, true, "https://example.invalid", local));
    }

    #[test]
    fn missing_or_changed_pane_does_not_reuse_the_previous_target() {
        let view = serde_json::json!({"active_window_id":"one", "windows":[
            {"window_id":"one", "focused_block_id":"a", "layers":[{"blocks":[{"block_id":"a", "flavor":"com.superlogical.terminal.shell"}]}]},
            {"window_id":"two", "focused_block_id":"b", "layers":[{"blocks":[{"block_id":"b", "flavor":"com.superlogical.terminal.shell"}]}]},
            {"window_id":"missing", "focused_block_id":"gone", "layers":[]},
            {"window_id":"widget", "focused_block_id":"c", "layers":[{"blocks":[{"block_id":"c", "flavor":"example.widget"}]}]}
        ]});
        assert_eq!(current_target(&view, "one"), Some("a"));
        assert_eq!(current_target(&view, "two"), Some("b"));
        assert_eq!(current_target(&view, "missing"), None);
        assert_eq!(current_target(&view, "widget"), None);
        let (_, active, tabs) = crate::sidebar::parse_view_tabs(&view);
        assert_eq!(cached_target(active.as_deref(), &tabs), Some("a"));
        assert_eq!(cached_target(Some("two"), &tabs), Some("b"));
        assert_eq!(cached_target(Some("missing"), &tabs), None);
        assert_eq!(cached_target(None, &tabs), None);
    }

    #[test]
    fn narrow_labels_keep_the_branch_and_folder_fallback() {
        assert_eq!(display_label("project", Some("alpha"), true), "alpha");
        assert_eq!(display_label("project", Some("alpha"), false), "project · alpha");
        assert_eq!(display_label("outside", None, true), "outside");
    }

    #[test]
    fn an_unchanged_refresh_does_not_need_a_redraw() {
        let now = Instant::now();
        let value = Some(("project".to_owned(), Some("alpha".to_owned())));
        let mut entry = Entry { value: value.clone(), updated: now, pending: true };
        assert!(!entry.finish(value, now + REFRESH));
        assert!(!entry.pending);
        entry.pending = true;
        assert!(entry.finish(Some(("project".to_owned(), Some("beta".to_owned()))), now + REFRESH * 2));
    }
}
