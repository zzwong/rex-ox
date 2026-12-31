use super::*;
use crate::palette::{Action, Item};

/// The most roots a confirmation or a card names before it counts the rest.
const NAMED: usize = 3;
const NAME_CHARS: usize = 28;

// A plan can't be compared, and needn't be: each offer is made once.
impl PartialEq for Offer {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Offer {
    pub(super) fn direction(&self) -> Direction {
        match self.what {
            What::Upload { .. } => Direction::Upload,
            What::Download { .. } | What::Export(_) => Direction::Download,
        }
    }

    pub(super) fn names(&self) -> &[String] {
        match &self.what {
            What::Upload { names, .. } | What::Download { names, .. } => names,
            What::Export(download) => std::slice::from_ref(download.name()),
        }
    }

    /// The field's line. What moves is listed under it, where there is
    /// room for names.
    fn question(&self) -> String {
        match self.what {
            What::Upload { .. } => format!("Upload to {}?", self.binding.host),
            What::Download { .. } => format!("Download from {}?", self.binding.host),
            What::Export(_) => format!("Download a temporary copy from {}?", self.binding.host),
        }
    }

    /// The lines over the confirmation's rows: what moves and where, then
    /// what it can change there.
    fn detail(&self) -> (Vec<String>, String) {
        let place = self.binding.place(&self.dir);
        match &self.what {
            What::Upload { plan, names } => {
                let c = plan.counts;
                let holds = if c.entries == 1 {
                    size_label(c.size)
                } else {
                    format!("{} files and folders, {}", c.entries, size_label(c.size))
                };
                let skipped = match plan.skipped {
                    0 => String::new(),
                    1 => " 1 link or special file is left out.".to_owned(),
                    n => format!(" {n} links or special files are left out."),
                };
                (
                    vec![listed(names), format!("to {place}")],
                    format!("{holds}.{skipped} Files there with the same names are replaced, and folders are merged."),
                )
            }
            What::Export(download) => {
                let kind = if download.directory() { "Folder and contents" } else { "File" };
                (
                    vec![format!("{kind}: {}", download.name()), format!("from {place}")],
                    "Drag again within two minutes. The private copy expires five minutes after the drag ends or when you quit.".into(),
                )
            }
            What::Download { names, to } => {
                let saved = match names.as_slice() {
                    [_] => format!("Saved in {}.", local_label(to)),
                    _ => format!("Saved in a new “{}” folder in {}.", bundle_name(&self.dir), local_label(to)),
                };
                (vec![listed(names), format!("from {place}")], format!("{saved} Nothing there is replaced."))
            }
        }
    }
}

/// An operation that would leave the workspace owning the transfer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HostChange {
    Switch { server: String, host_name: String, target: session::HostTarget, sidebar_close: Option<(String, String)> },
    ObservedPlace { canonical: String, host_name: String, session: String, tab: Option<String>, cycle: bool },
    Reopen(Opening),
    CloseWindow,
    Quit,
}

impl HostChange {
    fn label(&self) -> &'static str {
        match self {
            Self::Switch { .. } | Self::ObservedPlace { .. } => "Switch Anyway",
            Self::Reopen(_) => "Reopen Anyway",
            Self::CloseWindow => "Close Anyway",
            Self::Quit => "Quit Anyway",
        }
    }
}

/// A step of a transfer that the palette's card shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Page {
    /// Files or folders: the desktop's chooser offers one kind at a time.
    Source {
        binding: Binding,
        dir: String,
    },
    Confirm(Box<Offer>),
    /// A job is running, and the window runs one at a time.
    Running {
        id: u64,
        direction: Direction,
        finishing: bool,
    },
    Leave {
        direction: Direction,
        change: HostChange,
    },
    Chooser {
        flow: u64,
        direction: Direction,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Files,
    Folders,
    Start,
    /// Save the download somewhere other than Downloads.
    OtherFolder,
    /// Stop the running job.
    Stop,
    Leave,
    AbandonChooser,
}

impl Page {
    fn direction(&self) -> Direction {
        match self {
            Self::Source { .. } => Direction::Upload,
            Self::Confirm(offer) => offer.direction(),
            Self::Running { direction, .. } | Self::Leave { direction, .. } | Self::Chooser { direction, .. } => {
                *direction
            }
        }
    }

    pub(crate) fn chip(&self) -> &'static str {
        self.direction().title()
    }

    /// The card's rows and what its field says. A confirmation lists Cancel
    /// first, so Enter alone sends nothing.
    pub(crate) fn rows(&self) -> (Vec<Item>, String) {
        let row = |title: &str, choice| Item::new(title, Action::Transfer(choice));
        let cancel = || Item::new("Cancel", Action::Back);
        match self {
            Self::Source { binding, dir } => (
                vec![row("Choose Files…", Choice::Files), row("Choose Folders…", Choice::Folders)],
                format!("Upload to {}", binding.place(dir)),
            ),
            Self::Confirm(offer) => {
                let rows = match offer.what {
                    What::Upload { .. } => vec![cancel(), row("Upload", Choice::Start)],
                    What::Export(_) => vec![cancel(), row("Download", Choice::Start)],
                    What::Download { .. } => vec![
                        cancel(),
                        row("Download", Choice::Start),
                        row("Choose Another Folder…", Choice::OtherFolder),
                    ],
                };
                (rows, offer.question())
            }
            Self::Running { finishing: true, direction, .. } => (
                vec![Item::new("Keep Waiting", Action::Back)],
                format!("Finishing {} on the server…", direction.noun()),
            ),
            Self::Running { direction, .. } => (
                vec![
                    Item::new("Keep Going", Action::Back),
                    row(&format!("Cancel {}", direction.title()), Choice::Stop),
                ],
                format!("{} {} is running", article(*direction), direction.noun()),
            ),
            Self::Leave { direction, change } => (
                vec![Item::new("Keep Going", Action::Back), row(change.label(), Choice::Leave)],
                format!("{} {} is running", article(*direction), direction.noun()),
            ),
            Self::Chooser { .. } => (
                vec![Item::new("Keep Waiting", Action::Back), row("Abandon Chooser", Choice::AbandonChooser)],
                "Waiting for the desktop file chooser".to_owned(),
            ),
        }
    }

    pub(crate) fn detail(&self) -> Option<(Vec<String>, String)> {
        match self {
            Self::Confirm(offer) => Some(offer.detail()),
            Self::Leave { direction, change } => {
                let note = match change {
                    HostChange::Switch { host_name, .. } | HostChange::ObservedPlace { host_name, .. } => {
                        format!("Switching to {host_name} stops the current {}.", direction.noun())
                    }
                    HostChange::Reopen(_) => format!("Reopening this host stops the current {}.", direction.noun()),
                    HostChange::CloseWindow => format!("Closing this window stops the current {}.", direction.noun()),
                    HostChange::Quit => format!("Quitting stops the current {}.", direction.noun()),
                };
                Some((Vec::new(), note))
            }
            _ => None,
        }
    }

    /// What Enter does on a row of this page, for the card's foot.
    pub(crate) fn enter_label(&self, choice: Choice) -> &'static str {
        match choice {
            Choice::Files | Choice::Folders | Choice::OtherFolder => "Choose",
            Choice::Start => self.direction().title(),
            Choice::Stop => "Stop",
            Choice::Leave => match self {
                Self::Leave { change, .. } => change.label(),
                _ => "Continue",
            },
            Choice::AbandonChooser => "Abandon",
        }
    }
}

fn article(direction: Direction) -> &'static str {
    match direction {
        Direction::Upload => "An",
        Direction::Download | Direction::Drop => "A",
    }
}

/// A name as a label: nothing that could reorder or hide the text around
/// it, and no longer than a line has room for.
fn shown_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { '_' } else { c })
        .collect();
    let count = clean.chars().count();
    if count <= NAME_CHARS {
        return clean;
    }
    let half = (NAME_CHARS - 1) / 2;
    let front: String = clean.chars().take(half).collect();
    let back: String = clean.chars().skip(count - half).collect();
    format!("{front}…{back}")
}

/// The roots by name, the first few of many, with how many there are.
fn listed(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(NAMED).map(|n| shown_name(n)).collect();
    let count = names.len();
    match (shown.as_slice(), count - shown.len()) {
        ([one], 0) => one.clone(),
        ([first @ .., last], 0) => format!("{count} items: {} and {last}", first.join(", ")),
        (shown, more) => format!("{count} items: {} and {more} more", shown.join(", ")),
    }
}

/// One root by name, several by count.
pub(super) fn counted(names: &[String]) -> String {
    match names {
        [one] => shown_name(one),
        many => format!("{} items", many.len()),
    }
}

/// The caps are binary, so sizes are shown in the same units.
pub(super) fn size_label(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    match bytes {
        1 => "1 byte".to_owned(),
        b if b < 1024 => format!("{b} bytes"),
        b if b < 1024 * 1024 => format!("{:.1} KiB", b as f64 / KIB),
        b if b % (1024 * 1024) == 0 => format!("{} MiB", b >> 20),
        b => format!("{:.1} MiB", b as f64 / (KIB * KIB)),
    }
}

/// A local path with this account's home written as `~`.
pub(super) fn local_label(path: &Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    dirs::abbreviate(&path.to_string_lossy(), &home)
}

/// The folder several downloaded roots go into: named for the directory
/// they came from.
pub(super) fn bundle_name(dir: &str) -> String {
    let name = dirs::base_name(dir);
    if fs_transfer::local::check_folder_name(name).is_ok() && !name.chars().any(char::is_control) {
        name.to_owned()
    } else {
        "Rex Download".to_owned()
    }
}

#[cfg(test)]
mod tests;
