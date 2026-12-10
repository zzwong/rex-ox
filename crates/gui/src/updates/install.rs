//! How the running copy was installed, and what About Rex Ox says about it.

mod notice_method;

use std::path::Path;

pub(crate) use notice_method::{Manager, RunningCopy, Tarball};

pub(super) const SYSTEM_UPDATER: &str = "Update Rex Ox with your system updater or package manager.";
pub(super) const UPDATE_COMMAND: &str = "curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --update";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoticeMethod {
    /// A copy that About Rex Ox can update.
    InApp,
    InstallerCommand,
    OriginalMethod,
    /// A package from the Rex Ox APT or DNF repository. `command` says whether
    /// the installer's update command also applies to it.
    SystemUpdater {
        command: bool,
    },
}

pub(super) fn version(value: &str) -> Option<[u64; 3]> {
    let parts = value.split('.').map(|part| {
        (!part.is_empty() && (part.len() == 1 || !part.starts_with('0')) && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    });
    let mut parts = parts;
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// The terminal command that runs the current installer with `flag` on
/// `tarball`'s own roots.
pub(super) fn installer_command(tarball: &Tarball, flag: &str) -> String {
    let quote = |path: &Path| {
        shlex::try_quote(&path.to_string_lossy()).map_or_else(|_| "''".into(), |quoted| quoted.into_owned())
    };
    format!(
        "curl -fsSL https://zzwong.github.io/rex-ox/install.sh | REX_OX_BIN={} XDG_DATA_HOME={} sh -s -- {flag}",
        quote(&tarball.bin),
        quote(&tarball.data)
    )
}

impl RunningCopy {
    pub(crate) fn tarball(&self) -> Option<&Tarball> {
        match self {
            Self::SelectedTarball(tarball) | Self::EarlierTarball(tarball) => Some(tarball),
            _ => None,
        }
    }

    /// About Rex Ox can check for, install and roll back releases of this copy.
    pub(crate) fn can_install(&self) -> bool {
        matches!(self, Self::SelectedTarball(_))
    }

    /// The install selects another release than the one this client runs.
    pub(crate) fn needs_restart(&self) -> bool {
        matches!(self, Self::EarlierTarball(_))
    }

    /// Whether **Use previous version** has a release to switch back to.
    pub(crate) fn can_roll_back(&self) -> bool {
        self.tarball().is_some_and(|tarball| tarball.previous)
    }

    pub(crate) fn install_method(&self) -> &'static str {
        match self {
            Self::SelectedTarball(_) | Self::EarlierTarball(_) => "Linux tarball",
            Self::SystemPackage { manager: Some(Manager::Apt), repository: true, .. } => {
                "Debian package from the Rex Ox repository"
            }
            Self::SystemPackage { manager: Some(Manager::Dnf), repository: true, .. } => {
                "RPM package from the Rex Ox repository"
            }
            Self::SystemPackage { manager: Some(Manager::Apt), .. } => "Debian package",
            Self::SystemPackage { manager: Some(Manager::Dnf), .. } => "RPM package",
            Self::SystemPackage { manager: None, .. } => "System package",
            Self::LegacyTarball { .. } => "Exact-tag Linux tarball",
            Self::Source => "Source build",
            Self::Nix => "Nix",
            Self::Flatpak => "Flatpak",
            Self::Other => "Unknown",
        }
    }

    /// The advice under **How to update**. Empty where the window's own
    /// buttons are the next step.
    pub(crate) fn guidance(&self) -> &'static str {
        match self {
            Self::SelectedTarball(_) | Self::EarlierTarball(_) => "",
            Self::SystemPackage { repository: false, installer: true, .. } | Self::LegacyTarball { .. }
                if self.update_command().is_some() =>
            {
                "Close Rex Ox, then run the update command in a terminal."
            }
            Self::SystemPackage { .. } => SYSTEM_UPDATER,
            Self::Source => {
                "You built this copy from source. To update it, run scripts/install-local.sh from newer source code with the same install locations."
            }
            Self::Nix => "You installed this copy with Nix. Update it the same way you installed it.",
            Self::Flatpak => "You installed this copy with Flatpak. Use Flatpak to update it.",
            Self::LegacyTarball { .. } | Self::Other => "Update Rex Ox the same way you installed it.",
        }
    }

    /// The installer command About shows for a copy it can't update itself.
    pub(crate) fn update_command(&self) -> Option<&'static str> {
        matches!(self.notice_method(), Some(NoticeMethod::InstallerCommand)).then_some(UPDATE_COMMAND)
    }
}
