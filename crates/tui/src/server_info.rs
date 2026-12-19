//! The server version and negotiated API revision shown in local help.

use rex_core::session::ServerVersion;

/// `Err` means the request failed or went unanswered.
pub(crate) type Reply = Result<ServerVersion, ()>;

/// The version the server reported on the active connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Version {
    #[default]
    Loading,
    Reported(String),
    NotReported,
    Unavailable,
}

impl Version {
    /// A failed request is unavailable; an empty reply is not reported.
    pub(crate) fn from_reply(reply: Reply) -> Self {
        let Ok(reply) = reply else { return Self::Unavailable };
        let version = reply.rex_version;
        let version = version.trim();
        if version.is_empty() {
            Self::NotReported
        } else {
            Self::Reported(version.chars().map(|ch| if ch.is_control() { ' ' } else { ch }).collect())
        }
    }
}

/// One footer row for the local command help.
pub(crate) fn line(version: &Version, revision: Option<u64>) -> String {
    let Some(revision) = revision else { return "Rex Server not connected".into() };
    match version {
        Version::Loading => format!("Rex Server version reading… · API r{revision}"),
        Version::Reported(version) => format!("Rex Server {version} · API r{revision}"),
        Version::NotReported => format!("Rex Server version not reported · API r{revision}"),
        Version::Unavailable => format!("Rex Server version unavailable · API r{revision}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_server_version_and_negotiated_revision() {
        let reply = Ok(ServerVersion { rex_version: "1.0.1".into(), api_revision: 41, ..Default::default() });
        assert_eq!(Version::from_reply(reply), Version::Reported("1.0.1".into()));
        assert_eq!(line(&Version::Reported("1.0.1".into()), Some(31)), "Rex Server 1.0.1 · API r31");
    }

    #[test]
    fn a_missing_or_blank_version_is_not_reported() {
        for reply in [
            Ok(ServerVersion::default()),
            Ok(ServerVersion { rex_version: "  ".into(), api_revision: 31, ..Default::default() }),
        ] {
            assert_eq!(Version::from_reply(reply), Version::NotReported);
        }
        assert_eq!(line(&Version::NotReported, Some(31)), "Rex Server version not reported · API r31");
    }

    #[test]
    fn a_failed_or_unanswered_request_is_unavailable() {
        assert_eq!(Version::from_reply(Err(())), Version::Unavailable);
        assert_eq!(line(&Version::Unavailable, Some(31)), "Rex Server version unavailable · API r31");
    }

    #[test]
    fn control_characters_in_a_reported_version_are_replaced() {
        let reply = Ok(ServerVersion { rex_version: "1.0.1\n\u{1b}[31m".into(), ..Default::default() });
        assert_eq!(Version::from_reply(reply), Version::Reported("1.0.1  [31m".into()));
    }

    #[test]
    fn loading_and_disconnected_lines_say_so_plainly() {
        assert_eq!(line(&Version::Loading, Some(31)), "Rex Server version reading… · API r31");
        assert_eq!(line(&Version::Reported("1.0.1".into()), None), "Rex Server not connected");
    }
}
