//! Shell glyphs backed only by the current foreground process chain.

use std::path::{Component, Path};

use rex_core::program::Process;

use crate::icons::IconName;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellRole {
    Manual,
    Sleep,
    Top,
    Log,
    Inhibit,
    Container,
    Download,
}

impl ShellRole {
    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Manual => IconName::BookOpen,
            Self::Sleep => IconName::Hourglass,
            Self::Top => IconName::Activity,
            Self::Log => IconName::ScrollText,
            Self::Inhibit => IconName::Coffee,
            Self::Container => IconName::Container,
            Self::Download => IconName::Download,
        }
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn executable(process: &Process) -> &str {
    // A structured invocation takes precedence over less precise process titles.
    process.invoked_path.as_deref().unwrap_or_else(|| {
        let title = process.argv0.as_deref().unwrap_or(&process.name);
        if title.contains(char::is_whitespace) { "" } else { title }
    })
}

fn linux_toolbox(path: &str) -> bool {
    let mut parts = Path::new(path).components();
    // Android ships a different toolbox, and the bare name does not distinguish them.
    parts.next() == Some(Component::RootDir)
        && !matches!(
            parts.next(),
            Some(Component::Normal(dir))
                if ["system", "system_ext", "vendor", "apex", "product", "odm", "data"].iter().any(|p| dir == *p)
        )
        && !parts
            .any(|part| part == Component::ParentDir || matches!(part, Component::Normal(dir) if dir == "com.termux"))
}

fn process_role(process: &Process) -> Option<ShellRole> {
    use ShellRole::*;

    let path = executable(process);
    if let Some(script) = process.script.as_deref() {
        let shell = crate::activity::shell_name;
        // An invocation can name the launcher rather than its interpreter.
        let shell_carrier = shell(basename(path))
            || (path == script
                && (shell(basename(&process.name))
                    || process
                        .argv0
                        .as_deref()
                        .is_some_and(|arg| !arg.contains(char::is_whitespace) && shell(basename(arg)))));
        if !shell_carrier {
            return None;
        }
        return match basename(script) {
            "distrobox" => Some(Container),
            "toolbox" if linux_toolbox(script) => Some(Container),
            _ => None,
        };
    }
    match basename(path) {
        "man" | "info" => Some(Manual),
        "sleep" => Some(Sleep),
        "top" => Some(Top),
        "journalctl" | "dmesg" => Some(Log),
        "systemd-inhibit" => Some(Inhibit),
        "distrobox" => Some(Container),
        "toolbox" if (process.invoked_path.is_some() || process.argv0.is_some()) && linux_toolbox(path) => {
            Some(Container)
        }
        "wget" => Some(Download),
        _ => None,
    }
}

/// Call only when no Program matched. A foreground pager owns its own slot.
pub(crate) fn identify(front: &[Process]) -> Option<ShellRole> {
    let foreground = front.first()?;
    let is_pager = |path: &str| matches!(basename(path), "less" | "more" | "pager");
    // A pager can be invoked through an alternatives symlink.
    if is_pager(executable(foreground))
        || is_pager(&foreground.name)
        || foreground.argv0.as_deref().is_some_and(|arg| !arg.contains(char::is_whitespace) && is_pager(arg))
    {
        return None;
    }
    front.iter().find_map(process_role)
}

#[cfg(test)]
mod tests {
    use super::{ShellRole::*, *};

    fn process(name: &str, argv0: Option<&str>, invoked_path: Option<&str>, script: Option<&str>) -> Process {
        Process {
            name: name.into(),
            argv0: argv0.map(str::to_owned),
            invoked_path: invoked_path.map(str::to_owned),
            script: script.map(str::to_owned),
            ..Process::default()
        }
    }

    #[test]
    fn names_match_the_exact_linux_command_table() {
        for (name, role, icon) in [
            ("man", Manual, IconName::BookOpen),
            ("info", Manual, IconName::BookOpen),
            ("sleep", Sleep, IconName::Hourglass),
            ("top", Top, IconName::Activity),
            ("journalctl", Log, IconName::ScrollText),
            ("dmesg", Log, IconName::ScrollText),
            ("systemd-inhibit", Inhibit, IconName::Coffee),
            ("distrobox", Container, IconName::Container),
            ("wget", Download, IconName::Download),
        ] {
            assert_eq!(identify(&[process(name, None, None, None)]), Some(role), "{name}");
            assert_eq!(role.icon(), icon);
        }
        for name in [
            "caffeinate",
            "toolbox",
            "jetbrains-toolbox",
            "less",
            "more",
            "sleep.sh",
            "TOP",
            "top-2",
            "atop",
            "htop",
            "btop",
            "curl",
            "wget2",
            "aria2c",
            "download",
            "usleep",
            "log",
            "tail",
        ] {
            assert_eq!(identify(&[process(name, None, None, None)]), None, "{name}");
        }
    }

    #[test]
    fn structured_invocation_wins_and_arguments_and_arbitrary_scripts_are_not_evidence() {
        let p = process("other", Some("/usr/bin/top"), None, None);
        assert_eq!(identify(&[p]), Some(Top));
        let p = process("other", Some("sh"), Some("/opt/Lab Tools/bin/sleep"), None);
        assert_eq!(identify(&[p]), Some(Sleep));
        for p in [
            process("top", Some("top"), Some("/usr/bin/other"), None),
            process("top", Some("/usr/bin/other"), None, None),
            process("sh", Some("sh -c top"), None, None),
            process("sh", Some("sh -c /usr/bin/top"), None, None),
            process("npm", Some("npm exec man"), None, None),
            process("sh", Some("sh"), None, Some("/opt/lab/sleep.sh")),
            process("sh", Some("sh"), None, Some("/opt/lab/sleep")),
            process("sh", Some("/opt/lab/sleep"), None, Some("/opt/lab/sleep")),
            process("other", None, None, Some("/usr/bin/distrobox")),
            process("sh", None, Some("/usr/bin/other"), Some("/usr/bin/distrobox")),
        ] {
            assert_eq!(identify(std::slice::from_ref(&p)), None, "{p:?}");
        }
        for invoked in [None, Some("/usr/bin/bash"), Some("/usr/bin/distrobox")] {
            assert_eq!(identify(&[process("sh", None, invoked, Some("/usr/bin/distrobox"))]), Some(Container));
        }
        let script = Some("/usr/bin/distrobox");
        assert_eq!(identify(&[process("distrobox", Some("/bin/sh"), script, script)]), Some(Container));
    }

    #[test]
    fn toolbox_requires_an_absolute_non_android_invocation() {
        for p in [
            process("toolbox", None, Some("/usr/bin/toolbox"), None),
            process("toolbox", Some("/usr/bin/toolbox"), None, None),
            process("bash", None, None, Some("/usr/bin/toolbox")),
        ] {
            assert_eq!(identify(&[p]), Some(Container));
        }
        for path in [
            "toolbox",
            "./toolbox",
            "/system/bin/toolbox",
            "//vendor/bin/toolbox",
            "/apex/example.invalid/bin/toolbox",
            "/data/data/com.termux/files/usr/bin/toolbox",
            "/data/user/0/com.termux/files/usr/bin/toolbox",
            "/usr/../system/bin/toolbox",
        ] {
            for p in [
                process("toolbox", None, Some(path), None),
                process("toolbox", Some(path), None, None),
                process("sh", None, None, Some(path)),
            ] {
                assert_eq!(identify(&[p]), None, "{path}");
            }
        }
        assert_eq!(identify(&[process("/usr/bin/toolbox", None, None, None)]), None);
    }

    #[test]
    fn foreground_pagers_do_not_inherit_a_role_but_other_children_can() {
        for (cmd, role) in [("man", Manual), ("journalctl", Log)] {
            let cmd = process(cmd, None, None, None);
            assert_eq!(identify(std::slice::from_ref(&cmd)), Some(role));
            for pager in ["less", "more", "pager", "/usr/bin/pager"] {
                assert_eq!(identify(&[process(pager, None, None, None), cmd.clone()]), None);
                assert_eq!(identify(&[process(pager, None, Some("/usr/bin/pager"), None), cmd.clone()]), None);
            }
            assert_eq!(identify(&[process("unknown", None, None, None), cmd]), Some(role));
        }
        assert_eq!(identify(&[]), None);
    }
}
