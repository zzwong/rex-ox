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
        Self::ALL.into_iter().find(|p| p.spec().python_scripts.iter().any(|s| *s == name))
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
            .and_then(|path| {
                self.python_console(path)
                    .or_else(|| strong_name(script_base(path)))
                    .or_else(|| package(path))
            })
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

/// The file name in `path`, without an extension a script would carry.
fn base(path: &str) -> &str {
    strip_extension(basename(path), &[".js", ".mjs", ".cjs", ".ts", ".py", ".exe", ".cmd"])
}

fn script_base(path: &str) -> &str {
    // Rex reports these suffixes in script fields, not as executable aliases.
    let name = basename(path);
    let stem = strip_extension(name, &[".php", ".rb", ".pl"]);
    if stem == name { base(path) } else { stem }
}

fn strong_name(name: &str) -> Option<Program> {
    Program::named(name).filter(|p| !p.spec().runtime_aliases.iter().any(|a| a.eq_ignore_ascii_case(name.trim())))
}

fn executable_token(path: &str) -> &str {
    strip_extension(basename(path).trim(), &[".exe", ".cmd"])
}

fn executable(path: &str) -> Option<Evidence> {
    if let Some(program) = strong_name(base(path)) {
        return Some(Evidence::Strong(program));
    }
    // Script extensions and version-like parts of a title are not runtime evidence.
    let name = executable_token(path);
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
        strong_name(base(path)).map(Evidence::Strong)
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
        _ => strong_name(name),
    }
}

/// The last `node_modules` in a script path names the innermost package.
fn package(path: &str) -> Option<Program> {
    let parts: Vec<_> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let at = parts.iter().rposition(|p| *p == "node_modules")?;
    let first = parts.get(at + 1)?;
    if first.starts_with('@') {
        let name = parts.get(at + 2)?;
        package_name(&format!("{first}/{name}")).or_else(|| strong_name(name))
    } else {
        strong_name(first)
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
fn reported_program(app: &str) -> Option<Program> {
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
            ("node running something else", proc(40, "node", "node", Some("/srv/app/server.js")), None),
            ("python -m, which names no script", proc(41, "python3.14", "python3", None), Some(Program::Python)),
            ("sh -c", proc(42, "bash", "sh", None), None),
            ("npx running a local package", proc(43, "node", "npm exec ./tools/devserver", None), None),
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
        use std::collections::HashSet;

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
        ] {
            assert_eq!(Program::named(input), None, "{input}");
        }
    }

    /// A carrier command, a launcher or a name two unrelated tools share
    /// names no program.
    #[test]
    fn carriers_collisions_and_launchers_name_nothing() {
        for input in [
            "node",
            "nodejs",
            "bun",
            "bunx",
            "julia",
            "python3.14",
            "sh",
            "bash",
            "npx",
            "uvx",
            "bat",
            "task",
            "sentry",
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
        let script = Process { script: Some("/lab/vim.py".into()), ..python.clone() };
        let nested = Process {
            script: Some("/lab/node_modules/prettier/node_modules/@openai/codex/main.js".into()),
            ..python.clone()
        };
        let invoked = Process { invoked_path: Some("/lab/bin/vim".into()), ..python.clone() };
        let uv = proc(104, "uv", "uv", None);
        // `uv run python app.py` lists the interpreter first and uv behind it.
        let uv_run = Process { script: Some("/lab/app.py".into()), ..python.clone() };
        assert_eq!(script.program(), Some(Vim));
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
                assert_eq!(proc(111, "node", "node", Some(&script)).program(), None, "{name}");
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
        let unknown_script = proc(116, "node", "node", Some("/lab/python3.14.py"));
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
                assert_eq!(proc(131, "node", "node", Some(&script)).program(), None, "{script}");
            }
            assert_eq!(proc(131, "node", &format!("npm exec {name}"), None).program(), None);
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

    #[test]
    fn observed_runtime_scripts_keep_their_program() {
        for (name, argv0, path, suffix, runtime) in [
            ("php", "php", "/lab/bin/php", "php", Program::Php),
            ("ruby-mri", "ruby", "/lab/bin/ruby", "rb", Program::Ruby),
            ("perl", "perl", "/usr/bin/perl", "pl", Program::Perl),
            ("python3.14", "python3", "/lab/bin/python3", "py", Program::Python),
        ] {
            let mut process = Process { invoked_path: Some(path.into()), ..proc(117, name, argv0, None) };
            assert_eq!(identify(&[process.clone(), shell()], []), Some(runtime));
            process.script = Some(format!("/lab/vim.{suffix}"));
            assert_eq!(identify(&[process, shell()], []), Some(Program::Vim));
        }
        for extension in [".php", ".rb", ".pl"] {
            let alias = format!("vim{extension}");
            assert_eq!(proc(118, "unknown", &alias, None).program(), None);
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
            assert_eq!(proc(121, "node", title, None).program(), None, "{title}");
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
        let uv_script = Process { script: Some("/lab/uv.py".into()), ..uvx.clone() };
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

    #[test]
    fn owners_parse_with_their_name() {
        assert_eq!(Owner::parse(&json!({"pid": 5, "name": "node"})), Some(Owner { pid: 5, name: "node".into() }));
        assert_eq!(Owner::parse(&json!({"pid": 5})), None);
        assert_eq!(Owner::parse(&Value::Null), None);
    }
}
