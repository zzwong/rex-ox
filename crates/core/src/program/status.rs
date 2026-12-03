//! The state and progress Rex reports for a terminal program.

use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum State {
    #[default]
    Idle,
    Done,
    Working,
    Error,
    Blocked,
}

impl State {
    pub fn heading(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Blocked => "Blocked",
            Self::Done => "Done",
            Self::Error => "Error",
            Self::Idle => "Idle",
        }
    }

    pub fn is_outcome(self) -> bool {
        matches!(self, Self::Done | Self::Error)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub progress: Option<u8>,
}

impl Status {
    pub fn parse(record: &Value) -> Self {
        let state = match record["state"].as_str() {
            Some("done") => State::Done,
            Some("working") => State::Working,
            Some("error") => State::Error,
            Some("blocked") => State::Blocked,
            _ => State::Idle,
        };
        Self { state, progress: record["progress"].as_u64().map(|p| p.min(100) as u8) }
    }
}

/// The most urgent report wins, with the lowest reported percentage in that state.
pub fn strongest(reports: impl IntoIterator<Item = Status>) -> Status {
    let mut top = reports.into_iter().fold(Status::default(), |top, report| match report.state.cmp(&top.state) {
        std::cmp::Ordering::Greater => report,
        std::cmp::Ordering::Equal => Status { progress: top.progress.into_iter().chain(report.progress).min(), ..top },
        std::cmp::Ordering::Less => top,
    });
    top.progress = top.progress.map(|p| p.min(100));
    top
}
