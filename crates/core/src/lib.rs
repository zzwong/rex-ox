//! The Rex client protocol and terminal mirroring, shared by the terminal
//! and desktop clients.

pub mod availability;
pub mod block_actions;
pub mod block_view;
pub mod clipboard;
pub mod control;
pub mod copy_mode;
pub mod copy_motion;
pub mod data;
mod event;
pub mod find;
pub mod focus_direction;
pub mod focus_history;
pub mod fs_transfer;
pub mod hosts;
pub mod input;
pub mod keys;
pub mod open_request;
pub mod pane;
pub mod paste;
pub mod ports;
pub mod probe;
pub mod program;
pub mod program_resume;
pub mod prompt;
pub mod refresh;
pub mod revision;
pub mod server;
pub mod session;
pub mod ssh;
pub mod stream;
pub mod terminal_drop;
pub mod tunnel;
pub mod upload;
pub mod version;
pub mod view;

#[cfg(test)]
#[path = "../../test_support/property.rs"]
mod property;
#[cfg(test)]
mod test_socket;
