//! The build identity both clients print: the package version and the commit
//! the binary came from.
//!
//! The commit comes from each binary's own build script, never from this
//! crate: a commit baked in here would rebuild every crate after it whenever
//! HEAD moves.

/// The `--version` and Copy Version Info text for the calling binary:
/// `0.1.0 (a488720)`, `0.1.0 (a488720, modified)`, or `0.1.0 (unknown)` when
/// the build had no git metadata.
#[macro_export]
macro_rules! build_version {
    () => {
        $crate::version::describe(env!("CARGO_PKG_VERSION"), env!("REX_GIT_COMMIT"), env!("REX_GIT_DIRTY") == "1")
    };
}

/// An empty commit means the build script found no git metadata.
pub fn describe(version: &str, commit: &str, dirty: bool) -> String {
    match (commit.is_empty(), dirty) {
        (true, _) => format!("{version} (unknown)"),
        (false, false) => format!("{version} ({commit})"),
        (false, true) => format!("{version} ({commit}, modified)"),
    }
}

/// Whether the arguments ask for the version. It wins over every other
/// argument, including ones that would be errors, so it is checked before
/// parsing. The value after `-S` is skipped: it is an address, not a flag.
pub fn requested<S: AsRef<str>>(args: &[S]) -> bool {
    let mut args = args.iter().map(AsRef::as_ref);
    while let Some(a) = args.next() {
        match a {
            "-V" | "--version" => return true,
            "-S" | "--server" | "--socket" => {
                args.next();
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_the_commit_and_a_dirty_tree() {
        assert_eq!(describe("0.1.0", "a488720", false), "0.1.0 (a488720)");
        assert_eq!(describe("0.1.0", "a488720", true), "0.1.0 (a488720, modified)");
    }

    #[test]
    fn a_build_without_git_metadata_is_unknown() {
        assert_eq!(describe("0.1.0", "", false), "0.1.0 (unknown)");
        assert_eq!(describe("0.1.0", "", true), "0.1.0 (unknown)");
    }

    #[test]
    fn version_wins_over_other_arguments() {
        assert!(requested(&["--version"]));
        assert!(requested(&["-V"]));
        assert!(requested(&["-S", "sock", "main", "--version"]));
        assert!(requested(&["--bogus", "-V", "a", "b"]));
        assert!(requested(&["ls", "--version"]));
    }

    #[test]
    fn a_server_address_is_not_a_flag() {
        assert!(!requested(&["-S", "--version"]));
        assert!(!requested(&["main"]));
        assert!(!requested::<&str>(&[]));
    }
}
