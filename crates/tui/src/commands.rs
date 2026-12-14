//! Local prefix bindings shared by dispatch, status hints and the command menu.

use std::{
    collections::HashMap,
    env, fmt,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

use anyhow::{Context, Result, bail, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rex_core::focus_history::Direction as HistoryDirection;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};

use crate::layout::ResizeDirection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Detach,
    Sessions,
    Hosts,
    Activity,
    Listeners,
    ScriptQuestion,
    Upload,
    Download,
    TransferStatus,
    ReviewLink,
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,
    NextPane,
    Navigate(HistoryDirection),
    ResizePane(ResizeDirection),
    NextWindow,
    PreviousWindow,
    Window(usize),
    NewWindow,
    NewFloat,
    FocusFloat,
    AdjustFloat,
    SwapPanes,
    MovePane,
    BalanceSplits,
    NameWindow,
    NameSession,
    SplitRight,
    SplitDown,
    Zoom,
    ClosePane,
    CloseWindow,
    CloseSession,
    UndoClose,
    CopyMode,
    ProgramResume,
    Help,
    SendPrefix,
}

pub struct Spec {
    pub command: Command,
    pub id: &'static str,
    pub title: &'static str,
    defaults: &'static [&'static str],
}

impl Spec {
    const fn new(command: Command, id: &'static str, title: &'static str, defaults: &'static [&'static str]) -> Self {
        Self { command, id, title, defaults }
    }
}

pub const REGISTRY: &[Spec] = {
    use Command::*;
    &[
        Spec::new(Sessions, "sessions", "Switch session", &["s"]),
        Spec::new(Hosts, "hosts", "Switch host", &["g"]),
        Spec::new(Activity, "activity", "Find program activity", &["a"]),
        Spec::new(Listeners, "listeners", "Inspect TCP listeners", &["f"]),
        Spec::new(ScriptQuestion, "script-question", "Open script question", &["i"]),
        Spec::new(Upload, "upload", "Upload files", &["u"]),
        Spec::new(Download, "download", "Download files", &["D"]),
        Spec::new(TransferStatus, "transfer-status", "Show transfer status", &["t"]),
        Spec::new(ReviewLink, "review-link", "Review open request", &["b"]),
        Spec::new(FocusLeft, "focus-left", "Focus pane left", &["left", "h"]),
        Spec::new(FocusDown, "focus-down", "Focus pane down", &["down", "j"]),
        Spec::new(FocusUp, "focus-up", "Focus pane up", &["up", "k"]),
        Spec::new(FocusRight, "focus-right", "Focus pane right", &["right", "l"]),
        Spec::new(NextPane, "next-pane", "Next pane", &["o"]),
        Spec::new(Navigate(HistoryDirection::Back), "history-back", "Go back in pane history", &["<"]),
        Spec::new(Navigate(HistoryDirection::Forward), "history-forward", "Go forward in pane history", &[">"]),
        Spec::new(ResizePane(ResizeDirection::Left), "resize-left", "Resize pane left", &["H", "shift+left"]),
        Spec::new(ResizePane(ResizeDirection::Down), "resize-down", "Resize pane down", &["J", "shift+down"]),
        Spec::new(ResizePane(ResizeDirection::Up), "resize-up", "Resize pane up", &["K", "shift+up"]),
        Spec::new(ResizePane(ResizeDirection::Right), "resize-right", "Resize pane right", &["L", "shift+right"]),
        Spec::new(NextWindow, "next-window", "Next window", &["n"]),
        Spec::new(PreviousWindow, "previous-window", "Previous window", &["p"]),
        Spec::new(Window(0), "window-1", "Go to window 1", &["1"]),
        Spec::new(Window(1), "window-2", "Go to window 2", &["2"]),
        Spec::new(Window(2), "window-3", "Go to window 3", &["3"]),
        Spec::new(Window(3), "window-4", "Go to window 4", &["4"]),
        Spec::new(Window(4), "window-5", "Go to window 5", &["5"]),
        Spec::new(Window(5), "window-6", "Go to window 6", &["6"]),
        Spec::new(Window(6), "window-7", "Go to window 7", &["7"]),
        Spec::new(Window(7), "window-8", "Go to window 8", &["8"]),
        Spec::new(Window(8), "window-9", "Go to window 9", &["9"]),
        Spec::new(NewWindow, "new-window", "New window", &["c"]),
        Spec::new(NewFloat, "new-float", "Open floating shell", &["F"]),
        Spec::new(FocusFloat, "focus-float", "Focus and raise a float", &["O"]),
        Spec::new(AdjustFloat, "adjust-float", "Move or resize a float", &["m"]),
        Spec::new(SwapPanes, "swap-panes", "Swap panes", &["w"]),
        Spec::new(MovePane, "move-pane", "Move tiled pane", &["M"]),
        Spec::new(BalanceSplits, "balance-splits", "Balance tiled splits", &["B"]),
        Spec::new(NameWindow, "name-window", "Name window", &[","]),
        Spec::new(NameSession, "name-session", "Name session", &["$"]),
        Spec::new(SplitRight, "split-right", "Split right", &["|", "%"]),
        Spec::new(SplitDown, "split-down", "Split down", &["-", "\""]),
        Spec::new(Zoom, "zoom", "Toggle pane zoom", &["z"]),
        Spec::new(ClosePane, "close-pane", "Close pane", &["x"]),
        Spec::new(CloseWindow, "close-window", "Close window", &["X"]),
        Spec::new(CloseSession, "close-session", "Close session", &["S"]),
        Spec::new(UndoClose, "undo-close", "Undo close", &["U"]),
        Spec::new(CopyMode, "copy-mode", "Enter copy mode", &["["]),
        Spec::new(ProgramResume, "program-resume", "Inspect Program Resume", &["r"]),
        Spec::new(Detach, "detach", "Detach", &["q", "d"]),
        Spec::new(Help, "help", "Show command help", &["?"]),
        Spec::new(SendPrefix, "send-prefix", "Send prefix to pane", &[]),
    ]
};

#[derive(Clone, Copy)]
struct Prefix(char);

impl Prefix {
    fn parse(chord: &str) -> Result<Self> {
        if let Some(key) = chord.strip_prefix("ctrl+")
            && let [c @ (b'a'..=b'g' | b'k'..=b'l' | b'n'..=b'z' | b'\\' | b']')] = key.as_bytes()
        {
            return Ok(Self(char::from(*c)));
        }
        bail!("Unsupported prefix {chord:?}. Use ctrl+a through ctrl+z (except h, i, j, m), ctrl+\\ or ctrl+].")
    }

    fn event(self) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(self.0), KeyModifiers::CONTROL)
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    confirm_multiline_paste: bool,
    prefix: String,
    #[serde(deserialize_with = "binding_overrides")]
    bindings: Vec<(String, Vec<String>)>,
}

impl Default for Config {
    fn default() -> Self {
        Self { prefix: "ctrl+]".into(), bindings: Vec::new(), confirm_multiline_paste: true }
    }
}

fn binding_overrides<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, Vec<String>)>, D::Error> {
    struct Overrides;

    impl<'de> Visitor<'de> for Overrides {
        type Value = Vec<(String, Vec<String>)>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object mapping local command IDs to key lists")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            // Keep repeated IDs so validation can report them instead of accepting the last value.
            let mut overrides = Vec::new();
            while let Some(entry) = map.next_entry()? {
                overrides.push(entry);
            }
            Ok(overrides)
        }
    }

    deserializer.deserialize_map(Overrides)
}

#[derive(Clone)]
pub struct Bindings {
    pub confirm_multiline_paste: bool,
    prefix: Prefix,
    keys: Vec<Vec<BindingKey>>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self::from_config(Config::default()).expect("valid built-in bindings")
    }
}

impl Bindings {
    pub fn load() -> Result<Self> {
        let Some(path) = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                env::var_os("HOME").map(PathBuf::from).filter(|path| path.is_absolute()).map(|p| p.join(".config"))
            })
            .map(|root| root.join("rex-tui/keys.json"))
        else {
            return Ok(Self::default());
        };
        (|| {
            const MAX_BYTES: u64 = 64 * 1024;
            let file = match OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path) {
                Ok(file) => file,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
                Err(err) => return Err(err.into()),
            };
            ensure!(file.metadata()?.is_file(), "Expected a regular file");
            let mut bytes = Vec::new();
            file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 <= MAX_BYTES, "Configuration is larger than 64 KiB");
            Self::parse(&bytes)
        })()
        .with_context(|| format!("Local key bindings in {}", path.display()))
    }

    #[cfg(test)]
    pub(crate) fn parse_fixture(bytes: &[u8]) -> Result<Self> {
        Self::parse(bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        // Require an object even though serde can also decode a struct from a sequence.
        ensure!(bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{'), "Expected a JSON object");
        Self::from_config(serde_json::from_slice(bytes).context("Invalid key configuration")?)
    }

    fn from_config(config: Config) -> Result<Self> {
        let prefix = Prefix::parse(&config.prefix)?;
        let mut overrides = vec![None; REGISTRY.len()];
        for (command, keys) in config.bindings {
            let index = REGISTRY
                .iter()
                .position(|spec| spec.id == command)
                .with_context(|| format!("Unknown local command {command:?}"))?;
            ensure!(REGISTRY[index].command != Command::SendPrefix, "send-prefix always uses the prefix twice");
            ensure!(overrides[index].is_none(), "Duplicate override for {command}");
            ensure!(!keys.is_empty(), "Expected at least one key for {command}");
            overrides[index] = Some(
                keys.iter()
                    .map(|key| parse_key(key))
                    .collect::<Result<Vec<_>>>()
                    .with_context(|| format!("Binding for {command}"))?,
            );
        }
        let mut owners = HashMap::new();
        let mut keys = Vec::with_capacity(REGISTRY.len());
        for (spec, keys_override) in REGISTRY.iter().zip(overrides) {
            let row = match keys_override {
                Some(row) => row,
                None => spec.defaults.iter().map(|key| parse_key(key)).collect::<Result<_>>()?,
            };
            for &key in &row {
                if let Some(owner) = owners.insert(key, spec.id) {
                    bail!("Key {:?} already belongs to {owner} (binding for {})", key.to_string(), spec.id);
                }
            }
            keys.push(row);
        }
        Ok(Self { prefix, keys, confirm_multiline_paste: config.confirm_multiline_paste })
    }

    pub fn is_prefix(&self, key: KeyEvent) -> bool {
        key.code == self.prefix.event().code && key.modifiers == KeyModifiers::CONTROL
    }

    pub fn prefix_event(&self) -> KeyEvent {
        self.prefix.event()
    }

    pub fn prefix_label(&self) -> String {
        format!("^{}", self.prefix.0)
    }

    pub fn lookup(&self, key: KeyEvent) -> Option<Command> {
        if self.is_prefix(key) {
            return Some(Command::SendPrefix);
        }
        // A legacy terminal reports only the typed character. Kitty can
        // include Shift even on digits, depending on the keyboard layout.
        let key = match (key.code, key.modifiers) {
            (code, KeyModifiers::NONE) => BindingKey(code, KeyModifiers::NONE),
            // Some Kitty reports use the lowercase letter with Shift for tiled resize.
            (KeyCode::Char(c @ ('h' | 'j' | 'k' | 'l')), KeyModifiers::SHIFT) => {
                BindingKey(KeyCode::Char(c.to_ascii_uppercase()), KeyModifiers::NONE)
            }
            (KeyCode::Char(c), KeyModifiers::SHIFT) if c.is_ascii_graphic() => {
                BindingKey(KeyCode::Char(c), KeyModifiers::NONE)
            }
            (code @ (KeyCode::Left | KeyCode::Down | KeyCode::Up | KeyCode::Right), KeyModifiers::SHIFT) => {
                BindingKey(code, KeyModifiers::SHIFT)
            }
            _ => return None,
        };
        self.keys.iter().position(|row| row.contains(&key)).map(|index| REGISTRY[index].command)
    }

    pub fn shortcut(&self, command: Command) -> String {
        format!("{} {}", self.prefix_label(), self.primary_label(command))
    }

    pub fn primary_label(&self, command: Command) -> String {
        self.keys_for(command).first().map_or_else(|| self.prefix_label(), ToString::to_string)
    }

    pub fn labels(&self, command: Command) -> String {
        if command == Command::SendPrefix {
            self.prefix_label()
        } else {
            self.keys_for(command).iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
        }
    }

    fn keys_for(&self, command: Command) -> &[BindingKey] {
        let index = REGISTRY.iter().position(|spec| spec.command == command).expect("registered command");
        &self.keys[index]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BindingKey(KeyCode, KeyModifiers);

impl fmt::Display for BindingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.1 == KeyModifiers::SHIFT {
            f.write_str("Shift+")?;
        }
        self.0.fmt(f)
    }
}

fn parse_key(key: &str) -> Result<BindingKey> {
    let (name, modifiers) =
        key.strip_prefix("shift+").map_or((key, KeyModifiers::NONE), |name| (name, KeyModifiers::SHIFT));
    let code = match name {
        "left" => KeyCode::Left,
        "down" => KeyCode::Down,
        "up" => KeyCode::Up,
        "right" => KeyCode::Right,
        _ => match name.as_bytes() {
            [c] if c.is_ascii_graphic() && modifiers.is_empty() => KeyCode::Char(char::from(*c)),
            _ => bail!(
                "Unsupported key {key:?}. Use one printable ASCII character or an arrow key with optional shift+."
            ),
        },
    };
    Ok(BindingKey(code, modifiers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyModifiers as Mods;

    #[test]
    fn registry_defaults_round_trip_and_preserve_shifted_keys() {
        let bindings = Bindings::default();
        for spec in REGISTRY {
            for key in spec.defaults {
                let BindingKey(code, mods) = parse_key(key).unwrap();
                assert_eq!(bindings.lookup(KeyEvent::new(code, mods)), Some(spec.command), "{key}");
            }
        }
        assert!(bindings.is_prefix(KeyEvent::new(KeyCode::Char(']'), Mods::CONTROL)));
        assert_eq!(bindings.lookup(bindings.prefix_event()), Some(Command::SendPrefix));
        assert_eq!(bindings.lookup(KeyEvent::new(KeyCode::Char('D'), Mods::SHIFT)), Some(Command::Download));
        assert_eq!(bindings.lookup(KeyEvent::new(KeyCode::Char('?'), Mods::SHIFT)), Some(Command::Help));
        assert_eq!(
            bindings.lookup(KeyEvent::new(KeyCode::Char('h'), Mods::SHIFT)),
            Some(Command::ResizePane(ResizeDirection::Left))
        );
        assert_eq!(bindings.lookup(KeyEvent::new(KeyCode::Char('1'), Mods::SHIFT)), Some(Command::Window(0)));
        assert_eq!(bindings.lookup(KeyEvent::new(KeyCode::Char('c'), Mods::CONTROL)), None);
        assert_eq!(bindings.lookup(KeyEvent::new(KeyCode::Char(']'), Mods::CONTROL | Mods::ALT)), None);
    }

    #[test]
    fn overrides_replace_aliases_and_can_swap_keys() {
        let bindings = Bindings::parse(
            br#"{"prefix":"ctrl+a","bindings":{
            "detach":["s"],
            "sessions":["d","A"]
        }}"#,
        )
        .unwrap();
        let lookup = |c| bindings.lookup(KeyEvent::new(KeyCode::Char(c), Mods::NONE));
        assert_eq!(lookup('s'), Some(Command::Detach));
        assert_eq!(lookup('d'), Some(Command::Sessions));
        assert_eq!(lookup('q'), None);
        assert!(!bindings.is_prefix(Bindings::default().prefix_event()));
        assert_eq!(bindings.prefix_event(), KeyEvent::new(KeyCode::Char('a'), Mods::CONTROL));
        assert_eq!(bindings.lookup(bindings.prefix_event()), Some(Command::SendPrefix));
        assert_eq!(bindings.shortcut(Command::Sessions), "^a d");
        assert_eq!(bindings.labels(Command::Sessions), "d, A");
    }

    #[test]
    fn rejects_malformed_ambiguous_and_conflicting_configuration() {
        for (json, reason) in [
            (r#"[]"#, "Expected a JSON object"),
            (r#"{"prefix": "#, "Invalid key configuration"),
            (r#"{"prefix":"ctrl+a","prefix":"ctrl+b"}"#, "duplicate field"),
            (r#"{"bind":[]}"#, "unknown field"),
            (r#"{"prefix":null}"#, "invalid type"),
            (r#"{"prefix":"ctrl+i"}"#, "Unsupported prefix"),
            (r#"{"prefix":"ctrl+shift+a"}"#, "Unsupported"),
            (r#"{"bindings":{"missing":["/"]}}"#, "Unknown local command"),
            (r#"{"bindings":{"help":[]}}"#, "at least one key"),
            (r#"{"bindings":{"help":["ctrl+a"]}}"#, "Unsupported key"),
            (r#"{"bindings":{"help":["s"]}}"#, "already belongs to sessions"),
            (r#"{"bindings":{"help":["shift+up"]}}"#, "already belongs to resize-up"),
            (r#"{"bindings":{"help":["/","/"]}}"#, "already belongs to help"),
            (r#"{"bindings":{"help":["/"],"help":["?"]}}"#, "Duplicate override"),
            (r#"{"bindings":[["help",["/"]]]}"#, "an object mapping local command IDs"),
            (r#"{"bindings":{"send-prefix":["/"]}}"#, "always uses the prefix twice"),
        ] {
            let error = Bindings::parse(json.as_bytes()).err().expect(json);
            assert!(format!("{error:#}").contains(reason), "{json}: {error:#}");
        }
    }
}
