//! Rex coding-agent integration: wraps `rex skill {status, setup, remove}`
//! and turns the CLI output into state for Settings > Integrations.

use std::process::Command;

use rex_core::program::Program;
use serde_json::Value;

/// The agents the Integrations card names, in the order it lists them. They
/// are the four the Rex skill teaches.
pub const INTEGRATION_AGENTS: [&str; 4] = ["claude", "codex", "opencode", "pi"];

/// The agents the walkthrough offers to bring a terminal setup over: the four
/// above, and Antigravity, which the walkthrough can start without the Rex
/// skill.
pub const MIGRATION_AGENTS: [&str; 5] = ["claude", "codex", "opencode", "pi", "agy"];

/// Only programs marked as agents supply a name and mark to
/// Settings > Integrations. Other IDs keep their reported label and neutral tile.
pub fn agent_program(id: &str) -> Option<Program> {
    Program::named(id).filter(|p| p.is_agent())
}

/// The harness IDs the Integrations card shows in its top row: the ones
/// `rex skill status` reported once loaded, or the default four before then.
pub fn integration_logo_ids(status: &StatusLoad) -> Vec<&str> {
    match status {
        StatusLoad::Ready(st) if !st.harnesses.is_empty() => st.harnesses.iter().map(|h| h.id.as_str()).collect(),
        _ => INTEGRATION_AGENTS.to_vec(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Skill,
    Hook,
    Other,
}

impl ItemKind {
    fn parse(s: &str) -> Self {
        match s {
            "skill" => Self::Skill,
            "hook" => Self::Hook,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Skill => "Skill",
            Self::Hook => "Hooks",
            Self::Other => "Item",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemState {
    Current,
    Outdated,
    Missing,
    Foreign,
    Unreadable,
    Unsupported,
    Unknown,
}

impl ItemState {
    fn parse(s: &str) -> Self {
        match s {
            "current" => Self::Current,
            "outdated" => Self::Outdated,
            "missing" => Self::Missing,
            "foreign" => Self::Foreign,
            "unreadable" => Self::Unreadable,
            "unsupported" => Self::Unsupported,
            _ => Self::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Outdated => "outdated",
            Self::Missing => "missing",
            Self::Foreign => "foreign",
            Self::Unreadable => "unreadable",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentItem {
    pub kind: ItemKind,
    pub path: Option<String>,
    pub state: ItemState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionNaming {
    Unreported,
    Known(bool),
    Unknown,
}

impl SessionNaming {
    fn as_bool(self) -> Option<bool> {
        match self {
            Self::Known(on) => Some(on),
            Self::Unreported | Self::Unknown => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessStatus {
    pub id: String,
    pub detected: bool,
    pub session_naming: SessionNaming,
    pub items: Vec<AgentItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillStatus {
    pub scope: String,
    pub harnesses: Vec<HarnessStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollupTone {
    Ok,
    Warn,
    Error,
    Muted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HarnessMeta {
    pub glyph: &'static str,
    pub color_hex: u32,
}

pub fn harness_meta(id: &str) -> HarnessMeta {
    match id {
        "claude" => HarnessMeta { glyph: "*", color_hex: 0xd97706 },
        "codex" => HarnessMeta { glyph: "◎", color_hex: 0x10a37f },
        "opencode" => HarnessMeta { glyph: "◇", color_hex: 0x6366f1 },
        "pi" => HarnessMeta { glyph: "π", color_hex: 0xec4899 },
        _ => HarnessMeta { glyph: "•", color_hex: 0x6b7280 },
    }
}

impl HarnessStatus {
    pub fn display_name(&self) -> String {
        agent_program(&self.id).map_or_else(|| self.id.clone(), |p| p.name().to_owned())
    }

    pub fn supported_items(&self) -> impl Iterator<Item = &AgentItem> {
        self.items.iter().filter(|item| item.state != ItemState::Unsupported)
    }

    pub fn is_installed(&self) -> bool {
        self.supported_items().any(|item| matches!(item.state, ItemState::Current | ItemState::Outdated))
    }

    pub fn has_conflict(&self) -> bool {
        self.supported_items().any(|item| matches!(item.state, ItemState::Foreign | ItemState::Unreadable))
    }

    pub fn all_current(&self) -> bool {
        let mut saw_supported = false;
        for item in self.supported_items() {
            saw_supported = true;
            if item.state != ItemState::Current {
                return false;
            }
        }
        saw_supported
    }

    pub fn needs_update(&self) -> bool {
        let has_outdated = self.supported_items().any(|item| item.state == ItemState::Outdated);
        let partial_install =
            self.is_installed() && self.supported_items().any(|item| item.state == ItemState::Missing);
        has_outdated || partial_install
    }

    pub fn rollup(&self) -> (RollupTone, &'static str) {
        if self.supported_items().any(|i| i.state == ItemState::Foreign) {
            (RollupTone::Error, "Conflict")
        } else if self.supported_items().any(|i| i.state == ItemState::Unreadable) {
            (RollupTone::Error, "Unreadable")
        } else if self.all_current() {
            (RollupTone::Ok, "Installed")
        } else if self.needs_update() {
            (RollupTone::Warn, "Update available")
        } else if self.detected {
            (RollupTone::Muted, "Not installed")
        } else {
            (RollupTone::Muted, "Not detected")
        }
    }

    pub fn detail_line(&self, home: Option<&str>) -> String {
        if !self.is_installed() && !self.has_conflict() {
            return if self.detected {
                "Detected — ready to install.".to_owned()
            } else {
                "Agent not detected on this machine.".to_owned()
            };
        }

        let mut parts: Vec<String> = self
            .supported_items()
            .map(|item| {
                let mut part = format!("{} {}", item.kind.label(), item.state.label());
                if matches!(item.state, ItemState::Foreign | ItemState::Unreadable)
                    && let Some(path) = &item.path
                {
                    part.push_str(&format!(" ({})", tilde_path(path, home)));
                }
                part
            })
            .collect();

        if self.items.iter().any(|item| item.kind == ItemKind::Hook && item.state == ItemState::Unsupported) {
            parts.push("Hooks not supported".to_owned());
        }
        if let Some(naming) = self.session_naming.as_bool() {
            parts.push(if naming { "Session naming on" } else { "Session naming off" }.to_owned());
        }
        parts.join(" · ")
    }
}

impl SkillStatus {
    pub fn has_installed(&self) -> bool {
        self.harnesses.iter().any(HarnessStatus::is_installed)
    }

    /// Applies the saved choice only on a confirmed first skill install.
    pub fn default_setup_naming(&self, settings: &crate::settings::Settings) -> Result<Option<bool>, String> {
        let mut supported = self.harnesses.iter().filter(|h| INTEGRATION_AGENTS.contains(&h.id.as_str())).peekable();
        if supported.peek().is_none() || supported.any(|h| !h.items.iter().any(|item| item.kind == ItemKind::Skill)) {
            return Err("The status report did not include skill status for the supported agents.".to_owned());
        }
        // Hooks don't carry the choice, but an unknown or unreadable skill
        // isn't evidence of a first install.
        let first_install = self.harnesses.iter().all(|h| {
            h.session_naming == SessionNaming::Unreported
                && h.items
                    .iter()
                    .filter(|item| item.kind == ItemKind::Skill)
                    .all(|item| matches!(item.state, ItemState::Missing | ItemState::Unsupported))
        });
        Ok(first_install.then_some(settings.agents_name_sessions))
    }

    pub fn summary_lines(&self) -> (String, String) {
        let total = self.harnesses.len();
        let current = self.harnesses.iter().filter(|h| h.all_current()).count();
        let installed = self.harnesses.iter().filter(|h| h.is_installed()).count();
        let conflicts = self.harnesses.iter().filter(|h| h.has_conflict()).count();
        let outdated = self.harnesses.iter().filter(|h| h.needs_update()).count();
        let detected = self.harnesses.iter().filter(|h| h.detected).count();

        let headline = if installed == 0 {
            if conflicts > 0 {
                format!("{conflicts} agent conflict{}", plural(conflicts))
            } else {
                "Not installed".to_owned()
            }
        } else if current == total && total > 0 {
            format!("Installed for all {total} agents")
        } else {
            format!("Installed for {installed} of {total} agents")
        };

        let mut notes = Vec::new();
        if detected > 0 {
            notes.push(format!("{detected} detected"));
        } else if installed == 0 {
            notes.push("Install writes the user-level skill for supported agents".to_owned());
        }
        if outdated > 0 {
            notes.push(format!("{outdated} outdated"));
        }
        if conflicts > 0 {
            notes.push(format!("{conflicts} need attention"));
        }
        if !self.scope.is_empty() && installed > 0 {
            notes.push(format!("{} scope", self.scope));
        }

        (headline, notes.join(" · "))
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Refresh,
    Setup,
    Remove,
}

impl ActionKind {
    pub fn busy_label(self) -> &'static str {
        match self {
            Self::Refresh => "Checking…",
            Self::Setup => "Installing…",
            Self::Remove => "Removing…",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionOutput {
    pub kind: ActionKind,
    pub command_line: String,
    pub succeeded: bool,
    pub exit_code: Option<i32>,
    pub output: String,
}

impl ActionOutput {
    pub fn status_badge(&self) -> String {
        if self.succeeded {
            "Succeeded".to_owned()
        } else if let Some(code) = self.exit_code {
            format!("Failed (exit {code})")
        } else {
            "Failed".to_owned()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusLoad {
    Loading,
    Ready(SkillStatus),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallRequest {
    Default,
    SetNaming(bool),
}

#[derive(Debug, PartialEq, Eq)]
pub struct SetupRequest {
    pub session_naming: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct IntegrationsState {
    pub status: StatusLoad,
    pub busy: Option<ActionKind>,
    pub last_action: Option<ActionOutput>,
    pub op_seq: u64,
    // Until setup starts, the intent belongs to this Settings window. Closing
    // it abandons the intent rather than starting a mutation out of sight.
    pending_install: Option<InstallRequest>,
}

impl IntegrationsState {
    pub fn new() -> Self {
        Self { status: StatusLoad::Loading, busy: None, last_action: None, op_seq: 0, pending_install: None }
    }

    /// Returns whether a new probe is needed. Ready status can be stale even
    /// while idle: `rex skill` can be run independently of Settings.
    pub fn queue_install(&mut self, request: InstallRequest) -> bool {
        if matches!(self.busy, Some(ActionKind::Setup | ActionKind::Remove)) {
            return false;
        }
        if self.pending_install.is_none() || matches!(request, InstallRequest::SetNaming(_)) {
            self.pending_install = Some(request);
        }
        self.busy.is_none()
    }

    pub fn finish_refresh(
        &mut self,
        result: Result<SkillStatus, String>,
        settings: &crate::settings::Settings,
    ) -> Option<SetupRequest> {
        self.busy = None;
        let pending = self.pending_install.take();
        match result.and_then(|status| {
            let setup = if let Some(request) = pending {
                let default_naming = status.default_setup_naming(settings)?;
                let session_naming = match request {
                    InstallRequest::Default => default_naming,
                    InstallRequest::SetNaming(on) => Some(on),
                };
                Some(SetupRequest { session_naming })
            } else {
                None
            };
            Ok((status, setup))
        }) {
            Ok((status, setup)) => {
                self.status = StatusLoad::Ready(status);
                setup
            }
            Err(err) => {
                self.status = StatusLoad::Failed(err);
                None
            }
        }
    }

    pub fn has_installed(&self) -> bool {
        matches!(&self.status, StatusLoad::Ready(st) if st.has_installed())
    }

    /// The session-naming choice an installed skill carries, which is what
    /// agents actually do, whoever installed it.
    pub fn installed_naming(&self) -> Option<bool> {
        let StatusLoad::Ready(st) = &self.status else { return None };
        st.harnesses.iter().filter(|h| h.is_installed()).find_map(|h| h.session_naming.as_bool())
    }
}

pub fn status_args() -> Vec<String> {
    ["--color=never", "skill", "status", "--json"].into_iter().map(str::to_owned).collect()
}

/// `rex skill setup` keeps the installed session-naming choice when the flag
/// is left out, so `None` updates without overriding a choice made elsewhere.
pub fn setup_args(session_naming: Option<bool>) -> Vec<String> {
    let mut args: Vec<String> = ["--color=never", "skill", "setup"].into_iter().map(str::to_owned).collect();
    if let Some(on) = session_naming {
        args.push(format!("--session-naming={on}"));
    }
    args
}

pub fn remove_args() -> Vec<String> {
    ["--color=never", "skill", "remove"].into_iter().map(str::to_owned).collect()
}

pub fn format_command_line(args: &[String]) -> String {
    format!("rex {}", args.join(" "))
}

pub fn tilde_path(path: &str, home: Option<&str>) -> String {
    if let Some(home) = home.filter(|h| !h.is_empty())
        && let Some(rest) = path.strip_prefix(home)
    {
        if rest.is_empty() {
            return "~".to_owned();
        }
        if rest.starts_with('/') {
            return format!("~{rest}");
        }
    }
    path.to_owned()
}

pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

pub fn combine_output(stdout: &[u8], stderr: &[u8]) -> String {
    let out = strip_ansi(&String::from_utf8_lossy(stdout)).trim().to_owned();
    let err = strip_ansi(&String::from_utf8_lossy(stderr)).trim().to_owned();
    match (out.is_empty(), err.is_empty()) {
        (true, true) => String::new(),
        (false, true) => out,
        (true, false) => err,
        (false, false) => format!("{out}\n\n{err}"),
    }
}

pub fn parse_status_json(raw: &str) -> Result<SkillStatus, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Could not parse `rex skill status --json`: {e}"))?;
    let invalid = |field| format!("Could not parse `rex skill status --json`: invalid or missing {field}");
    let scope = val["scope"].as_str().unwrap_or_default().to_owned();
    // An incomplete report must not be mistaken for a confirmed first install.
    let harnesses = val["harnesses"]
        .as_array()
        .ok_or_else(|| invalid("harnesses"))?
        .iter()
        .map(|h| {
            let id = h["id"].as_str().ok_or_else(|| invalid("harness id"))?.to_owned();
            let items = h["items"]
                .as_array()
                .ok_or_else(|| invalid("harness items"))?
                .iter()
                .map(|item| {
                    let kind = item["kind"].as_str().ok_or_else(|| invalid("item kind"))?;
                    let state = item["state"].as_str().ok_or_else(|| invalid("item state"))?;
                    Ok(AgentItem {
                        kind: ItemKind::parse(kind),
                        path: item["path"].as_str().map(str::to_owned),
                        state: ItemState::parse(state),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let session_naming = match h.get("session_naming") {
                None | Some(Value::Null) => SessionNaming::Unreported,
                Some(Value::Bool(on)) => SessionNaming::Known(*on),
                Some(_) => SessionNaming::Unknown,
            };
            Ok(HarnessStatus { id, detected: h["detected"].as_bool().unwrap_or(false), session_naming, items })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(SkillStatus { scope, harnesses })
}

fn run_command_with(program: &str, args: &[String]) -> Result<(bool, Option<i32>, String, String), String> {
    let out = Command::new(program).args(args).output().map_err(|e| format!("Could not run `{program}`: {e}"))?;
    let stdout = strip_ansi(&String::from_utf8_lossy(&out.stdout));
    let combined = combine_output(&out.stdout, &out.stderr);
    Ok((out.status.success(), out.status.code(), stdout, combined))
}

pub fn probe_status() -> Result<SkillStatus, String> {
    let args = status_args();
    let (ok, code, stdout, combined) = run_command_with("rex", &args)?;
    if !ok {
        let msg = if combined.is_empty() {
            format!("`{}` exited with {:?}", format_command_line(&args), code)
        } else {
            combined
        };
        return Err(msg);
    }
    parse_status_json(&stdout)
}

fn run_action(kind: ActionKind, args: Vec<String>) -> (ActionOutput, Result<SkillStatus, String>) {
    let command_line = format_command_line(&args);
    let action = match run_command_with("rex", &args) {
        Ok((succeeded, exit_code, _stdout, combined)) => ActionOutput {
            kind,
            command_line,
            succeeded,
            exit_code,
            output: if combined.is_empty() {
                if succeeded { "Completed with no output.".to_owned() } else { "Failed with no output.".to_owned() }
            } else {
                combined
            },
        },
        Err(err) => ActionOutput { kind, command_line, succeeded: false, exit_code: None, output: err },
    };
    let status = probe_status();
    (action, status)
}

pub fn run_setup(session_naming: Option<bool>) -> (ActionOutput, Result<SkillStatus, String>) {
    run_action(ActionKind::Setup, setup_args(session_naming))
}

pub fn run_remove() -> (ActionOutput, Result<SkillStatus, String>) {
    run_action(ActionKind::Remove, remove_args())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_JSON: &str = r#"{
        "scope": "user",
        "harnesses": [
            {
                "id": "claude",
                "detected": true,
                "session_naming": true,
                "items": [
                    {"kind": "skill", "path": "/home/fixture-pilot/.claude/skills/rex/SKILL.md", "state": "current"},
                    {"kind": "hook", "path": "/home/fixture-pilot/.claude/settings.json", "state": "current"}
                ]
            },
            {
                "id": "codex",
                "detected": true,
                "session_naming": true,
                "items": [
                    {"kind": "skill", "path": "/home/fixture-pilot/.agents/skills/rex/SKILL.md", "state": "outdated"},
                    {"kind": "hook", "path": "/home/fixture-pilot/.codex/hooks.json", "state": "missing"}
                ]
            },
            {
                "id": "opencode",
                "detected": false,
                "items": [
                    {"kind": "skill", "path": "/home/fixture-pilot/.config/opencode/skills/rex/SKILL.md", "state": "missing"},
                    {"kind": "hook", "state": "unsupported"}
                ]
            },
            {
                "id": "pi",
                "detected": true,
                "items": [
                    {"kind": "skill", "path": "/home/fixture-pilot/.pi/agent/skills/rex/SKILL.md", "state": "foreign"},
                    {"kind": "hook", "state": "unsupported"}
                ]
            }
        ]
    }"#;

    #[test]
    fn parses_status_fixture_and_unknown_variants() {
        let parsed = parse_status_json(SAMPLE_JSON).unwrap();
        assert_eq!(parsed.scope, "user");
        assert_eq!(parsed.harnesses.len(), 4);
        assert_eq!(parsed.harnesses[0].session_naming, SessionNaming::Known(true));
        assert_eq!(parsed.harnesses[2].session_naming, SessionNaming::Unreported);
        assert_eq!(parsed.harnesses[2].items[1].state, ItemState::Unsupported);
        assert_eq!(parsed.harnesses[3].items[0].state, ItemState::Foreign);

        let forward = r#"{"scope":"user","harnesses":[{"id":"windsurf","detected":true,"items":[{"kind":"plugin","state":"staged"}]}]}"#;
        let parsed_forward = parse_status_json(forward).unwrap();
        assert_eq!(parsed_forward.harnesses[0].display_name(), "windsurf");
        assert_eq!(parsed_forward.harnesses[0].items[0].kind, ItemKind::Other);
        assert_eq!(parsed_forward.harnesses[0].items[0].state, ItemState::Unknown);
    }

    #[test]
    fn rollup_tones_labels_and_details_match_states() {
        let parsed = parse_status_json(SAMPLE_JSON).unwrap();
        assert_eq!(parsed.harnesses[0].rollup(), (RollupTone::Ok, "Installed"));
        assert_eq!(parsed.harnesses[1].rollup(), (RollupTone::Warn, "Update available"));
        assert_eq!(parsed.harnesses[2].rollup(), (RollupTone::Muted, "Not detected"));
        assert_eq!(parsed.harnesses[3].rollup(), (RollupTone::Error, "Conflict"));

        assert!(parsed.has_installed());

        let pi_detail = parsed.harnesses[3].detail_line(Some("/home/fixture-pilot"));
        assert!(pi_detail.contains("Skill foreign (~/.pi/agent/skills/rex/SKILL.md)"), "{pi_detail}");
        assert!(pi_detail.contains("Hooks not supported"), "{pi_detail}");

        let claude_detail = parsed.harnesses[0].detail_line(Some("/home/fixture-pilot"));
        assert_eq!(claude_detail, "Skill current · Hooks current · Session naming on");
    }

    #[test]
    fn empty_status_defaults_to_install() {
        let raw = r#"{
            "scope": "user",
            "harnesses": [
                {"id": "claude", "detected": true, "items": [{"kind": "skill", "state": "missing"}, {"kind": "hook", "state": "missing"}]},
                {"id": "pi", "detected": false, "items": [{"kind": "skill", "state": "missing"}, {"kind": "hook", "state": "unsupported"}]}
            ]
        }"#;
        let parsed = parse_status_json(raw).unwrap();
        assert!(!parsed.has_installed());
        assert_eq!(parsed.harnesses[0].rollup(), (RollupTone::Muted, "Not installed"));
        assert_eq!(parsed.harnesses[1].rollup(), (RollupTone::Muted, "Not detected"));
        let (headline, _) = parsed.summary_lines();
        assert_eq!(headline, "Not installed");
    }

    #[test]
    fn arg_builders_and_output_formatting_are_exact() {
        assert_eq!(status_args(), ["--color=never", "skill", "status", "--json"]);
        assert_eq!(setup_args(Some(false)), ["--color=never", "skill", "setup", "--session-naming=false"]);
        assert_eq!(setup_args(Some(true)), ["--color=never", "skill", "setup", "--session-naming=true"]);
        assert_eq!(remove_args(), ["--color=never", "skill", "remove"]);
        assert_eq!(format_command_line(&setup_args(Some(true))), "rex --color=never skill setup --session-naming=true");

        let clean = combine_output(b"\x1b[32mInstalled\x1b[0m\n", b"Error: foreign file\n");
        assert_eq!(clean, "Installed\n\nError: foreign file");
        assert_eq!(
            tilde_path("/home/fixture-pilot/.claude/skills/rex/SKILL.md", Some("/home/fixture-pilot")),
            "~/.claude/skills/rex/SKILL.md"
        );
        assert_eq!(
            tilde_path("/home/fixture-pilot-two/.claude", Some("/home/fixture-pilot")),
            "/home/fixture-pilot-two/.claude"
        );
    }

    #[test]
    fn agent_programs_come_from_the_program_names() {
        assert_eq!(agent_program("agy"), Some(Program::Antigravity));
        assert_eq!(agent_program("antigravity"), Some(Program::Antigravity));
        assert_eq!(agent_program("windsurf"), None);
    }

    #[test]
    fn reported_harnesses_keep_their_order_and_use_known_names() {
        let raw = r#"{"scope":"user","harnesses":[
            {"id":"agy","detected":true,"items":[{"kind":"skill","state":"current"}]},
            {"id":"herdr-linux-aarch64","detected":true,"items":[]},
            {"id":"fixture-harness","detected":true,"items":[]}
        ]}"#;
        let parsed = parse_status_json(raw).unwrap();
        let names: Vec<_> = parsed.harnesses.iter().map(HarnessStatus::display_name).collect();
        assert_eq!(names, ["Antigravity", "herdr", "fixture-harness"]);
        assert_eq!(agent_program(&parsed.harnesses[1].id), Some(Program::Herdr));
        assert_eq!(agent_program(&parsed.harnesses[2].id), None);
        let status = StatusLoad::Ready(parsed);
        assert_eq!(integration_logo_ids(&status), ["agy", "herdr-linux-aarch64", "fixture-harness"]);
    }

    #[test]
    fn logo_ids_fall_back_to_the_defaults() {
        let empty = StatusLoad::Ready(SkillStatus { scope: "user".into(), harnesses: vec![] });
        for status in [StatusLoad::Loading, StatusLoad::Failed("err".into()), empty] {
            assert_eq!(integration_logo_ids(&status), ["claude", "codex", "opencode", "pi"]);
        }
    }

    #[test]
    fn every_agent_the_integrations_page_lists_has_a_mark() {
        use crate::marks;

        for id in INTEGRATION_AGENTS {
            let program = agent_program(id).unwrap_or_else(|| panic!("{id} has no program"));
            assert!(
                marks::path(program).and_then(marks::load).is_some(),
                "{id} is listed on Integrations but has no mark"
            );
        }
    }

    #[test]
    fn setup_without_a_choice_keeps_the_installed_one() {
        assert_eq!(setup_args(None), ["--color=never", "skill", "setup"]);
    }

    fn status_with_skill(state: ItemState) -> SkillStatus {
        SkillStatus {
            scope: "user".to_owned(),
            harnesses: vec![HarnessStatus {
                id: "claude".to_owned(),
                detected: true,
                session_naming: if state == ItemState::Missing {
                    SessionNaming::Unreported
                } else {
                    SessionNaming::Known(false)
                },
                items: vec![
                    AgentItem { kind: ItemKind::Skill, path: None, state },
                    AgentItem { kind: ItemKind::Hook, path: None, state: ItemState::Current },
                ],
            }],
        }
    }

    #[test]
    fn duplicate_installs_wait_for_one_probe_and_keep_installed_naming() {
        let settings = crate::settings::Settings { agents_name_sessions: true, ..Default::default() };
        let mut state = IntegrationsState::new();
        assert!(state.queue_install(InstallRequest::Default));
        state.busy = Some(ActionKind::Refresh);
        assert!(!state.queue_install(InstallRequest::Default));

        let installed = status_with_skill(ItemState::Outdated);
        assert_eq!(state.finish_refresh(Ok(installed.clone()), &settings), Some(SetupRequest { session_naming: None }));
        assert_eq!(state.installed_naming(), Some(false));
        state.busy = Some(ActionKind::Refresh);
        assert_eq!(state.finish_refresh(Ok(installed), &settings), None);
    }

    #[test]
    fn install_uses_fresh_status_and_applies_default_when_only_hooks_are_installed() {
        let settings = crate::settings::Settings { agents_name_sessions: true, ..Default::default() };
        let mut state = IntegrationsState::new();
        state.status = StatusLoad::Ready(status_with_skill(ItemState::Current));
        assert!(state.queue_install(InstallRequest::Default), "a cached Ready value is not a fresh probe");
        state.busy = Some(ActionKind::Refresh);

        let setup = state.finish_refresh(Ok(status_with_skill(ItemState::Missing)), &settings);
        assert!(state.has_installed(), "hooks still count in integration reporting");
        assert_eq!(setup, Some(SetupRequest { session_naming: Some(true) }));
    }

    #[test]
    fn explicit_naming_choice_survives_later_default_request() {
        let settings = crate::settings::Settings { agents_name_sessions: true, ..Default::default() };
        let mut state = IntegrationsState::new();
        state.busy = Some(ActionKind::Refresh);
        assert!(!state.queue_install(InstallRequest::Default));
        assert!(!state.queue_install(InstallRequest::SetNaming(false)));
        assert!(!state.queue_install(InstallRequest::Default));

        let setup = state.finish_refresh(Ok(status_with_skill(ItemState::Current)), &settings);
        assert_eq!(setup, Some(SetupRequest { session_naming: Some(false) }));
    }

    #[test]
    fn failed_probe_drops_pending_install_and_a_new_request_can_retry() {
        let settings = crate::settings::Settings::default();
        let mut state = IntegrationsState::new();
        state.busy = Some(ActionKind::Refresh);
        assert!(!state.queue_install(InstallRequest::Default));
        let error = "Could not run `rex`".to_owned();
        assert_eq!(state.finish_refresh(Err(error.clone()), &settings), None);
        assert_eq!(state.status, StatusLoad::Failed(error.clone()));

        state.busy = Some(ActionKind::Refresh);
        assert_eq!(state.finish_refresh(Ok(status_with_skill(ItemState::Missing)), &settings), None);
        state.busy = Some(ActionKind::Refresh);
        assert_eq!(state.finish_refresh(Err(error), &settings), None);
        assert!(state.queue_install(InstallRequest::Default));
        state.busy = Some(ActionKind::Refresh);
        assert!(state.finish_refresh(Ok(status_with_skill(ItemState::Missing)), &settings).is_some());
    }

    #[test]
    fn install_does_not_start_or_queue_during_a_mutation() {
        let mut state = IntegrationsState::new();
        state.status = StatusLoad::Ready(status_with_skill(ItemState::Current));
        for action in [ActionKind::Setup, ActionKind::Remove] {
            state.busy = Some(action);
            assert!(!state.queue_install(InstallRequest::Default));
            assert_eq!(state.pending_install, None);
        }
    }

    #[test]
    fn incomplete_status_is_not_a_confirmed_first_install() {
        let settings = crate::settings::Settings::default();
        for raw in [
            "{}",
            r#"{"harnesses":[]}"#,
            r#"{"harnesses":[{"id":"claude"}]}"#,
            r#"{"harnesses":[{"id":"claude","items":[]}]}"#,
            r#"{"harnesses":[{"id":"claude","items":[{"kind":"skill"}]}]}"#,
        ] {
            let mut state = IntegrationsState::new();
            assert!(state.queue_install(InstallRequest::Default));
            assert_eq!(state.finish_refresh(parse_status_json(raw), &settings), None, "{raw}");
            assert!(matches!(state.status, StatusLoad::Failed(_)), "{raw}");
        }
    }

    #[test]
    fn unknown_naming_allows_setup_but_only_explicit_intents_send_a_flag() {
        let settings = crate::settings::Settings { agents_name_sessions: true, ..Default::default() };
        let raw = r#"{"harnesses":[{"id":"claude","session_naming":"true","items":[
            {"kind":"skill","state":"missing"},{"kind":"hook","state":"current"}
        ]}]}"#;
        let status = parse_status_json(raw).unwrap();
        let claude = &status.harnesses[0];
        assert_eq!(claude.session_naming, SessionNaming::Unknown);
        assert_eq!(claude.detail_line(None), "Skill missing · Hooks current");

        for (intent, flag) in [
            (InstallRequest::Default, None),
            (InstallRequest::SetNaming(false), Some("--session-naming=false")),
            (InstallRequest::SetNaming(true), Some("--session-naming=true")),
        ] {
            let mut state = IntegrationsState::new();
            assert!(state.queue_install(intent));
            let setup = state.finish_refresh(Ok(status.clone()), &settings).unwrap();
            assert!(matches!(state.status, StatusLoad::Ready(_)));
            let args = setup_args(setup.session_naming);
            assert_eq!(&args[3..], flag.as_slice());
        }
    }

    #[test]
    fn uncertain_skill_status_does_not_apply_the_naming_default() {
        let settings = crate::settings::Settings { agents_name_sessions: true, ..Default::default() };
        for (item, naming) in [
            (ItemState::Unknown, SessionNaming::Unreported),
            (ItemState::Unreadable, SessionNaming::Unreported),
            (ItemState::Missing, SessionNaming::Known(false)),
        ] {
            let mut status = status_with_skill(item);
            status.harnesses[0].session_naming = naming;
            let mut state = IntegrationsState::new();
            assert!(state.queue_install(InstallRequest::Default));
            assert_eq!(state.finish_refresh(Ok(status), &settings), Some(SetupRequest { session_naming: None }));
        }
    }
}
