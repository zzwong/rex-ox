/// Internal to `rex-core` and `rex-gui`. The key names the artwork; only
/// `names` lists aliases. Core ignores the GUI's hue and badge expressions.
#[doc(hidden)]
#[macro_export]
macro_rules! for_each_program {
    ($callback:ident) => {
        $callback! {
            Aider => { key: "aider", name: "Aider", names: ["aider", "aider-chat"],
                       agent: true, hue: None, badge: None },
            Amp => { key: "amp", name: "Amp", names: ["amp"],
                     agent: true, hue: None, badge: None },
            Antigravity => { key: "antigravity", name: "Antigravity",
                             names: ["agy", "antigravity", "antigravity-cli", "google-antigravity", "google antigravity"],
                             agent: true, hue: Some(0x3186ff), badge: Some((0x3186ff, 0xffffff)) },
            ClaudeCode => { key: "claude-code", name: "Claude Code", names: ["claude", "claude-code"],
                            agent: true, hue: Some(0xd97757), badge: Some((0xd97757, 0xffffff)) },
            Codex => { key: "codex", name: "Codex", names: ["codex"],
                       agent: true, hue: None, badge: Some((0xf5f5f5, 0x000000)) },
            Copilot => { key: "copilot", name: "GitHub Copilot CLI", names: ["copilot"],
                         agent: true, hue: None, badge: None },
            CursorAgent => { key: "cursor-agent", name: "Cursor Agent", names: ["cursor-agent"],
                             agent: true, hue: None, badge: None },
            GeminiCli => { key: "gemini-cli", name: "Gemini CLI", names: ["gemini", "gemini-cli"],
                           agent: true, hue: Some(0x8e75b2), badge: None },
            Herdr => { key: "herdr", name: "herdr",
                       names: ["herdr", "herdr-linux-x86_64", "herdr-linux-aarch64", "herdr-macos-x86_64", "herdr-macos-aarch64"],
                       agent: true, hue: None, badge: None },
            OpenCode => { key: "opencode", name: "OpenCode", names: ["opencode", "opencode-ai"],
                          agent: true, hue: None, badge: Some((0x3a3a3a, 0xffffff)) },
            Pi => { key: "pi", name: "Pi", names: ["pi", "pi-coding-agent"],
                    agent: true, hue: None, badge: Some((0xefebe7, 0x000000)) },
            QwenCode => { key: "qwen-code", name: "Qwen Code", names: ["qwen", "qwen-code"],
                          agent: true, hue: Some(0x6950ef), badge: None },
        }
    };
}
