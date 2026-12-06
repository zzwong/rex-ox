//! Read-only status for the running installation. No release requests or writes.

mod install;

pub(crate) use install::{Status, inspect};
