use std::{fs, path::Path};

fn compact(code: &str) -> String {
    code.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn rust_sources(dir: &Path, visit: &mut impl FnMut(&Path)) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_stem().unwrap().to_str().unwrap();
        if name == "tests" || name.ends_with("_tests") {
            continue;
        }
        if path.is_dir() {
            rust_sources(&path, visit);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            visit(&path);
        }
    }
}

#[test]
fn rex_active_tab_reads_are_not_stage_queries() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut misses = Vec::new();
    rust_sources(&src, &mut |path| {
        let file = path.strip_prefix(&src).unwrap().to_str().unwrap();
        let mut code = compact(&fs::read_to_string(path).unwrap());
        let allow: &[&str] = match file {
            // The stage selection boundary falls back when there is no surviving local choice.
            "stage/surface.rs" => &[".or_else(|| view.active_window_id())"],
            // The sidebar cache describes other sessions' server state, not the main stage.
            "sidebar.rs" => &[r#"view["active_window_id"].as_str()"#],
            // These are wire-level proofs: they compare an origin or mutation result to Rex's focus.
            "workspace/pane_focus.rs" => &[
                // Without a presenter or Restore fence, input and history follow Rex as usual.
                "fn focused_input_pane_ordinary(&self) -> Option<&str> { self.pending_pane_focus().and_then(|focus| focus.block.as_deref()).or_else(|| self.snapshot().active_window()?.focused_block_id()) }",
                "fn location_ordinary(&self) -> Option<crate::history::Location> { let w = session::active_window(self.snapshot().raw())?;",
                "let active = view.active_window_id();",
                "self.main_tab_id() == self.snapshot().active_window_id()",
                "view.active_window_id() == Some(tab)",
                "session::focused_block(self.snapshot().raw())",
            ],
            "anything.rs" => &[
                "fn push_current_host_ordinary(ws: &Workspace, include_current_session: bool, out: &mut Vec<Place>) { let recent = recent_panes(ws.history.recent()); let snapshot = ws.snapshot().raw(); let focused = session::focused_block(snapshot);",
            ],
            "workspace/remote_control.rs" => {
                &["let tab = if ws.is_quick_terminal() { ws.stage_tab() } else { ws.snapshot().active_window() };"]
            }
            "workspace/switching.rs" => &["view.active_window().and_then(|w| w.id())"],
            // A held Main move is proved only by the pane Rex focused in its own active tab.
            "workspace/directional_hold.rs" => {
                &["(!self.require_active || view.active_window_id() == Some(self.tab.as_str()))"]
            }
            // Startup checks Rex's focus before it admits the walkthrough's first view.
            "workspace/attach_failure.rs" => {
                &["SessionView::of(&view).active_window().and_then(|tab| tab.focused_block_id())"]
            }
            // Reconnect checks whether Rex already focused the exact target before sending another choice.
            "workspace/session_switch.rs" => &[
                "ExactPlace::Tab(tab) => view.active_window().and_then(rex_core::view::Window::id)",
                "ExactPlace::Pane(pane) => view.active_window().is_some_and(|window|",
            ],
            "workspace/navigation.rs" => &[
                "view.active_window_id() != Some(tab_id)",
                "SessionView::of(&view).active_window().unwrap()", // Inline protocol fixture.
            ],
            "workspace/ordered_queue.rs" => &["session::focused_block(&session::unwrap_view(view))"],
            "workspace/float_tab.rs" => &[
                "active: view.active_window_id().map(str::to_owned)",
                "self.float_tab_supported(view.active_window_id() == Some(source))",
                "=> view.active_window().is_some()",
                r#"=> raw["active_window_id"].is_null()"#,
            ],
            "workspace/move_tab.rs" => &[
                "if SessionView::of(&fresh).active_window_id() != Some(tab)",
                "if SessionView::of(&fresh).active_window_id() != Some(tab)",
            ],
            // Without a presenter, drop arrival follows the server's active tab.
            "workspace/tiled_drag.rs" => &["else { view.active_window() }"],
            "workspace/tiled_drag/hover.rs" => &[
                "view.active_window_id().is_some_and(|id| { id != self.origin.tab",
                "&& view.active_window_id().is_some_and(|id| { id != self.to",
            ],
            "workspace/tiled_drag/protocol.rs" => &["view.active_window_id().is_some_and(|id| id == self.active"],
            "workspace/tiled_drag/protocol/cross_tab.rs" => &[
                "let preferred = view.active_window().and_then(Window::focused_block_id)",
                "view.active_window_id().unwrap_or(&job.active)",
                "view.active_window_id() != window.id()",
                // Typing stays paused until Rex's own focus is the dropped pane.
                "!view.active_window().is_some_and(|w| w.id() != Some(&self.origin) && w.focused_block_id() == Some(&self.source))",
            ],
            // These query GPUI's native window activation, not Rex's session view.
            "askpass.rs" => &["cx.active_window().and_then(|w| w.downcast::<Workspace>())"],
            "desktop_theme.rs" => &["cx.active_window().into_iter().chain(cx.windows())"],
            "global_shortcut.rs" => &["cx.active_window()"],
            "updates/notice.rs" => &["self.owner.or_else(|| cx.active_window())"],
            "updates/writer.rs" => &["cx.active_window().map(|window| window.window_id())"],
            "workspace/clipboard.rs" => &["cx.active_window().is_some_and(|active| active.window_id()"],
            "workspace/notifications.rs" => {
                &["cx.active_window().and_then(|w| w.downcast::<Workspace>())", "match cx.active_window()"]
            }
            "workspace/presenter_window.rs" => &["let active = cx.active_window()?.window_id()"],
            _ => &[],
        };
        for site in allow {
            let site = compact(site);
            assert!(code.contains(&site), "stale active-tab allowlist site in {file}: {site}");
            code = code.replacen(&site, "@", 1);
        }
        for read in [
            ".active_window(",
            ".active_window_id(",
            "::active_window",
            "::active_window_id",
            "::focused_block",
            r#"["active_window_id"]"#,
            r#"get("active_window_id")"#,
        ] {
            for (at, _) in code.match_indices(read) {
                let tail = &code[at + read.len()..];
                if read.starts_with("::") && tail.starts_with(|c: char| c == '_' || c.is_ascii_alphanumeric()) {
                    continue;
                }
                if read.starts_with('[') && tail.starts_with('=') && !tail.starts_with("==") {
                    continue; // Synthetic view writes are not reads.
                }
                misses.push(format!("{file}: {read}"));
            }
        }
    });
    assert!(misses.is_empty(), "Use stage_tab for UI queries. Unexpected direct reads: {misses:?}");
}
