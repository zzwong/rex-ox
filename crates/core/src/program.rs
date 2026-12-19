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
mod tests;
