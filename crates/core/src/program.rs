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

mod catalog;
pub mod status;

struct ProgramSpec {
    key: &'static str,
    name: &'static str,
    names: &'static [&'static str],
    runtime_aliases: &'static [&'static str],
    app_ids: &'static [&'static str],
    python_scripts: &'static [&'static str],
    agent: bool,
}

macro_rules! define_programs {
    ($(
        $variant:ident => { key: $key:literal, name: $name:literal, names: [$($alias:literal),*],
                            $(runtime_aliases: [$($runtime:literal),+],)?
                            $(app_ids: [$($app_id:literal),+],)?
                            $(python_scripts: [$($script:literal),+],)?
                            agent: $agent:literal, hue: $hue:expr, badge: $badge:expr $(, art: $art:literal)? },
    )+) => {
        // The discriminants index the core and GUI tables. Persist the key, not the index.
        #[repr(u8)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Program {
            $($variant),+
        }

        impl Program {
            pub const ALL: [Program; [$($key),+].len()] = [$(Self::$variant),+];
        }

        static PROGRAM_SPECS: [ProgramSpec; Program::ALL.len()] = [
            $(ProgramSpec {
                key: $key,
                name: $name,
                names: &[$($alias,)* $($($runtime),+)?],
                runtime_aliases: &[$($($runtime),+)?],
                app_ids: &[$($($app_id,)+)?],
                python_scripts: &[$($($script,)+)?],
                agent: $agent,
            }),+
        ];
    };
}

crate::for_each_program!(define_programs);

impl Program {
    fn spec(self) -> &'static ProgramSpec {
        &PROGRAM_SPECS[self as usize]
    }

    /// What the program calls itself, for a tooltip or a list.
    pub fn name(self) -> &'static str {
        self.spec().name
    }

    /// A stable identifier, such as for the file that holds its mark.
    pub fn key(self) -> &'static str {
        self.spec().key
    }

    /// Whether a reported harness can use this program's name and mark.
    pub fn is_agent(self) -> bool {
        self.spec().agent
    }

    /// The program a name stands for: an `app` a program reported, the
    /// name of an executable or script, or an npm or PyPI package. Names
    /// that several unrelated tools use, such as `goose` or `cursor` (the
    /// editor's launcher), stand for nothing.
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::ALL.into_iter().find(|p| p.spec().names.iter().any(|alias| alias.eq_ignore_ascii_case(name)))
    }

    /// The program an `app` report stands for, from the app IDs a program
    /// opts into. Only a status report reaches these; a process or package
    /// name cannot take a program from this list.
    pub fn app_id(app: &str) -> Option<Self> {
        let app = app.trim();
        Self::ALL.into_iter().find(|p| p.spec().app_ids.iter().any(|id| id.eq_ignore_ascii_case(app)))
    }

    /// The program whose Python console entry point this script path is,
    /// by the file name the installed script carries.
    pub fn python_script(script: &str) -> Option<Self> {
        let name = basename(script);
        Self::ALL.into_iter().find(|p| p.spec().python_scripts.contains(&name))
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

    /// The program the process's names say it is, or the runtime if the
    /// process does not identify what it is running.
    pub fn program(&self) -> Option<Program> {
        match self.program_match()? {
            Evidence::Strong(p) | Evidence::Weak(p) => Some(p),
        }
    }

    fn program_match(&self) -> Option<Evidence> {
        let script = self.script.as_deref();
        let argv0 = self.argv0.as_deref().map(|arg| arg.trim_start_matches('-'));
        let invoked = self.invoked_path.as_deref();
        let target = script
            .and_then(|path| self.python_console(path).or_else(|| package(path)).or_else(|| console_entry(path)))
            .or_else(|| argv0.and_then(npm_exec_target));
        if let Some(program) = target {
            return Some(Evidence::Strong(program));
        }

        let uvx = |path| executable_token(path).eq_ignore_ascii_case("uvx");
        let is_uvx = invoked.is_some_and(uvx)
            || argv0
                .into_iter()
                .chain([self.name.as_str()])
                .any(|title| !title.trim().contains(|c: char| c.is_ascii_whitespace()) && uvx(title));
        let candidates = argv0
            .into_iter()
            .filter_map(command)
            .chain(invoked.into_iter().filter_map(executable))
            .chain(std::iter::once(self.name.as_str()).filter_map(command));

        let mut fallback = None;
        for evidence in candidates {
            match evidence {
                // uv and uvx can be the same binary. Its mark yields to a
                // payload only when the process actually names uvx.
                Evidence::Strong(Program::Uv) if is_uvx => {
                    fallback.get_or_insert(Program::Uv);
                }
                Evidence::Strong(_) => return Some(evidence),
                Evidence::Weak(program) => {
                    fallback.get_or_insert(program);
                }
            }
        }
        fallback.map(Evidence::Weak)
    }

    /// A Python console entry point names its package in the script file,
    /// and the interpreter must run in the same process. A native binary of
    /// the same name, or a title that mentions the interpreter, is not one.
    fn python_console(&self, script: &str) -> Option<Program> {
        let program = Program::python_script(script)?;
        let interpreter = [self.argv0.as_deref(), self.invoked_path.as_deref(), Some(self.name.as_str())]
            .into_iter()
            .flatten()
            .any(|token| matches!(executable(token.trim_start_matches('-')), Some(Evidence::Weak(Program::Python))));
        interpreter.then_some(program)
    }

    fn is(&self, owner: &Owner) -> bool {
        self.pid == owner.pid && self.name == owner.name
    }
}

#[derive(Clone, Copy)]
enum Evidence {
    Strong(Program),
    Weak(Program),
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn strip_extension<'a>(name: &'a str, extensions: &[&str]) -> &'a str {
    extensions.iter().find_map(|ext| name.strip_suffix(ext)).filter(|stem| !stem.is_empty()).unwrap_or(name)
}

/// The program whose installed console entry point `path` is. A console
/// entry point is a bare name in a bin directory; `render.py` is a local
/// file that merely shares a program's word, and a script under
/// `node_modules` names its package through `package`.
fn console_entry(path: &str) -> Option<Program> {
    let name = basename(path);
    let in_packages = path.split(['/', '\\']).any(|part| part == "node_modules");
    if name.contains('.') || in_packages {
        return None;
    }
    strong_name(name)
}

fn strong_name(name: &str) -> Option<Program> {
    Program::named(name).filter(|p| !p.spec().runtime_aliases.iter().any(|a| a.eq_ignore_ascii_case(name.trim())))
}

fn executable_token(path: &str) -> &str {
    strip_extension(basename(path).trim(), &[".exe", ".cmd"])
}

fn executable(path: &str) -> Option<Evidence> {
    let name = executable_token(path);
    // Keep exact catalog aliases such as `kafka-topics.sh`, without promoting local script stems.
    if let Some(program) = strong_name(name) {
        return Some(Evidence::Strong(program));
    }
    // Script extensions and version-like parts of a title are not runtime evidence.
    let runtime =
        Program::named(name).filter(|p| p.spec().runtime_aliases.iter().any(|a| a.eq_ignore_ascii_case(name)));
    let versioned_python = name.split_once('.').is_some_and(|(stem, minor)| {
        stem.eq_ignore_ascii_case("python3") && !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit())
    });
    runtime.or(versioned_python.then_some(Program::Python)).map(Evidence::Weak)
}

fn command(title: &str) -> Option<Evidence> {
    let path = command_path(title)?;
    // Only invoked_path is explicitly a path. With whitespace in a title,
    // a runtime basename could instead be part of a command's arguments.
    if path.trim().contains(|c: char| c.is_ascii_whitespace()) {
        let name = executable_token(path);
        strong_name(name).map(Evidence::Strong)
    } else {
        executable(path)
    }
}

fn command_path(title: &str) -> Option<&str> {
    let title = title.trim_ascii();
    let mut words = title.split_ascii_whitespace();
    words.next()?;
    let Some(second) = words.next() else { return Some(title) };
    // A wrapper title must not name its last path component as the payload.
    // Other commands can have directory names with spaces.
    // Consider the whole prefix at each word boundary, since the path to
    // the wrapper can itself contain spaces. invoked_path needs no test.
    if title.match_indices(|c: char| c.is_ascii_whitespace()).any(|(end, _)| {
        let token = executable_token(&title[..end]);
        ["npm", "npx", "pnpm", "uvx"].iter().any(|launcher| launcher.eq_ignore_ascii_case(token))
    }) {
        return None;
    }
    let has_argument = std::iter::once(second)
        .chain(words)
        .any(|word| word.starts_with(['@', '/', '\\']) || word.starts_with("./") || word.starts_with("../"));
    (!has_argument).then_some(title)
}

fn package_name(name: &str) -> Option<Program> {
    match name {
        "@openai/codex" => Some(Program::Codex),
        "@anthropic-ai/claude-code" => Some(Program::ClaudeCode),
        "@google/gemini-cli" => Some(Program::GeminiCli),
        "@earendil-works/pi-coding-agent" => Some(Program::Pi),
        _ if shared_package_name(name) => None,
        _ => strong_name(name),
    }
}

/// Whether an unrelated npm package also uses this name. Vercel publishes a
/// `micro` HTTP server, so a package called `micro` is not the Micro editor.
fn shared_package_name(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name);
    ["micro"].iter().any(|package| package.eq_ignore_ascii_case(name))
}

/// The last `node_modules` in a script path names the innermost package.
fn package(path: &str) -> Option<Program> {
    let parts: Vec<_> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let at = parts.iter().rposition(|p| *p == "node_modules")?;
    let first = parts.get(at + 1)?;
    if first.starts_with('@') {
        let name = parts.get(at + 2)?;
        package_name(&format!("{first}/{name}")).or_else(|| package_name(name))
    } else {
        package_name(first)
    }
}

/// npm and npx both report `npm exec` as argv0. Rex supplies a title,
/// not arguments, so only a single literal package token can identify it.
fn npm_exec_target(title: &str) -> Option<Program> {
    let mut words = title.split_ascii_whitespace();
    if basename(words.next()?) != "npm" || words.next() != Some("exec") {
        return None;
    }
    match (words.next(), words.next()) {
        (Some(target), None) if literal_package(target) => package_name(target),
        _ => None,
    }
}

fn literal_package(target: &str) -> bool {
    fn component(name: &str) -> bool {
        let letter_or_digit = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        let mut bytes = name.bytes();
        bytes.next().is_some_and(letter_or_digit)
            && bytes.all(|b| letter_or_digit(b) || matches!(b, b'-' | b'_' | b'.'))
    }
    match target.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, name)| component(scope) && component(name)),
        None => component(target),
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
/// The nearest process with a known program decides. A known editor an
/// agent opens over itself takes the pane; a runtime running an unknown
/// script yields to the agent. With no stronger evidence in the chain,
/// the nearest runtime decides. What a process reported about itself comes
/// before what its names suggest: a node script that reports `app=pi` is
/// Pi, and when a report and a name both name known programs and disagree,
/// the report wins. A report naming a program this table doesn't know
/// leaves the names to decide. Lua requires executable evidence, even when
/// a report uses its name.
///
/// A record whose owner isn't in front, or that doesn't say who its owner
/// is, is left out: it was reported by a program that has exited, or that
/// can't be told apart from one that has. With nothing in front known,
/// there is no program, which is what a shell at its prompt gets.
pub fn identify<'a>(front: &[Process], reports: impl IntoIterator<Item = Report<'a>>) -> Option<Program> {
    let reports: Vec<Report<'a>> = reports.into_iter().collect();
    let mut fallback = None;
    for process in front {
        if let Some(program) = reports
            .iter()
            .filter(|r| r.owner.is_some_and(|o| process.is(o)))
            .find_map(|r| reported_program(r.app).filter(|p| *p != Program::Lua))
        {
            return Some(program);
        }
        match process.program_match() {
            Some(Evidence::Strong(program)) => return Some(program),
            Some(Evidence::Weak(program)) => {
                fallback.get_or_insert(program);
            }
            None => {}
        }
    }
    fallback
}

/// The program an `app` report names: the app IDs a program opts into
/// first, then the original process and package names.
pub fn reported_program(app: &str) -> Option<Program> {
    Program::app_id(app).or_else(|| Program::named(app))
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
    use Program::*;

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

    fn report<'a>(app: &'a str, owner: Option<&'a Owner>) -> Report<'a> {
        Report { app, owner }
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
            ("cargo, the toolchain front end", proc(48, "cargo", "cargo", None), Some(Program::Rustc)),
            ("nvim, the editor", proc(49, "nvim", "nvim", None), Some(Program::Nvim)),
            ("kubectl", proc(54, "kubectl", "kubectl", None), Some(Program::Kubectl)),
            (
                "llama-server, one of llama.cpp's tools",
                proc(55, "llama-server", "llama-server", None),
                Some(Program::LlamaCpp),
            ),
            ("batcat, Debian's bat", proc(56, "batcat", "batcat", None), Some(Program::Bat)),
            ("herdr, the native binary", proc(39, "herdr", "/u/.local/bin/herdr", None), Some(Program::Herdr)),
            (
                "herdr, the release binary",
                proc(47, "herdr-linux-x86_64", "/u/bin/herdr-linux-x86_64", None),
                Some(Program::Herdr),
            ),
            ("a shell at its prompt", shell(), None),
            ("an unknown wrapper running something else", proc(40, "pager", "pager", Some("/srv/app/server.js")), None),
            ("node running something else", proc(40, "node", "node", Some("/srv/app/server.js")), Some(Program::Node)),
            ("python -m, which names no script", proc(41, "python3.14", "python3", None), Some(Program::Python)),
            ("sh -c", proc(42, "bash", "sh", None), None),
            ("npx running a local package", proc(43, "pager", "npm exec ./tools/devserver", None), None),
            (
                "npx naming the agent's package",
                proc(46, "node", "npm exec @anthropic-ai/claude-code", None),
                Some(Program::ClaudeCode),
            ),
            ("cursor, the editor's launcher", proc(44, "cursor", "cursor", None), None),
            ("vim", proc(45, "vim", "vim", None), Some(Program::Vim)),
            ("bat, which is also another program", proc(57, "bat", "bat", None), None),
            ("task, which Taskwarrior and Task share", proc(58, "task", "task", None), None),
            ("pager, a program the table doesn't know", proc(59, "pager", "pager", None), None),
        ];
        for (what, p, want) in table {
            assert_eq!(identify(std::slice::from_ref(p), []), *want, "{what}");
        }
    }

    #[test]
    fn original_programs_keep_their_order_names_and_aliases() {
        use Program::*;

        let original: &[(Program, &str, &str, &[&str])] = &[
            (Aider, "aider", "Aider", &["aider", "aider-chat"]),
            (Amp, "amp", "Amp", &["amp"]),
            (
                Antigravity,
                "antigravity",
                "Antigravity",
                &["agy", "antigravity", "antigravity-cli", "google-antigravity", "google antigravity"],
            ),
            (ClaudeCode, "claude-code", "Claude Code", &["claude", "claude-code"]),
            (Codex, "codex", "Codex", &["codex"]),
            (Copilot, "copilot", "GitHub Copilot CLI", &["copilot"]),
            (CursorAgent, "cursor-agent", "Cursor Agent", &["cursor-agent"]),
            (GeminiCli, "gemini-cli", "Gemini CLI", &["gemini", "gemini-cli"]),
            (
                Herdr,
                "herdr",
                "herdr",
                &["herdr", "herdr-linux-x86_64", "herdr-linux-aarch64", "herdr-macos-x86_64", "herdr-macos-aarch64"],
            ),
            (OpenCode, "opencode", "OpenCode", &["opencode", "opencode-ai"]),
            (Pi, "pi", "Pi", &["pi", "pi-coding-agent"]),
            (QwenCode, "qwen-code", "Qwen Code", &["qwen", "qwen-code"]),
        ];
        for (i, &(p, key, name, aliases)) in original.iter().enumerate() {
            assert_eq!(Program::ALL[i], p);
            assert_eq!(p.key(), key);
            assert_eq!(p.name(), name);
            assert_eq!(p.spec().names, aliases);
            assert_eq!(Program::named(key), Some(p), "{key}");
            assert!(p.is_agent(), "{key}");
        }
    }

    #[test]
    fn catalog_indices_keys_and_normalized_aliases_are_unique() {
        use std::collections::{HashMap, HashSet};

        assert_eq!(std::mem::size_of::<Program>(), 1);
        let mut keys = HashSet::new();
        let mut aliases = HashSet::new();
        for (i, p) in Program::ALL.into_iter().enumerate() {
            assert_eq!(p as usize, i);
            let key = p.key();
            assert!(
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "invalid key: {key:?}"
            );
            assert!(keys.insert(key), "duplicate key: {key}");
            for &alias in p.spec().names {
                assert!(!alias.is_empty() && alias == alias.trim(), "invalid alias: {alias:?}");
                assert!(aliases.insert(alias.to_ascii_lowercase()), "duplicate alias: {alias}");
                let mixed_case = alias
                    .chars()
                    .enumerate()
                    .map(|(i, c)| if i % 2 == 0 { c.to_ascii_uppercase() } else { c })
                    .collect::<String>();
                assert_eq!(Program::named(&format!(" \t{mixed_case}\n")), Some(p), "{alias}");
            }
        }

        // An app ID is unique, and one a program also uses as a name must
        // belong to that same program. Neither list sees the other's rows.
        let owners: HashMap<_, _> = Program::ALL
            .into_iter()
            .flat_map(|p| p.spec().names.iter().map(move |alias| (alias.to_ascii_lowercase(), p)))
            .collect();
        let mut app_ids = HashSet::new();
        let mut scripts = HashSet::new();
        for p in Program::ALL {
            for &id in p.spec().app_ids {
                assert!(!id.is_empty() && id == id.trim(), "invalid app id: {id:?}");
                assert!(app_ids.insert(id.to_ascii_lowercase()), "duplicate app id: {id}");
                assert_eq!(Program::app_id(&format!(" \t{}\n", id.to_ascii_uppercase())), Some(p), "{id}");
                if let Some(&owner) = owners.get(&id.to_ascii_lowercase()) {
                    assert_eq!(owner, p, "{id} also names {owner:?}");
                }
            }
            for &script in p.spec().python_scripts {
                assert!(!script.is_empty() && script == script.trim(), "invalid python script: {script:?}");
                assert!(scripts.insert(script.to_ascii_lowercase()), "duplicate python script: {script}");
            }
        }
        assert_eq!(Program::ALL.len(), 210);
        assert_eq!(std::mem::size_of::<Program>(), 1, "the enum must still fit in u8");
    }

    /// Spellings that another tool already uses stay unrecognised,
    /// including the skipped `minio-mc` row's `mc`.
    #[test]
    fn reviewed_collisions_keep_the_other_tools_name() {
        for input in [
            "hermes", "bunx", "goose", "babel", "kilo", "omni", "vibe", "buck", "r", "pass", "cbc", "grok", "bob",
            "mc", "cursor",
        ] {
            assert_eq!(Program::named(input), None, "{input}");
            assert_eq!(proc(280, input, input, None).program(), None, "{input}");
        }
        // A program that legitimately owns another spelling keeps it.
        for (input, program) in [("batcat", Program::Bat), ("go-task", Program::Task)] {
            assert_eq!(Program::named(input), Some(program), "{input}");
            assert_eq!(proc(280, input, input, None).program(), Some(program), "{input}");
        }
    }

    #[test]
    fn names_do_not_infer_display_labels_or_scoped_packages() {
        for input in [
            "Claude Code",
            "GitHub Copilot CLI",
            "Cursor Agent",
            "@openai/codex",
            "cursor",
            "goose",
            "Hugging Face CLI",
            "Apache Maven",
            "Git LFS",
            "Apache Subversion",
            "Hermes Agent",
            "Node.js",
            "MiniMax Code",
            "Oh My Pi",
            "Mistral Vibe",
            "Mistral",
            "IBM Bob",
            "Grok Build",
            "GitLab Duo",
            "Android Debug Bridge",
            "Android",
            "GitHub CLI",
        ] {
            assert_eq!(Program::named(input), None, "{input}");
        }
    }

    /// A carrier command, a launcher or a name two unrelated tools share
    /// names no program.
    #[test]
    fn carriers_collisions_and_launchers_name_nothing() {
        for input in [
            "bunx",
            "python3.14",
            "sh",
            "bash",
            "npx",
            "uvx",
            "bat",
            "task",
            "sentry",
            "node.js",
            "node_modules",
            "bun.sh",
            "julia-1.10",
            "goose",
            "omp",
            "vibe",
            "prime-agent",
            "bob",
            "grok",
        ] {
            assert_eq!(Program::named(input), None, "{input}");
        }
        assert_eq!(Program::named("go-task"), Some(Program::Task));
        assert_eq!(Program::named("batcat"), Some(Program::Bat));
        assert_eq!(Program::named("rustc"), Some(Program::Rustc));
        assert_eq!(Program::named("cargo"), Some(Program::Rustc));
    }

    #[test]
    fn runtime_is_a_fallback_for_the_whole_chain() {
        use Program::*;
        let python = proc(100, "python3", "python3", None);
        let deno = proc(101, "deno", "deno", None);
        let vim = proc(102, "vim", "vim", None);
        let script = Process { script: Some("/lab/vim".into()), ..python.clone() };
        let local_file = Process { script: Some("/lab/vim.py".into()), ..python.clone() };
        let nested = Process {
            script: Some("/lab/node_modules/prettier/node_modules/@openai/codex/main.js".into()),
            ..python.clone()
        };
        let invoked = Process { invoked_path: Some("/lab/bin/vim".into()), ..python.clone() };
        let uv = proc(104, "uv", "uv", None);
        // `uv run python app.py` lists the interpreter first and uv behind it.
        let uv_run = Process { script: Some("/lab/app.py".into()), ..python.clone() };
        assert_eq!(script.program(), Some(Vim));
        assert_eq!(local_file.program(), Some(Python));
        assert_eq!(nested.program(), Some(Codex));
        assert_eq!(invoked.program(), Some(Vim));
        assert_eq!(identify(&[python.clone(), deno.clone(), vim.clone(), shell()], []), Some(Vim));
        assert_eq!(identify(&[python.clone(), deno.clone(), shell()], []), Some(Python));
        assert_eq!(identify(&[deno.clone(), python.clone()], []), Some(Deno));
        assert_eq!(identify(&[uv_run, uv], []), Some(Uv));

        let o = owner(&python);
        let wrong_name = Owner { name: "pager".into(), ..o.clone() };
        let wrong_pid = Owner { pid: 103, ..o.clone() };
        let report = |app, owner| Report { app, owner };
        for stale in [Some(&wrong_name), Some(&wrong_pid), None] {
            assert_eq!(identify(std::slice::from_ref(&python), [report("vim", stale)]), Some(Python));
        }
        let reports = [report("pager", Some(&o)), report("lazygit", Some(&o)), report("vim", Some(&o))];
        assert_eq!(identify(std::slice::from_ref(&script), reports), Some(Lazygit));
        assert_eq!(identify(&[script, vim], [report("ruby", Some(&o))]), Some(Ruby));
        assert_eq!(identify(&[deno, python], [report("ruby", Some(&o))]), Some(Ruby));
        assert_eq!(identify(&[shell()], reports), None);
        assert_eq!(identify(&[], reports), None);
    }

    #[test]
    fn runtime_names_use_only_evidenced_aliases() {
        use Program::*;
        for (program, names) in [
            (Php, &["php", "php8.2", "php8.4"][..]),
            (Ruby, &["ruby", "irb", "ruby3.1", "irb3.1", "ruby3.3", "irb3.3"]),
            (Deno, &["deno"]),
            (Perl, &["perl", "perl5.36.0"]),
            (Python, &["python", "python3", "pythonw"]),
            (Elixir, &["elixir", "iex"]),
        ] {
            assert_eq!(program.spec().runtime_aliases, names);
            for &name in names {
                let runtime = proc(110, name, name, None);
                let script = format!("/lab/node_modules/{name}/{name}.js");
                assert_eq!(Program::named(name), Some(program));
                assert_eq!(runtime.program(), Some(program));
                assert_eq!(proc(111, "pager", "pager", Some(&script)).program(), None, "{name}");
                assert_eq!(identify(&[runtime, proc(112, "vim", "vim", None)], []), Some(Vim));
            }
        }
        for strong in ["elixirc", "mix"] {
            assert_eq!(identify(&[proc(113, strong, strong, None), proc(112, "vim", "vim", None)], []), Some(Elixir));
        }
        for name in ["python3.9", "python3.14", "PYTHON3.14", "/opt/bin/python3.14", "python3.14.exe", "python3.14.cmd"]
        {
            for p in [
                proc(114, "unknown", name, None),
                proc(114, name, "unknown", None),
                Process { invoked_path: Some(name.into()), ..proc(114, "unknown", "unknown", None) },
            ] {
                assert_eq!(p.program(), Some(Python), "{p:?}");
            }
            assert_eq!(Program::named(name), None, "{name}");
        }
        for name in [
            "python3.",
            "python3.14.1",
            "python3.14t",
            "python3.14-dbg",
            "python3-config",
            "pythonw3.14",
            "python2.7",
            "python3.４",
            "notpython3.14",
            "2.1.0",
            "python3.14 -m app",
            "python3.14.py",
            "python3.py",
            "py",
            "pyw",
            "denort",
            "deno-x86_64-unknown-linux-gnu",
            "php-fpm",
            "php-cgi",
            "php8.3",
            "ruby3.2",
            "ruby-build",
            "jruby",
            "perldoc",
            "perl5.38.0",
            "erl",
            "beam.smp",
        ] {
            assert_eq!(proc(115, "unknown", name, None).program(), None, "{name}");
            assert_eq!(proc(115, name, "unknown", None).program(), None, "{name}");
            let invoked = Process { invoked_path: Some(name.into()), ..proc(115, "unknown", "unknown", None) };
            assert_eq!(invoked.program(), None, "{name}");
            assert_eq!(Program::named(name), None, "{name}");
        }
        for title in ["other relative/bin/python3", "other /opt/bin/python3.14"] {
            assert_eq!(proc(115, title, title, None).program(), None);
        }
        let unknown_script = proc(116, "pager", "pager", Some("/lab/python3.14.py"));
        let o = owner(&unknown_script);
        assert_eq!(identify(&[unknown_script], [Report { app: "python3.14", owner: Some(&o) }]), None);
    }

    #[test]
    fn lua_names_require_an_exact_executable_token() {
        let names = ["lua", "lua5.1", "lua5.2", "lua5.3", "lua5.4"];
        assert_eq!(Program::Lua.spec().runtime_aliases, &names);
        assert!(!Program::Lua.is_agent());
        for name in names {
            assert_eq!(Program::named(name), Some(Program::Lua));
            assert_eq!(proc(130, name, "unknown", None).program(), Some(Program::Lua));
            for path in [format!("/lab/bin/{name}"), format!("{name}.exe"), name.to_ascii_uppercase()] {
                assert_eq!(proc(130, "unknown", &path, None).program(), Some(Program::Lua), "{path}");
                let invoked = Process { invoked_path: Some(path), ..proc(130, "unknown", "unknown", None) };
                assert_eq!(invoked.program(), Some(Program::Lua));
            }
            for script in [name.to_owned(), format!("/lab/{name}.js"), format!("/lab/node_modules/@lab/{name}/run.js")]
            {
                assert_eq!(proc(131, "pager", "pager", Some(&script)).program(), None, "{script}");
            }
            assert_eq!(proc(131, "pager", &format!("npm exec {name}"), None).program(), None);
            let wrapper = shell();
            let o = owner(&wrapper);
            assert_eq!(identify(&[wrapper], [Report { app: name, owner: Some(&o) }]), None);
        }
        for name in ["luajit", "lua5.5", "lua5.4.8", "lua-5.4", "luac", "lua.js"] {
            assert_eq!(Program::named(name), None, "{name}");
            assert_eq!(proc(132, "unknown", name, None).program(), None, "{name}");
            assert_eq!(proc(132, name, "unknown", None).program(), None, "{name}");
            let invoked = Process { invoked_path: Some(name.into()), ..proc(132, "unknown", "unknown", None) };
            assert_eq!(invoked.program(), None, "{name}");
        }
        let title = "other bin/lua";
        assert_eq!(proc(132, title, title, None).program(), None);
    }

    #[test]
    fn lua_yields_to_known_payloads_ancestors_and_live_reports() {
        use Program::*;
        let lua = proc(133, "lua5.4", "/lab/bin/lua5.4", Some("/lab/unknown.lua"));
        let python = proc(134, "python3", "python3", None);
        let vim = proc(135, "vim", "vim", None);
        let wrapper = proc(136, "wrapper", "/lab/bin/wrapper", None);
        for (script, expected) in [("/lab/bin/vim", Vim), ("/lab/node_modules/@openai/codex/run.js", Codex)] {
            let payload = Process { script: Some(script.into()), ..lua.clone() };
            assert_eq!(identify(&[payload, shell()], []), Some(expected));
        }
        assert_eq!(identify(&[lua.clone(), python.clone(), vim.clone(), shell()], []), Some(Vim));
        assert_eq!(identify(&[lua.clone(), python, shell()], []), Some(Lua));

        let o = owner(&lua);
        let ancestor = owner(&wrapper);
        let wrong_name = Owner { name: "pager".into(), ..o.clone() };
        let wrong_pid = Owner { pid: 137, ..o.clone() };
        let report = |app, owner| Report { app, owner };
        for stale in [Some(&wrong_name), Some(&wrong_pid), None] {
            assert_eq!(identify(&[lua.clone(), shell()], [report("vim", stale)]), Some(Lua));
        }
        assert_eq!(identify(&[lua.clone(), vim], [report("lua", Some(&o))]), Some(Vim));
        assert_eq!(identify(&[lua.clone(), shell()], [report("vim", Some(&o))]), Some(Vim));
        assert_eq!(identify(&[lua.clone(), wrapper, shell()], [report("pi", Some(&ancestor))]), Some(Pi));
        assert_eq!(identify(&[lua, shell()], [report("pager", Some(&o))]), Some(Lua));
        assert_eq!(identify(&[shell()], [report("vim", Some(&o))]), None);
        assert_eq!(identify(&[], [report("vim", Some(&o))]), None);
    }

    /// A runtime process names its program through the console entry point
    /// it runs. A script file with an extension is a local file, so the
    /// runtime keeps the pane.
    #[test]
    fn runtime_scripts_keep_the_runtime_they_run_under() {
        for (name, argv0, path, suffix, runtime) in [
            ("php", "php", "/lab/bin/php", "php", Program::Php),
            ("ruby-mri", "ruby", "/lab/bin/ruby", "rb", Program::Ruby),
            ("perl", "perl", "/usr/bin/perl", "pl", Program::Perl),
            ("python3.14", "python3", "/lab/bin/python3", "py", Program::Python),
        ] {
            let mut process = Process { invoked_path: Some(path.into()), ..proc(117, name, argv0, None) };
            assert_eq!(identify(&[process.clone(), shell()], []), Some(runtime));
            process.script = Some(format!("/lab/vim.{suffix}"));
            assert_eq!(identify(&[process.clone(), shell()], []), Some(runtime));
            process.script = Some("/lab/vim".into());
            assert_eq!(identify(&[process, shell()], []), Some(Program::Vim));
        }
        for extension in [".php", ".rb", ".pl"] {
            let alias = format!("vim{extension}");
            assert_eq!(proc(118, "unknown", &alias, None).program(), None);
        }
    }

    /// A local script named after a program keeps the runtime's mark, and a
    /// package name that another project publishes names no program.
    #[test]
    fn local_scripts_and_shared_package_names_keep_the_runtime() {
        use Program::*;
        for (runtime, script) in [
            (Python, "/home/u/proj/render.py"),
            (Python, "/home/u/proj/pool.py"),
            (Python, "/home/u/proj/stripe.py"),
            (Python, "/home/u/proj/docker.py"),
            (Python, "/home/u/proj/pack.py"),
            (Python, "/home/u/proj/proto.py"),
            (Node, "/home/u/proj/render.js"),
        ] {
            let interpreter = if runtime == Python { "python3" } else { "node" };
            let p = proc(300, interpreter, interpreter, Some(script));
            assert_eq!(p.program(), Some(runtime), "{script}");
        }
        // `invoked_path` may name the local script even when `script` is absent.
        let p = Process { invoked_path: Some("/lab/render.py".into()), ..proc(301, "python3", "python3", None) };
        assert_eq!(p.program(), Some(Python));
        assert_eq!(proc(301, "render.py", "/lab/render.py", None).program(), None);
        assert_eq!(Process { invoked_path: Some("/lab/bin/render".into()), ..p }.program(), Some(Render));
        // An installed console entry point carries no extension.
        assert_eq!(proc(301, "python3", "python3", Some("/usr/bin/render")).program(), Some(Render));
        // Vercel publishes a `micro` HTTP server on npm and installs it under
        // `node_modules`, so neither names the Micro editor.
        assert_ne!(proc(302, "node", "npm exec micro", None).program(), Some(Micro));
        for script in ["/u/node_modules/.bin/micro", "/u/node_modules/micro/dist/bin/micro.js"] {
            assert_ne!(proc(303, "node", "node", Some(script)).program(), Some(Micro), "{script}");
            assert_eq!(proc(303, "node", "node", Some(script)).program(), Some(Node), "{script}");
        }
    }

    #[test]
    fn launcher_titles_name_only_known_literal_targets() {
        use Program::*;
        for (title, expected) in [
            ("npm exec @anthropic-ai/claude-code", ClaudeCode),
            ("/lab/bin/npm\texec\t@openai/codex", Codex),
            ("npm exec @google/gemini-cli", GeminiCli),
            ("npm exec @earendil-works/pi-coding-agent", Pi),
            ("npm exec @railway/cli", Railway),
            ("npm exec @sentry/cli", SentryCli),
            ("npm exec @go-task/cli", Task),
            ("npm exec prettier", Prettier),
            ("/Lab Tools/vim", Vim),
            ("relative dir/vim", Vim),
        ] {
            assert_eq!(proc(120, "node", title, None).program(), Some(expected), "{title}");
        }
        for title in [
            "npm",
            "npx",
            "uvx",
            "npm exec",
            "npm exec ./tools/codex",
            "npm exec @other/codex",
            "npm exec https://example.invalid/prettier",
            "npm exec prettier@3",
            "npm exec 'prettier'",
            "npm exec prettier extra",
            "npm exec @openai//codex",
            "npm exec -codex",
            "npm exec @openai/.codex",
            "npm exec @openai/CODEX",
            "npm exec python",
            "other @openai/codex",
            "npm run @openai/codex",
            "npx codex",
            "npx @other/codex",
            "pnpm dlx prettier@3",
            "uvx ruff",
            "uvx tools/bin/ruff",
            "/Lab Tools/bin/uvx tools/bin/ruff",
            "npx tools/bin/codex",
            "pnpm dlx tools/bin/prettier",
            "uvx --from demo ruff",
        ] {
            assert_eq!(proc(121, "pager", title, None).program(), None, "{title}");
        }
        let child = proc(122, "node", "npm exec ./tools/codex", Some("/lab/node_modules/@other/codex/run.js"));
        assert_eq!(child.program(), Some(Codex), "script paths keep the unscoped fallback");
        let invoked =
            Process { invoked_path: Some("/Lab @Tools/bin/vim".into()), ..proc(122, "unknown", "unknown", None) };
        assert_eq!(invoked.program(), Some(Vim));
    }

    #[test]
    fn launcher_children_and_explicit_aliases_keep_their_identity() {
        use Program::*;
        let uv = proc(124, "uv", "/lab/uv/bin/uv", None);
        let uvx = Process { invoked_path: Some("/Lab Tools/bin/uvx".into()), ..uv.clone() };
        let pnpm = proc(125, "node", "node", Some("/lab/bin/pnpm"));
        let vim = proc(126, "vim", "vim", None);
        assert_eq!(uvx.program(), Some(Uv));
        assert_eq!(identify(&[uvx.clone(), vim.clone()], []), Some(Vim));
        assert_eq!(identify(&[uv.clone(), vim.clone()], []), Some(Uv));
        let uv_script = Process { script: Some("/lab/uv".into()), ..uvx.clone() };
        let uv_package = Process { argv0: Some("npm exec uv".into()), ..uvx.clone() };
        assert_eq!(identify(&[uv_script, vim.clone()], []), Some(Uv));
        assert_eq!(identify(&[uv_package, vim.clone()], []), Some(Uv));
        assert_eq!(identify(&[pnpm, vim], []), Some(Pnpm));
        let o = owner(&uvx);
        assert_eq!(identify(&[uvx], [Report { app: "uv", owner: Some(&o) }]), Some(Uv));

        // The captured uvx child names its script, even when the wrapper
        // exposes only the uv binary rather than the uvx executable name.
        let ruff = Process {
            invoked_path: Some("/lab/uv-env/bin/python".into()),
            ..proc(127, "python3.14", "/lab/uv-env/bin/python", Some("/lab/uv-env/bin/ruff"))
        };
        assert_eq!(identify(&[ruff, uv, shell()], []), Some(Ruff));
    }

    #[test]
    fn editor_and_tool_aliases_are_specific() {
        use Program::*;
        for (program, names) in [
            (Lazygit, &["lazygit"][..]),
            (K9s, &["k9s"]),
            (Fzf, &["fzf"]),
            (Yazi, &["yazi"]),
            (Zellij, &["zellij"]),
            (Vim, &["vim", "gvim", "vimdiff", "gvimdiff", "rvim", "evim"]),
            (Emacs, &["emacs", "emacsclient"]),
        ] {
            assert_eq!(program.spec().names, names);
            for &name in names {
                assert_eq!(proc(123, name, name, None).program(), Some(program));
            }
        }
        for alias in ["fzf-tmux", "ya", "vi", "ex", "view"] {
            assert_eq!(Program::named(alias), None, "{alias}");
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
            identify(std::slice::from_ref(&p), [Report { app: "pager", owner: Some(&o) }]),
            Some(Program::Codex)
        );
        // A known report over a known name wins too.
        assert_eq!(identify(std::slice::from_ref(&p), [Report { app: "git", owner: Some(&o) }]), Some(Program::Git));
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
        assert_eq!(identify(&[proc(71, "pager", "pager", None)], [stale()]), None);
        assert_eq!(identify(&[proc(72, "codex", "codex", None)], [stale()]), Some(Program::Codex));
        // A new process that was given the old one's pid has another name.
        assert_eq!(identify(&[proc(70, "pager", "pager", None)], [stale()]), None);
        // A report that doesn't say who made it can't be told from one left behind.
        assert_eq!(identify(std::slice::from_ref(&agent), [Report { app: "claude", owner: None }]), None);
        // Nothing in front that the server can read.
        assert_eq!(identify(&[], [Report { app: "claude", owner: Some(&gone) }]), None);
    }

    #[test]
    fn the_nearest_process_that_is_known_decides() {
        let codex = proc(80, "node", "node", Some("/brew/bin/codex"));
        // An editor the agent started is now the pane's program, though the
        // agent's own report still counts for the process that made it.
        let editor = proc(81, "nvim", "nvim", None);
        assert_eq!(identify(&[editor.clone(), codex.clone(), shell()], []), Some(Program::Nvim));
        let o = owner(&codex);
        assert_eq!(
            identify(&[editor, codex.clone(), shell()], [Report { app: "codex", owner: Some(&o) }]),
            Some(Program::Nvim)
        );
        // An editor this table doesn't know leaves the agent's mark.
        let pager = proc(83, "pager", "pager", None);
        assert_eq!(identify(&[pager, codex.clone(), shell()], []), Some(Program::Codex));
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
        let pager = proc(90, "pager", "pager", None);
        let o = owner(&pager);
        let report = || Report { app: "pager", owner: Some(&o) };
        assert_eq!(reported(&[pager.clone(), shell()], [report()]), Some("pager"));
        assert_eq!(identify(&[pager, shell()], [report()]), None);
        assert_eq!(reported(&[shell()], [report()]), None);
        // A known program's report counts for the process that made it.
        let cargo = proc(91, "cargo", "cargo", None);
        let o = owner(&cargo);
        let report = Report { app: "rustc", owner: Some(&o) };
        assert_eq!(identify(&[cargo, shell()], [report]), Some(Program::Rustc));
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

    /// The rows for the programs added with the colour artwork: the program,
    /// whether its names are runtime aliases, its names, the app IDs only a
    /// status report may use, and its Python console entry points.
    type NewRow = (Program, bool, &'static [&'static str], &'static [&'static str], &'static [&'static str]);

    const NEW_ROWS: &[NewRow] = &[
        (Openclaw, false, &["openclaw"], &[], &[]),
        (Hermes, false, &[], &["hermes"], &["hermes"]),
        (Flutter, false, &["flutter"], &[], &[]),
        (Node, true, &["node", "nodejs"], &[], &[]),
        (Playwright, false, &["playwright"], &[], &[]),
        (Bun, true, &["bun"], &[], &[]),
        (Storybook, false, &["storybook"], &[], &[]),
        (Vite, false, &["vite"], &[], &[]),
        (Redis, false, &["redis-cli"], &[], &[]),
        (Docker, false, &["docker", "dockerd"], &[], &[]),
        (Cline, false, &["cline"], &[], &[]),
        (Ansible, false, &["ansible", "ansible-playbook"], &[], &[]),
        (Daytona, false, &["daytona"], &[], &[]),
        (Swift, true, &["swift"], &[], &[]),
        (Webpack, false, &["webpack", "webpack-cli"], &[], &[]),
        (Nuxt, false, &["nuxt", "nuxi", "@nuxt/cli", "nuxt-cli", "nuxi-ng"], &[], &[]),
        (Typst, false, &["typst"], &[], &[]),
        (Goose, false, &[], &["goose"], &[]),
        (Gatsby, false, &["gatsby", "gatsby-cli"], &[], &[]),
        (Expo, false, &["expo"], &[], &[]),
        (Etcdctl, false, &["etcdctl"], &[], &[]),
        (Clickhouse, false, &["clickhouse", "clickhouse-client"], &[], &[]),
        (Cypress, false, &["cypress"], &[], &[]),
        (Brew, false, &["brew"], &[], &[]),
        (Terraform, false, &["terraform"], &[], &[]),
        (Julia, true, &["julia"], &[], &[]),
        (Airflow, false, &["airflow"], &[], &[]),
        (Gh, false, &["gh"], &[], &[]),
        (Jest, false, &["jest"], &[], &[]),
        (Spark, false, &["spark-shell", "spark-submit", "pyspark"], &[], &[]),
        (Babel, false, &["babeljs-7", "@babel/cli"], &[], &[]),
        (Duckdb, false, &["duckdb"], &[], &[]),
        (Esbuild, false, &["esbuild"], &[], &[]),
        (Vault, false, &["vault"], &[], &[]),
        (Cua, false, &["cua"], &[], &[]),
        (K3s, false, &["k3s"], &[], &[]),
        (Kafka, false, &["kafka-topics.sh", "kafka-console-consumer.sh", "kafka-console-producer.sh"], &[], &[]),
        (Swc, false, &["swc", "@swc/cli"], &[], &[]),
        (Podman, false, &["podman"], &[], &[]),
        (Jj, false, &["jj"], &[], &[]),
        (K6, false, &["k6"], &[], &[]),
        (Turborepo, false, &["turbo"], &[], &[]),
        (Micro, false, &["micro"], &[], &[]),
        (Consul, false, &["consul"], &[], &[]),
        (Mastra, false, &["mastra"], &[], &[]),
        (Crush, false, &["crush"], &["crush"], &[]),
        (Kilo, false, &["kilocode", "@kilocode/cli"], &[], &[]),
        (Eslint, false, &["eslint"], &[], &[]),
        (Vagrant, false, &["vagrant"], &[], &[]),
        (Biome, false, &["biome", "@biomejs/biome"], &[], &[]),
        (D2, false, &["d2"], &[], &[]),
        (Postgres, false, &["psql", "postgres"], &[], &[]),
        (PrimeAgent, false, &[], &["prime-agent"], &[]),
        (But, false, &["but"], &[], &[]),
        (Fx, false, &["fx"], &[], &[]),
        (Crystal, true, &["crystal"], &[], &[]),
        (Eleventy, false, &["eleventy", "@11ty/eleventy"], &[], &[]),
        (Gradle, false, &["gradle", "gradlew"], &[], &[]),
        (Vitepress, false, &["vitepress"], &[], &[]),
        (Nix, false, &["nix"], &[], &[]),
        (Vitest, false, &["vitest"], &[], &[]),
        (Coder, false, &["coder"], &[], &[]),
        (Nomad, false, &["nomad"], &[], &[]),
        (Vercel, false, &["vercel"], &[], &[]),
        (Skaffold, false, &["skaffold"], &[], &[]),
        (Packer, false, &["packer"], &[], &[]),
        (E2b, false, &["e2b", "@e2b/cli"], &[], &[]),
        (Pytest, false, &["pytest", "py.test"], &[], &[]),
        (Omnigent, false, &["omnigent"], &[], &[]),
        (Dart, true, &["dart"], &[], &[]),
        (Kak, false, &["kak"], &[], &[]),
        (Polar, false, &["polar", "@polar-sh/cli"], &[], &[]),
        (Hunk, false, &["hunk"], &[], &[]),
        (Pdm, false, &["pdm"], &[], &[]),
        (Mariadb, false, &["mariadb", "mariadb-admin", "mariadb-dump"], &[], &[]),
        (Kimi, false, &["kimi", "@moonshot-ai/kimi-code"], &["kimi-code"], &[]),
        (Chef, false, &["chef-client", "chef-solo"], &[], &[]),
        (Pixi, false, &["pixi"], &[], &[]),
        (Puppet, false, &["puppet"], &[], &[]),
        (Sanity, false, &["sanity"], &[], &[]),
        (MistralVibe, false, &["vibe-acp", "vibe-app-server", "mistral-vibe"], &["vibe"], &[]),
        (Cloudflare, false, &["wrangler"], &[], &[]),
        (Waypoint, false, &["waypoint"], &[], &[]),
        (Azure, false, &["az"], &[], &[]),
        (Buck2, false, &["buck2"], &[], &[]),
        (Kiro, false, &["kiro-cli"], &[], &[]),
        (Moon, false, &["moon"], &[], &[]),
        (Boundary, false, &["boundary"], &[], &[]),
        (Nextflow, false, &["nextflow"], &[], &[]),
        (Dotnet, true, &["dotnet"], &[], &[]),
        (Ember, false, &["ember", "ember-cli"], &[], &[]),
        (Pack, false, &["pack"], &[], &[]),
        (MinimaxCode, false, &["mcode", "@minimax-ai/code"], &["mcode"], &[]),
        (Stripe, false, &["stripe"], &[], &[]),
        (Netlify, false, &["netlify"], &[], &[]),
        (Proto, false, &["proto"], &[], &[]),
        (R, true, &["Rscript"], &[], &[]),
        (Buildkite, false, &["buildkite-agent"], &[], &[]),
        (Vtcode, false, &["vtcode"], &["vtcode"], &[]),
        (Heroku, false, &["heroku"], &[], &[]),
        (Shopify, false, &["shopify"], &[], &[]),
        (Planetscale, false, &["pscale"], &[], &[]),
        (Junie, false, &["junie"], &[], &[]),
        (Modal, false, &["modal"], &[], &[]),
        (ProtonPass, false, &["pass-cli"], &[], &[]),
        (Poolside, false, &["pool"], &[], &[]),
        (Mongosh, false, &["mongosh"], &[], &[]),
        (Snowflake, false, &["snow", "snowsql"], &[], &[]),
        (Autohand, false, &["autohand"], &["autohand"], &[]),
        (Depot, false, &["depot"], &[], &[]),
        (Datadog, false, &["datadog-ci"], &[], &[]),
        (Render, false, &["render"], &[], &[]),
        (Droid, false, &["droid"], &[], &[]),
        (Oxide, false, &["oxide"], &[], &[]),
        (VitePlus, false, &["vp", "vpr", "vpx", "vite-plus"], &[], &[]),
        (Omp, false, &["@oh-my-pi/pi-coding-agent"], &["omp"], &[]),
        (Codebuddy, false, &["codebuddy", "codebuddy-code", "@tencent-ai/codebuddy-code"], &[], &[]),
        (Gcloud, false, &["gcloud"], &[], &[]),
        (Adb, false, &["adb"], &[], &[]),
        (GrokBuild, false, &["@xai-official/grok"], &[], &[]),
        (Devin, false, &["devin"], &[], &[]),
        (IbmBob, false, &["@ibm/bob"], &[], &[]),
        (Tessl, false, &["tessl", "@tessl/cli"], &[], &[]),
        (Glab, false, &["glab"], &[], &[]),
        (GitlabDuo, false, &["duo-linux-x64", "duo-linux-arm64"], &["gitlab-duo"], &[]),
    ];

    #[test]
    fn new_rows_use_the_reviewed_names_and_report_fields() {
        for &(program, weak, names, app_ids, scripts) in NEW_ROWS {
            let key = program.key();
            assert_eq!(program.spec().names, names, "{key}");
            assert_eq!(program.spec().runtime_aliases, if weak { names } else { &[] as &[&str] }, "{key}");
            assert_eq!(program.spec().app_ids, app_ids, "{key}");
            assert_eq!(program.spec().python_scripts, scripts, "{key}");
            for &name in names {
                assert_eq!(Program::named(name), Some(program), "{name}");
                assert_eq!(Program::named(&format!(" {}\t", name.to_ascii_uppercase())), Some(program), "{name}");
                if weak {
                    continue;
                }
                // A scoped package needs its documented launcher or install path.
                if name.starts_with('@') {
                    assert_eq!(proc(281, "node", &format!("npm exec {name}"), None).program(), Some(program), "{name}");
                    let script = format!("/u/node_modules/{name}/cli.js");
                    assert_eq!(proc(282, "node", "node", Some(&script)).program(), Some(program), "{name}");
                } else {
                    assert_eq!(proc(281, "pager", name, None).program(), Some(program), "{name}");
                    let invoked = Process {
                        invoked_path: Some(format!("/synthetic/bin/{name}")),
                        ..proc(282, "pager", "pager", None)
                    };
                    assert_eq!(invoked.program(), Some(program), "{name}");
                }
            }
            for &id in app_ids {
                assert_eq!(Program::app_id(id), Some(program), "{id}");
            }
            for &script in scripts {
                assert_eq!(Program::python_script(&format!("/synthetic/bin/{script}")), Some(program), "{script}");
            }
        }
        assert_eq!(NEW_ROWS.len(), 125);
        assert_eq!(NEW_ROWS.iter().filter(|row| row.1).count(), 8);
        assert_eq!(Program::ALL.len(), 85 + NEW_ROWS.len());
    }

    /// Every app ID in the batch recognises its program from a report the
    /// front process owns, even when the process names nothing.
    #[test]
    fn app_ids_identify_only_through_an_owned_report() {
        use Program::*;
        let wrapper = proc(200, "wrapper", "wrapper", None);
        let o = owner(&wrapper);
        for (app, program) in [
            ("hermes", Hermes),
            ("goose", Goose),
            ("crush", Crush),
            ("kimi-code", Kimi),
            ("vibe", MistralVibe),
            ("prime-agent", PrimeAgent),
            ("mcode", MinimaxCode),
            ("vtcode", Vtcode),
            ("omp", Omp),
            ("autohand", Autohand),
            ("gitlab-duo", GitlabDuo),
        ] {
            assert_eq!(Program::app_id(app), Some(program), "{app}");
            assert_eq!(identify(std::slice::from_ref(&wrapper), [report(app, Some(&o))]), Some(program), "{app}");
            let wrong_name = Owner { name: "pager".into(), ..o.clone() };
            let wrong_pid = Owner { pid: 201, ..o.clone() };
            for stale in [Some(&wrong_name), Some(&wrong_pid), None] {
                assert_eq!(identify(std::slice::from_ref(&wrapper), [report(app, stale)]), None, "{app}");
            }
            // A report left by a program that exited counts for nothing.
            assert_eq!(identify(&[shell()], [report(app, Some(&o))]), None, "{app}");
        }
        // The same token without an owned report leaves the process unknown.
        assert_eq!(identify(std::slice::from_ref(&wrapper), []), None);
        // A report without an owner, or with the wrong pid or name, names nothing.
        let wrong_name = Owner { name: "pager".into(), ..o.clone() };
        let wrong_pid = Owner { pid: 201, ..o.clone() };
        for stale in [Some(&wrong_name), Some(&wrong_pid), None] {
            assert_eq!(identify(std::slice::from_ref(&wrapper), [report("goose", stale)]), None);
        }
        // An unknown app leaves ordinary process evidence intact.
        let codex = proc(202, "node", "node", Some("/brew/bin/codex"));
        let owned = owner(&codex);
        assert_eq!(
            identify(std::slice::from_ref(&codex), [Report { app: "not-a-program", owner: Some(&owned) }]),
            Some(Codex)
        );
        // Base app names keep working through the fallback.
        assert_eq!(
            identify(std::slice::from_ref(&codex), [Report { app: "claude-code", owner: Some(&owned) }]),
            Some(ClaudeCode)
        );
    }

    /// Tokens that only a status report may use never identify a program
    /// from a process, script or package name.
    #[test]
    fn report_only_tokens_never_name_a_program() {
        use Program::*;
        for (token, program) in
            [("hermes", Hermes), ("goose", Goose), ("prime-agent", PrimeAgent), ("vibe", MistralVibe)]
        {
            assert_eq!(Program::named(token), None, "{token}");
            for p in [
                proc(210, token, token, None),
                proc(210, "wrapper", token, None),
                Process {
                    invoked_path: Some(format!("/synthetic/bin/{token}")),
                    ..proc(210, "wrapper", "wrapper", None)
                },
                proc(210, "wrapper", "wrapper", Some(&format!("/synthetic/bin/{token}"))),
                proc(210, "node", &format!("npm exec {token}"), None),
            ] {
                assert_ne!(identify(std::slice::from_ref(&p), []), Some(program), "{token}: {p:?}");
            }
        }
    }

    /// Pressly's migration tool and a transcription tool already use these
    /// names, so only the report of a program that opted in says which it is.
    #[test]
    fn goose_and_vibe_native_binaries_need_their_reports() {
        use Program::*;
        for (token, program) in [("goose", Goose), ("vibe", MistralVibe)] {
            let native = proc(220, token, token, None);
            assert_eq!(native.program(), None, "{token}");
            assert_eq!(identify(std::slice::from_ref(&native), []), None, "{token}");
            let o = owner(&native);
            assert_eq!(
                identify(std::slice::from_ref(&native), [Report { app: token, owner: Some(&o) }]),
                Some(program),
                "{token}"
            );
        }
        // Mistral Vibe keeps its own process and package names.
        for name in ["vibe-acp", "vibe-app-server", "mistral-vibe"] {
            assert_eq!(Program::named(name), Some(MistralVibe), "{name}");
            assert_eq!(proc(221, name, name, None).program(), Some(MistralVibe), "{name}");
        }
    }

    #[test]
    fn oh_my_pi_and_prime_agent_need_an_owned_report_or_their_package() {
        use Program::*;
        let native = proc(230, "omp", "omp", None);
        assert_eq!(Program::named("omp"), None);
        assert_eq!(native.program(), None);
        let o = owner(&native);
        assert_eq!(identify(std::slice::from_ref(&native), [Report { app: "omp", owner: Some(&o) }]), Some(Omp));
        let stale = Owner { pid: 231, ..o };
        assert_eq!(identify(std::slice::from_ref(&native), [Report { app: "omp", owner: Some(&stale) }]), None);
        assert_eq!(proc(232, "node", "npm exec @oh-my-pi/pi-coding-agent", None).program(), Some(Omp));
        assert_eq!(proc(233, "node", "npm exec @earendil-works/pi-coding-agent", None).program(), Some(Pi));
        // prime-agent is a report-only row.
        assert_eq!(Program::named("prime-agent"), None);
        let p = proc(234, "prime-agent", "prime-agent", None);
        assert_eq!(p.program(), None);
        let o = owner(&p);
        assert_eq!(
            identify(std::slice::from_ref(&p), [Report { app: "prime-agent", owner: Some(&o) }]),
            Some(PrimeAgent)
        );
    }

    #[test]
    fn scoped_packages_identify_bob_and_grok_build_without_bare_names() {
        use Program::*;
        for bare in ["bob", "grok"] {
            assert_eq!(Program::named(bare), None, "{bare}");
            assert_eq!(proc(240, bare, bare, None).program(), None, "{bare}");
            assert_ne!(proc(240, "node", &format!("npm exec {bare}"), None).program(), Some(IbmBob), "{bare}");
        }
        for (package, program) in [("@ibm/bob", IbmBob), ("@xai-official/grok", GrokBuild)] {
            assert_eq!(Program::named(package), Some(program), "{package}");
            assert_eq!(proc(241, "node", &format!("npm exec {package}"), None).program(), Some(program), "{package}");
            let script = format!("/u/node_modules/{package}/cli.js");
            assert_eq!(proc(242, "node", "node", Some(&script)).program(), Some(program), "{package}");
        }
    }

    /// A console entry point identifies Hermes only while Python runs it in
    /// the same process, under the script name its package installs.
    #[test]
    fn hermes_console_script_needs_python_in_the_same_process() {
        use Program::*;
        let console = |pid, name, argv0| Process {
            invoked_path: Some("/synthetic/bin/hermes".into()),
            ..proc(pid, name, argv0, Some("/synthetic/bin/hermes"))
        };
        for p in [
            console(250, "python3.12", "python3"),
            console(251, "python3", "python3"),
            console(252, "python", "python"),
            Process { invoked_path: None, ..console(253, "python3.12", "python3") },
            proc(253, "python3.12", "unknown", Some("/synthetic/bin/hermes")),
        ] {
            assert_eq!(p.program(), Some(Hermes), "{p:?}");
        }
        // The report route works independently.
        let wrapper = proc(254, "bash", "sh", None);
        let o = owner(&wrapper);
        assert_eq!(identify(std::slice::from_ref(&wrapper), [Report { app: "hermes", owner: Some(&o) }]), Some(Hermes));
        let stale = Owner { pid: 255, ..o.clone() };
        assert_eq!(identify(std::slice::from_ref(&wrapper), [Report { app: "hermes", owner: Some(&stale) }]), None);
        assert_eq!(identify(&[shell()], [Report { app: "hermes", owner: Some(&o) }]), None);

        // A native binary that happens to share the name is not Hermes, even
        // when a Python process is its ancestor.
        let native = proc(256, "hermes", "/synthetic/bin/hermes", None);
        let python = proc(257, "python3.12", "python3", None);
        assert_ne!(identify(&[native.clone(), python.clone()], []), Some(Hermes));
        assert_eq!(identify(&[native], []), None);
        // Nor is a shell, a title, a local script or a package of that name.
        for p in [
            Process { script: Some("hermes".into()), ..proc(258, "sh", "sh", None) },
            proc(258, "python3.12", "python /synthetic/bin/hermes", None),
            Process { script: Some("/lab/hermes.py".into()), ..proc(259, "python3.12", "python3", None) },
            proc(259, "node", "npm exec hermes", None),
            Process { script: Some("/lab/hermes".into()), ..proc(259, "pager", "pager", None) },
        ] {
            assert_ne!(p.program(), Some(Hermes), "{p:?}");
        }
        // Node and Ruby running that script name keep their own runtime.
        assert_eq!(proc(262, "node", "node", Some("/synthetic/bin/hermes")).program(), Some(Node));
        assert_eq!(proc(263, "ruby", "ruby", Some("/synthetic/bin/hermes")).program(), Some(Ruby));
        // An unrelated editor nearer the foreground still wins.
        let vim = proc(260, "vim", "vim", None);
        assert_eq!(identify(&[vim, console(261, "python3.12", "python3")], []), Some(Vim));
    }

    /// A runtime's name is a fallback for the whole chain, not a payload.
    #[test]
    fn new_runtimes_are_a_fallback_for_the_whole_chain() {
        use Program::*;
        let vim = proc(270, "vim", "vim", None);
        let python = proc(271, "python3", "python3", None);
        let deno = proc(272, "deno", "deno", None);
        let table: &[(&[&str], Program)] = &[
            (&["node", "nodejs"], Node),
            (&["bun"], Bun),
            (&["swift"], Swift),
            (&["julia"], Julia),
            (&["crystal"], Crystal),
            (&["dart"], Dart),
            (&["dotnet"], Dotnet),
            (&["Rscript"], R),
        ];
        for &(names, program) in table {
            assert_eq!(program.spec().runtime_aliases, names, "{}", program.key());
            for &name in names {
                let alone = proc(273, name, name, None);
                assert_eq!(alone.program(), Some(program), "{name}");
                assert_eq!(identify(&[alone.clone(), vim.clone()], []), Some(Vim), "{name}");
                assert_eq!(identify(&[alone.clone(), python.clone()], []), Some(program), "{name}");
                assert_eq!(identify(&[alone.clone(), deno.clone()], []), Some(program), "{name}");
                for script in ["/synthetic/bin/codex", "/lab/node_modules/@openai/codex/run.js"] {
                    let payload = Process { script: Some(script.into()), ..alone.clone() };
                    assert_eq!(payload.program(), Some(Codex), "{name}");
                }
            }
        }
        // Two runtimes: the nearest one decides.
        assert_eq!(identify(&[proc(274, "bun", "bun", None), python], []), Some(Bun));
        // A recognized process anywhere in the front chain beats a nearer runtime.
        assert_eq!(identify(&[proc(275, "bun", "bun", None), vim], []), Some(Vim));
        // Only an executable token is runtime evidence.
        for not_runtime in ["node.js", "node_modules", "bun.sh", "julia-1.10", "dotnet --info", "swift build"] {
            assert_eq!(proc(276, "pager", not_runtime, None).program(), None, "{not_runtime}");
            assert_eq!(proc(276, not_runtime, "pager", None).program(), None, "{not_runtime}");
        }
    }

    #[test]
    fn owners_parse_with_their_name() {
        assert_eq!(Owner::parse(&json!({"pid": 5, "name": "node"})), Some(Owner { pid: 5, name: "node".into() }));
        assert_eq!(Owner::parse(&json!({"pid": 5})), None);
        assert_eq!(Owner::parse(&Value::Null), None);
    }
}
