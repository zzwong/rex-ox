//! Block presentation shared by pane headers, content and navigation.

use rex_core::{
    block_view::{Interface, View},
    session,
};

use crate::{
    activity::{TerminalTitles, clean_title_text},
    icons::IconName,
    workspace::Workspace,
};

pub(crate) const FILE_BROWSER: &str = "com.superlogical.fs.browser";

pub struct Presentation {
    pub view: View,
    pub title: String,
    pub icon: IconName,
    pub placeholder: Option<String>,
}

pub fn presentation(kind: Option<&str>, title: Option<&str>) -> Presentation {
    interface_presentation(&Interface::from_flavor(kind), title)
}

pub fn interface_presentation(interface: &Interface, title: Option<&str>) -> Presentation {
    let p = interface.presentation(title);
    let icon = if interface.flavor() == Some(FILE_BROWSER) { IconName::Folder } else { icon(p.view) };
    Presentation { icon, view: p.view, title: p.title, placeholder: p.placeholder }
}

pub fn icon(view: View) -> IconName {
    match view {
        View::Terminal => IconName::Terminal,
        View::Onboarding => IconName::Sparkles,
        View::Unsupported => IconName::Square,
    }
}

/// A control sample is atomic, including an empty reset. The mirror and
/// view can supply legacy text, but neither can identify its writer.
pub(crate) fn terminal_title(
    prefer_generated: bool,
    label: Option<&str>,
    titles: Option<&TerminalTitles>,
    legacy: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if let Some(label) = label.and_then(clean_title_text) {
        return Some(label);
    }
    let process = titles.and_then(|titles| titles.process.as_ref());
    let sample = titles.and_then(|titles| titles.control.as_ref());
    let osc = match sample {
        Some(sample) if !sample.text.is_empty() => Some(sample.text.clone()),
        Some(_) => None,
        None => legacy().and_then(|text| clean_title_text(&text)),
    };
    let prefer_osc = !prefer_generated
        || titles.is_none_or(|titles| !titles.process_sampled)
        || sample
            .and_then(|s| s.owner.as_ref())
            .is_none_or(|owner| process.is_some_and(|p| !p.shell && p.owner == *owner));
    if prefer_osc && osc.is_some() {
        return osc;
    }
    let process = process?;
    let Some(cwd) = process.cwd.as_deref() else { return Some(process.name.clone()) };
    let home = titles.and_then(|titles| titles.home.as_deref());
    Some(format!("{} {}", process.name, title_directory(cwd, home)))
}

pub(crate) fn title_directory(cwd: &str, home: Option<&str>) -> String {
    let Some(home) = home.filter(|home| !home.is_empty()) else { return cwd.to_owned() };
    let prefix = home.trim_end_matches('/');
    if !cwd.is_empty() && cwd.trim_end_matches('/') == prefix {
        return "~".to_owned();
    }
    if let Some(relative) = cwd.strip_prefix(prefix).and_then(|suffix| suffix.strip_prefix('/'))
        && !relative.is_empty()
        && !relative.split('/').any(|part| part == "..")
    {
        return format!("~/{relative}");
    }
    cwd.to_owned()
}

impl Workspace {
    pub fn is_terminal_block(&self, block: &str) -> bool {
        self.snapshot().block(block).is_some_and(|b| session::is_terminal(b.raw()))
    }

    pub fn block_presentation(&self, block: &str) -> Presentation {
        let snapshot = self.snapshot();
        if let Some(b) = snapshot.block(block) {
            let raw = b.raw();
            let label = session::block_label(b);
            let title = if session::is_terminal(raw) {
                self.resolved_terminal_title(block, label, raw["title"].as_str())
            } else {
                label.or_else(|| raw["title"].as_str()).map(str::to_owned)
            };
            return interface_presentation(&Interface::of_row(raw), title.as_deref());
        }
        self.sidebar_state
            .block_presentation(block, &self.activity, &self.settings)
            .unwrap_or_else(|| presentation(None, None))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::activity::Activity;

    #[::core::prelude::v1::test]
    fn terminal_title_precedence() {
        let cases = [
            ("bash", json!({"pid": 7, "name": "bash"}), "Shell OSC", "bash ~", "Shell OSC"),
            ("bash", json!({"pid": 8, "name": "vim"}), "Exited OSC", "bash ~", "Exited OSC"),
            ("bash", json!({"pid": 7, "name": "vim"}), "Reused PID", "bash ~", "Reused PID"),
            ("vim", json!({"pid": 7, "name": "vim"}), "Program OSC", "Program OSC", "Program OSC"),
            ("vim", json!({"pid": 7}), "Unknown OSC", "Unknown OSC", "Unknown OSC"),
            ("vim", json!(null), " Legacy\u{1b} title ", "Legacy title", "Legacy title"),
            ("vim", json!({"pid": 7, "name": "vim"}), " \u{1b} ", "vim ~", "vim ~"),
        ];
        for (program, owner, text, on, off) in cases {
            let mut activity = Activity::default();
            activity.load_front(
                "s",
                "b",
                &json!({
                    "foreground": {"pid": 7, "name": program, "cwd": "/home/test"}, "home": "/home/test",
                }),
                1,
            );
            activity.sample_title("s", "b", &json!({"title": text, "owner": owner}), 2, true);
            for (prefer, expected) in [(true, on), (false, off)] {
                let titles = activity.titles("b");
                let legacy = || panic!("a control sample must outrank the mirror, including a reset");
                assert_eq!(terminal_title(prefer, None, titles, legacy).as_deref(), Some(expected));
                assert_eq!(terminal_title(prefer, Some(" Build \n"), titles, legacy).as_deref(), Some("Build"));
            }
        }
        for prefer in [false, true] {
            assert_eq!(terminal_title(prefer, None, None, || Some(" Mirror\u{7} ".into())).as_deref(), Some("Mirror"));
            assert_eq!(terminal_title(prefer, None, None, || None), None);
        }
    }

    #[::core::prelude::v1::test]
    fn title_survives_a_delayed_process_sample_but_not_a_confirmed_exit() {
        let mut a = Activity::default();
        a.sample_title("s", "b", &json!({"title": "Program OSC", "owner": {"pid": 8, "name": "vim"}}), 3, false);
        let resolved = |a: &Activity, prefer| terminal_title(prefer, None, a.titles("b"), || None);
        assert_eq!(resolved(&a, true).as_deref(), Some("Program OSC"));
        a.apply_front("s", "b", &json!({"foreground": null}), 4);
        assert_eq!(resolved(&a, true), None);
        assert_eq!(resolved(&a, false).as_deref(), Some("Program OSC"));
    }

    #[::core::prelude::v1::test]
    fn titles_abbreviate_the_server_home_on_component_boundaries() {
        for (cwd, home, expected) in [
            ("/home/test", Some("/home/test"), "~"),
            ("/home/test", Some("/home/test/"), "~"),
            ("/home/test/", Some("/home/test"), "~"),
            ("/home/test/project", Some("/home/test"), "~/project"),
            ("/home/test/project", Some("/home/test/"), "~/project"),
            ("/", Some("/"), "~"),
            ("/etc", Some("/"), "~/etc"),
            ("/etc", Some(""), "/etc"),
            ("/home/test2/project", Some("/home/test"), "/home/test2/project"),
            ("/home/test/../other", Some("/home/test"), "/home/test/../other"),
            ("/home/test/project", None, "/home/test/project"),
            ("$HOME/project", Some("/home/test"), "$HOME/project"),
        ] {
            assert_eq!(title_directory(cwd, home), expected);
        }
    }

    #[::core::prelude::v1::test]
    fn identical_shell_and_program_text_does_not_share_provenance() {
        let mut activity = Activity::default();
        let shell = json!({"foreground": {"pid": 7, "name": "bash", "cwd": "/work"}});
        let job = json!({"foreground": {"pid": 8, "name": "vim", "cwd": "/work"}});
        let title = |pid, name| json!({"title": "Identical", "owner": {"pid": pid, "name": name}});
        let resolved = |a: &Activity| terminal_title(true, None, a.titles("b"), || Some("Delayed mirror".into()));
        activity.load_front("s", "b", &shell, 1);
        activity.sample_title("s", "b", &title(7, "bash"), 2, true);
        assert_eq!(resolved(&activity).as_deref(), Some("bash /work"));
        activity.sample_title("s", "b", &title(8, "vim"), 3, true);
        assert_eq!(resolved(&activity).as_deref(), Some("bash /work"));
        activity.apply_front("s", "b", &job, 4);
        activity.sample_title("s", "b", &title(7, "bash"), 2, false);
        assert_eq!(resolved(&activity).as_deref(), Some("Identical"));
        activity.sample_title("s", "b", &json!({"title": "", "owner": {"pid": 8, "name": "vim"}}), 5, true);
        activity.sample_title("s", "b", &title(8, "vim"), 4, false);
        assert_eq!(activity.titles("b").unwrap().control.as_ref().unwrap().owner, None);
        assert_eq!(resolved(&activity).as_deref(), Some("vim /work"));
        activity.apply_front("s", "b", &shell, 6);
        assert_eq!(resolved(&activity).as_deref(), Some("bash /work"));
    }

    #[::core::prelude::v1::test]
    fn browser_header_icon_keeps_terminal_interface_and_title() {
        let row = json!({"flavor": "com.superlogical.fs.browser", "ui": ["terminal"], "client_api_revision": 47});
        let p = interface_presentation(&Interface::of_row(&row), Some("Files"));
        assert_eq!((p.icon, p.view, p.title.as_str()), (IconName::Folder, View::Terminal, "Files"));
    }

    #[::core::prelude::v1::test]
    fn kinds_choose_header_icon_and_middle() {
        for (kind, title, glyph, view, placeholder) in [
            ("com.superlogical.terminal.shell", "Terminal", IconName::Terminal, View::Terminal, None),
            ("com.superlogical.onboarding.onboarding", "Welcome", IconName::Sparkles, View::Onboarding, None),
            (
                "org.example.widget",
                "Widget",
                IconName::Square,
                View::Unsupported,
                Some("This client cannot display org.example.widget yet."),
            ),
        ] {
            let p = presentation(Some(kind), None);
            assert_eq!(p.title, title);
            assert_eq!(p.icon, glyph);
            assert_eq!(p.view, view);
            assert_eq!(p.placeholder.as_deref(), placeholder);
        }
        let titled = presentation(Some("org.example.widget"), Some("Build preview"));
        assert_eq!(titled.title, "Build preview");
        assert_eq!(titled.icon, IconName::Square);
    }
}
