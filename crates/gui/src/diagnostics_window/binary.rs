//! Reads what the Rex Binary page shows: the app's own executable and the
//! `rex` CLI on PATH, with each one's version, commit and SHA-256. Every file
//! read and hash runs on the background executor, since a release binary is
//! tens of megabytes.

use std::{
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BinaryInfo {
    pub kind: &'static str,
    pub path: String,
    pub version: String,
    pub commit: String,
    pub sha256: String,
}

impl BinaryInfo {
    fn unknown(kind: &'static str) -> Self {
        Self {
            kind,
            path: NOT_ON_PATH.to_owned(),
            version: "Not found".to_owned(),
            commit: String::new(),
            sha256: String::new(),
        }
    }
}

pub const NOT_ON_PATH: &str = "Not on PATH";

/// Both binaries, app first. A CLI that isn't on PATH still gets a row, so
/// the page says it looked rather than quietly leaving it out.
pub fn read_all() -> Vec<BinaryInfo> {
    vec![read_app(), read_cli()]
}

pub fn read_app() -> BinaryInfo {
    let path = std::env::current_exe().ok();
    let described = rex_core::build_version!();
    let (version, commit) = split_build_version(&described);
    let mut info = BinaryInfo {
        kind: "rex-gui",
        path: path.as_ref().map_or_else(|| "Unknown".to_owned(), |p| p.display().to_string()),
        version,
        commit,
        sha256: String::new(),
    };
    if let Some(path) = path {
        info.sha256 = hash_or_message(&path);
    }
    info
}

pub fn read_cli() -> BinaryInfo {
    let Some(path) = find_on_path("rex") else {
        return BinaryInfo::unknown("rex CLI");
    };
    let mut info = BinaryInfo {
        kind: "rex CLI",
        path: path.display().to_string(),
        version: "Unknown".to_owned(),
        commit: String::new(),
        sha256: hash_or_message(&path),
    };
    if let Ok(output) = Command::new(&path).arg("version").output()
        && output.status.success()
    {
        let (version, commit) = parse_cli_version(&String::from_utf8_lossy(&output.stdout));
        info.version = version;
        info.commit = commit;
    }
    info
}

fn hash_or_message(path: &Path) -> String {
    sha256_file(path).unwrap_or_else(|err| format!("Unavailable: {err}"))
}

/// The executable `name` on PATH, as `which` would find it.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|dir| dir.join(name)).find(|p| p.is_file())
}

/// The app's build string, `0.1.6 (abc1234, modified)`, split into its
/// version and commit. A build with no git metadata says `unknown`, which
/// reads as no commit.
pub fn split_build_version(described: &str) -> (String, String) {
    match described.split_once(" (") {
        Some((version, rest)) => {
            let commit = rest.trim_end_matches(')').split(',').next().unwrap_or("").trim();
            let commit = if commit == "unknown" { "" } else { commit };
            (version.to_owned(), commit.to_owned())
        }
        None => (described.to_owned(), String::new()),
    }
}

/// The CLI's `rex version` output: the version on the first line and the
/// commit on the one that starts with `commit:`.
pub fn parse_cli_version(text: &str) -> (String, String) {
    let mut version = "Unknown".to_owned();
    let mut commit = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("rex ") {
            version = rest.trim().to_owned();
        } else if let Some(rest) = line.strip_prefix("commit:") {
            commit = rest.trim().to_owned();
        }
    }
    (version, commit)
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

#[cfg(test)]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            sha256_hex(b"The quick brown fox jumps over the lazy dog"),
            "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592"
        );
    }

    #[::core::prelude::v1::test]
    fn build_strings_split_into_version_and_commit() {
        assert_eq!(split_build_version("0.1.6 (abc1234)"), ("0.1.6".to_owned(), "abc1234".to_owned()));
        assert_eq!(split_build_version("0.1.6 (abc1234, modified)"), ("0.1.6".to_owned(), "abc1234".to_owned()));
        assert_eq!(split_build_version("0.1.6 (unknown)"), ("0.1.6".to_owned(), String::new()));
        assert_eq!(split_build_version("0.1.6"), ("0.1.6".to_owned(), String::new()));
    }

    #[::core::prelude::v1::test]
    fn cli_version_output_gives_the_version_and_commit() {
        let text = "rex 0.1.0-preview.25\ncommit: b070aae645f5cbfac65d65d031a8b712b2ebca36\n\napi: revision 24 (supports 0 to 24)\n";
        assert_eq!(
            parse_cli_version(text),
            ("0.1.0-preview.25".to_owned(), "b070aae645f5cbfac65d65d031a8b712b2ebca36".to_owned())
        );
        assert_eq!(parse_cli_version(""), ("Unknown".to_owned(), String::new()));
    }
}
