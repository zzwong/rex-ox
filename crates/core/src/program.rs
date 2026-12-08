//! Which known program a terminal is running, from what the server says
//! about it: the status programs report about themselves (OSC 7501's
//! `app`), and the terminal's foreground process with the processes
//! between it and the terminal's own program.
//!
//! The server attributes each status record to the foreground process at
//! the moment it was reported (its `owner`), and keeps idle, done and error
//! records after that process exits. A record counts only while its owner
//! is still in front, so a mark goes when its program does.

use serde_json::Value;

pub mod status;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Program {
    Aider,
    Amp,
    Antigravity,
    ClaudeCode,
    Codex,
    Copilot,
    CursorAgent,
    GeminiCli,
    Herdr,
    OpenCode,
    Pi,
    QwenCode,
}

impl Program {
    pub const ALL: [Program; 12] = [
        Self::Aider,
        Self::Amp,
        Self::Antigravity,
        Self::ClaudeCode,
        Self::Codex,
        Self::Copilot,
        Self::CursorAgent,
        Self::GeminiCli,
        Self::Herdr,
        Self::OpenCode,
        Self::Pi,
        Self::QwenCode,
    ];

    /// What the program calls itself, for a tooltip or a list.
    pub fn name(self) -> &'static str {
        match self {
            Self::Aider => "Aider",
            Self::Amp => "Amp",
            Self::Antigravity => "Antigravity",
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Copilot => "GitHub Copilot CLI",
            Self::CursorAgent => "Cursor Agent",
            Self::GeminiCli => "Gemini CLI",
            Self::Herdr => "herdr",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::QwenCode => "Qwen Code",
        }
    }

    /// A stable identifier, such as for the file that holds its mark.
    pub fn key(self) -> &'static str {
        match self {
            Self::Aider => "aider",
            Self::Amp => "amp",
            Self::Antigravity => "antigravity",
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Copilot => "copilot",
            Self::CursorAgent => "cursor-agent",
            Self::GeminiCli => "gemini-cli",
            Self::Herdr => "herdr",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::QwenCode => "qwen-code",
        }
    }

    /// The program a name stands for: an `app` a program reported, the
    /// name of an executable or script, or an npm or PyPI package. Names
    /// that several unrelated tools use, such as `goose` or `cursor` (the
    /// editor's launcher), stand for nothing.
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        Some(match name.as_str() {
            "aider" | "aider-chat" => Self::Aider,
            "amp" => Self::Amp,
            "agy" | "antigravity" | "antigravity-cli" | "google-antigravity" | "google antigravity" => {
                Self::Antigravity
            }
            "claude" | "claude-code" => Self::ClaudeCode,
            "codex" => Self::Codex,
            "copilot" => Self::Copilot,
            "cursor-agent" => Self::CursorAgent,
            "gemini" | "gemini-cli" => Self::GeminiCli,
            "herdr" | "herdr-linux-x86_64" | "herdr-linux-aarch64" | "herdr-macos-x86_64" | "herdr-macos-aarch64" => {
                Self::Herdr
            }
            "opencode" | "opencode-ai" => Self::OpenCode,
            "pi" | "pi-coding-agent" => Self::Pi,
            "qwen" | "qwen-code" => Self::QwenCode,
            _ => return None,
        })
    }
}

/// A process as `process` and `process_changed` describe it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: u64,
    pub name: String,
    pub argv0: Option<String>,
    pub script: Option<String>,
    pub invoked_path: Option<String>,
}

impl Process {
    pub fn parse(v: &Value) -> Option<Self> {
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Self {
            pid: v["pid"].as_u64()?,
            name: text("name")?,
            argv0: text("argv0"),
            script: text("script"),
            invoked_path: text("invoked_path"),
        })
    }

    /// The program the process's names say it is. An interpreter or a
    /// launcher (`node`, `bun`, `python3`, `sh`, `npx`) is not the program:
    /// its script, if the server names one, is looked at first, then how it
    /// was started, then the executable, which for a versioned install such
    /// as `~/.local/share/claude/versions/2.1.0` names only the version.
    /// `npx` keeps the package it runs in its argv0 (`npm exec
    /// @openai/codex`), and that package's last part names it.
    pub fn program(&self) -> Option<Program> {
        let script = self.script.as_deref();
        script
            .map(base)
            .into_iter()
            .chain(script.and_then(package))
            .chain(self.argv0.as_deref().map(|a| base(a.trim_start_matches('-'))))
            .chain(self.invoked_path.as_deref().map(base))
            .chain([base(&self.name)])
            .find_map(Program::named)
    }

    fn is(&self, owner: &Owner) -> bool {
        self.pid == owner.pid && self.name == owner.name
    }
}

/// The file name in `path`, without an extension a script would carry.
fn base(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    [".js", ".mjs", ".cjs", ".ts", ".py", ".exe", ".cmd"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .filter(|stem| !stem.is_empty())
        .unwrap_or(name)
}

/// The npm package a script belongs to, unscoped: `codex` for
/// `…/node_modules/@openai/codex/bin/codex.js`. A package installed inside
/// another one is the program that runs, so the last `node_modules` counts.
fn package(path: &str) -> Option<&str> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let at = parts.iter().rposition(|p| *p == "node_modules")?;
    match parts.get(at + 1)? {
        scope if scope.starts_with('@') => parts.get(at + 2).copied(),
        name => Some(name),
    }
}

/// The foreground process when a status record was reported, by the pid and
/// name the server gave it. The name guards against a reused pid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub pid: u64,
    pub name: String,
}

impl Owner {
    pub fn parse(v: &Value) -> Option<Self> {
        Some(Self { pid: v["pid"].as_u64()?, name: v["name"].as_str()?.to_owned() })
    }
}

/// What a status record says about who reported it.
#[derive(Clone, Copy, Debug)]
pub struct Report<'a> {
    pub app: &'a str,
    pub owner: Option<&'a Owner>,
}

/// The known program a terminal is running.
///
/// `front` is the foreground process, then the processes between it and
/// the terminal's program, nearest first, as `process` and
/// `process_changed` list them. `reports` are the terminal's status records,
/// the root record first.
///
/// The nearest process that can be identified decides, so an editor an
/// agent opens over itself leaves the pane the agent's. For each process,
/// what it reported about itself comes before what its names suggest: a
/// node script that reports `app=pi` is Pi, and when a report and a name
/// both name known programs and disagree, the report wins. A report naming
/// a program this table doesn't know leaves the names to decide.
///
/// A record whose owner isn't in front, or that doesn't say who its owner
/// is, is left out: it was reported by a program that has exited, or that
/// can't be told apart from one that has. With nothing in front known,
/// there is no program, which is what a shell at its prompt gets.
pub fn identify<'a>(front: &[Process], reports: impl IntoIterator<Item = Report<'a>>) -> Option<Program> {
    let reports: Vec<Report<'a>> = reports.into_iter().collect();
    front.iter().find_map(|p| {
        reports
            .iter()
            .filter(|r| r.owner.is_some_and(|o| p.is(o)))
            .find_map(|r| Program::named(r.app))
            .or_else(|| p.program())
    })
}

/// The `app` the nearest process in front reported about itself, whether
/// or not this table knows it, under the same rule `identify` follows for
/// which reports count: one left by a program that exited names nothing.
pub fn reported<'a>(front: &[Process], reports: impl IntoIterator<Item = Report<'a>>) -> Option<&'a str> {
    let reports: Vec<Report<'a>> = reports.into_iter().collect();
    front.iter().find_map(|p| reports.iter().find(|r| r.owner.is_some_and(|o| p.is(o))).map(|r| r.app))
}

/// The foreground process and its ancestors from a `process` result or a
/// `process_changed` event, nearest first. Empty when nothing is in front
/// or the server can't read it.
pub fn front(process: &Value) -> Vec<Process> {
    let Some(foreground) = Process::parse(&process["foreground"]) else { return Vec::new() };
    let ancestors = process["ancestors"].as_array().into_iter().flatten().filter_map(Process::parse);
    std::iter::once(foreground).chain(ancestors).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn proc(pid: u64, name: &str, argv0: &str, script: Option<&str>) -> Process {
        Process {
            pid,
            name: name.into(),
            argv0: Some(argv0.into()),
            script: script.map(str::to_owned),
            invoked_path: None,
        }
    }

    fn shell() -> Process {
        proc(10, "zsh", "-zsh", None)
    }

    fn owner(p: &Process) -> Owner {
        Owner { pid: p.pid, name: p.name.clone() }
    }

    /// Representative launch shapes and the programs they name.
    #[test]
    fn each_launch_maps_to_its_program() {
        let claude_versioned = Process {
            pid: 20,
            name: "0.0.0".into(),
            argv0: Some("claude".into()),
            script: None,
            invoked_path: Some("/home/u/.local/bin/claude".into()),
        };
        let table: &[(&str, Process, Option<Program>)] = &[
            ("claude, a versioned native install", claude_versioned, Some(Program::ClaudeCode)),
            ("claude from npm", proc(21, "node", "node", Some("/u/bin/claude")), Some(Program::ClaudeCode)),
            (
                "claude-code's cli.js run by path",
                proc(22, "node", "node", Some("/u/lib/node_modules/@anthropic-ai/claude-code/cli.js")),
                Some(Program::ClaudeCode),
            ),
            ("codex's node launcher", proc(23, "node", "node", Some("/brew/bin/codex")), Some(Program::Codex)),
            (
                "codex.js by path",
                proc(24, "node", "node", Some("/brew/lib/node_modules/@openai/codex/bin/codex.js")),
                Some(Program::Codex),
            ),
            ("codex, the native binary", proc(25, "codex", "codex", None), Some(Program::Codex)),
            ("pi from a bun global bin", proc(26, "bun", "bun", Some("/u/.bun/bin/pi")), Some(Program::Pi)),
            (
                "pi's bundle run by node",
                proc(
                    27,
                    "node",
                    "node",
                    Some("/u/.bun/install/global/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js"),
                ),
                Some(Program::Pi),
            ),
            (
                "gemini's index.js",
                proc(28, "node", "node", Some("/u/node_modules/@google/gemini-cli/dist/index.js")),
                Some(Program::GeminiCli),
            ),
            (
                "opencode's launcher",
                proc(29, "node", "node", Some("/u/node_modules/opencode-ai/bin/opencode")),
                Some(Program::OpenCode),
            ),
            (
                "aider's console script",
                proc(30, "python3.12", "python3", Some("/u/.local/bin/aider")),
                Some(Program::Aider),
            ),
            ("amp", proc(31, "amp", "/u/.amp/bin/amp", None), Some(Program::Amp)),
            (
                "antigravity's native binary",
                Process {
                    pid: 35,
                    name: "agy".into(),
                    argv0: Some("agy".into()),
                    script: None,
                    invoked_path: Some("/home/u/.local/bin/agy".into()),
                },
                Some(Program::Antigravity),
            ),
            ("agy by path", proc(36, "agy", "/u/.local/bin/agy", None), Some(Program::Antigravity)),
            (
                "antigravity-cli's script",
                proc(37, "node", "node", Some("/u/bin/antigravity-cli")),
                Some(Program::Antigravity),
            ),
            ("copilot", proc(32, "node", "node", Some("/u/bin/copilot")), Some(Program::Copilot)),
            ("cursor-agent", proc(33, "cursor-agent", "cursor-agent", None), Some(Program::CursorAgent)),
            ("qwen", proc(34, "node", "node", Some("/u/bin/qwen")), Some(Program::QwenCode)),
            ("herdr, the native binary", proc(39, "herdr", "/u/.local/bin/herdr", None), Some(Program::Herdr)),
            (
                "herdr, the release binary",
                proc(47, "herdr-linux-x86_64", "/u/bin/herdr-linux-x86_64", None),
                Some(Program::Herdr),
            ),
            ("a shell at its prompt", shell(), None),
            ("node running something else", proc(40, "node", "node", Some("/srv/app/server.js")), None),
            ("python -m, which names no script", proc(41, "python3.14", "python3", None), None),
            ("sh -c", proc(42, "bash", "sh", None), None),
            ("npx running a local package", proc(43, "node", "npm exec ./tools/devserver", None), None),
            (
                "npx naming the agent's package",
                proc(46, "node", "npm exec @anthropic-ai/claude-code", None),
                Some(Program::ClaudeCode),
            ),
            ("cursor, the editor's launcher", proc(44, "cursor", "cursor", None), None),
            ("vim", proc(45, "vim", "vim", None), None),
        ];
        for (what, p, want) in table {
            assert_eq!(identify(std::slice::from_ref(p), []), *want, "{what}");
        }
    }

    #[test]
    fn every_program_is_named_by_its_key() {
        for p in Program::ALL {
            assert_eq!(Program::named(p.key()), Some(p), "{}", p.name());
        }
    }

    #[test]
    fn a_wrapper_reporting_agy_is_antigravity() {
        // This launcher's names say nothing, so the `app: "agy"` report is
        // the only thing that identifies the pane's program as Antigravity.
        let wrapper = proc(38, "bash", "sh", None);
        let o = owner(&wrapper);
        let report = Report { app: "agy", owner: Some(&o) };
        assert_eq!(identify(std::slice::from_ref(&wrapper), []), None);
        assert_eq!(reported(std::slice::from_ref(&wrapper), [report]), Some("agy"));
        assert_eq!(identify(std::slice::from_ref(&wrapper), [report]), Some(Program::Antigravity));
        // The desktop app reports its product name, whose case doesn't matter.
        for app in ["antigravity", "Google Antigravity"] {
            let report = Report { app, owner: Some(&o) };
            assert_eq!(identify(std::slice::from_ref(&wrapper), [report]), Some(Program::Antigravity), "{app}");
        }
        assert_eq!(Program::named("google-antigravity"), Some(Program::Antigravity));
        assert_eq!(Program::named("Google Antigravity"), Some(Program::Antigravity));
    }

    #[test]
    fn a_wrapper_takes_the_program_from_what_it_reports() {
        // `sh -c 'node …'`, `npx` and `python -m` all leave a launcher in
        // front, and the server names it as the report's owner.
        for wrapper in [
            proc(50, "bash", "sh", None),
            proc(51, "node", "npm exec /u/src/agent-pkg", None),
            proc(52, "python3.14", "python3", None),
            proc(53, "node", "node", Some("/tmp/x/dist/cli.js")),
        ] {
            let o = owner(&wrapper);
            let report = Report { app: "pi", owner: Some(&o) };
            assert_eq!(identify(std::slice::from_ref(&wrapper), [report]), Some(Program::Pi), "{wrapper:?}");
        }
    }

    #[test]
    fn a_report_wins_over_a_name_it_disagrees_with() {
        let p = proc(60, "codex", "codex", None);
        let o = owner(&p);
        assert_eq!(
            identify(std::slice::from_ref(&p), [Report { app: "claude-code", owner: Some(&o) }]),
            Some(Program::ClaudeCode)
        );
        // A report this table doesn't know names nothing, so the name decides.
        assert_eq!(
            identify(std::slice::from_ref(&p), [Report { app: "cargo", owner: Some(&o) }]),
            Some(Program::Codex)
        );
        // The root record comes first.
        let reports = [Report { app: "pi", owner: Some(&o) }, Report { app: "amp", owner: Some(&o) }];
        assert_eq!(identify(std::slice::from_ref(&p), reports), Some(Program::Pi));
    }

    #[test]
    fn a_report_left_by_a_program_that_exited_counts_for_nothing() {
        let agent = proc(70, "bash", "/bin/bash", None);
        let gone = owner(&agent);
        let stale = || Report { app: "claude", owner: Some(&gone) };
        // Back at the prompt: the idle record the server kept is the agent's.
        assert_eq!(identify(&[shell()], [stale()]), None);
        // Another program in front, unknown or not.
        assert_eq!(identify(&[proc(71, "vim", "vim", None)], [stale()]), None);
        assert_eq!(identify(&[proc(72, "codex", "codex", None)], [stale()]), Some(Program::Codex));
        // A new process that was given the old one's pid has another name.
        assert_eq!(identify(&[proc(70, "vim", "vim", None)], [stale()]), None);
        // A report that doesn't say who made it can't be told from one left behind.
        assert_eq!(identify(std::slice::from_ref(&agent), [Report { app: "claude", owner: None }]), None);
        // Nothing in front that the server can read.
        assert_eq!(identify(&[], [Report { app: "claude", owner: Some(&gone) }]), None);
    }

    #[test]
    fn the_nearest_process_that_is_known_decides() {
        let codex = proc(80, "node", "node", Some("/brew/bin/codex"));
        let editor = proc(81, "nvim", "nvim", None);
        assert_eq!(identify(&[editor.clone(), codex.clone(), shell()], []), Some(Program::Codex));
        let o = owner(&codex);
        assert_eq!(
            identify(&[editor, codex.clone(), shell()], [Report { app: "codex", owner: Some(&o) }]),
            Some(Program::Codex)
        );
        let claude = proc(82, "claude", "claude", None);
        assert_eq!(identify(&[claude, codex, shell()], []), Some(Program::ClaudeCode));
    }

    #[test]
    fn front_reads_the_foreground_then_its_ancestors() {
        let process = json!({
            "child": {"pid": 10, "name": "zsh", "argv0": "-zsh"},
            "foreground": {"pid": 12, "name": "nvim", "argv0": "nvim"},
            "ancestors": [
                {"pid": 11, "name": "node", "argv0": "node", "script": "/b/codex"},
                {"pid": 10, "name": "zsh", "argv0": "-zsh"}
            ]
        });
        let f = front(&process);
        assert_eq!(f.iter().map(|p| p.pid).collect::<Vec<_>>(), [12, 11, 10]);
        assert_eq!(f[1].script.as_deref(), Some("/b/codex"));
        assert!(front(&json!({"foreground": null})).is_empty());
        assert!(front(&json!({})).is_empty());
    }

    #[test]
    fn a_report_names_its_program_only_while_it_is_in_front() {
        let cargo = proc(90, "cargo", "cargo", None);
        let o = owner(&cargo);
        let report = || Report { app: "cargo", owner: Some(&o) };
        assert_eq!(reported(&[cargo.clone(), shell()], [report()]), Some("cargo"));
        assert_eq!(identify(&[cargo, shell()], [report()]), None);
        assert_eq!(reported(&[shell()], [report()]), None);
    }

    #[test]
    fn versioned_claude_code_is_identified_by_its_report_and_argv0() {
        // A versioned binary's process name matches the owner but is not a program alias.
        let process = json!({"foreground": {"pid": 21, "name": "0.0.0", "argv0": "claude"}});
        let record = json!({"effective_app": "claude-code", "owner": {"pid": 21, "name": "0.0.0"}});
        let f = front(&process);
        let o = Owner::parse(&record["owner"]);
        let app = record["effective_app"].as_str().unwrap();
        let report = Report { app, owner: o.as_ref() };
        assert_eq!(identify(&f, [report]), Some(Program::ClaudeCode));
        assert_eq!(reported(&f, [report]), Some("claude-code"));
        assert_eq!(identify(&f, []), Some(Program::ClaudeCode));
    }

    #[test]
    fn owners_parse_with_their_name() {
        assert_eq!(Owner::parse(&json!({"pid": 5, "name": "node"})), Some(Owner { pid: 5, name: "node".into() }));
        assert_eq!(Owner::parse(&json!({"pid": 5})), None);
        assert_eq!(Owner::parse(&Value::Null), None);
    }
}
