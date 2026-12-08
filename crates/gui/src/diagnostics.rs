//! Version and environment reports: what Copy Version Info and Copy Debug
//! Info put on the clipboard and what Settings > Developer shows.

use std::fmt::Write as _;

use rex_core::server::{self, Transport};

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub app_version: String,
    pub connection: Option<rex_core::control::ConnectionInfo>,
    pub server: Option<rex_core::session::ServerVersion>,
    transport: Option<Transport>,
    pub(crate) resolved_transport: Option<Transport>,
    address_refused: bool,
    pub connected: bool,
    pub os: String,
    pub kernel: String,
    pub session_type: String,
    pub desktop: String,
    pub decorations: &'static str,
    pub(crate) gpu: Option<Gpu>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gpu {
    pub device: String,
    pub driver: String,
    pub driver_info: String,
}

/// The report for this machine, with no server version yet: the caller adds
/// one once the connection has read it.
pub fn local(endpoint: &str, connected: bool, client_side: bool) -> Report {
    let os_release = std::fs::read_to_string("/etc/os-release").ok();
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok();
    from_parts(|k| std::env::var(k).ok(), os_release.as_deref(), kernel.as_deref(), endpoint, connected, client_side)
}

/// The same report from the environment's own answers, so a test can say
/// what the desktop looks like.
pub fn from_parts(
    env: impl Fn(&str) -> Option<String>,
    os_release: Option<&str>,
    kernel: Option<&str>,
    endpoint: &str,
    connected: bool,
    client_side: bool,
) -> Report {
    Report {
        app_version: rex_core::build_version!(),
        connection: None,
        server: None,
        transport: server::transport(endpoint),
        resolved_transport: server::resolved_transport(endpoint),
        address_refused: server::address_refusal(endpoint).is_some(),
        connected,
        os: pretty_name(os_release),
        kernel: kernel.map(str::trim).filter(|k| !k.is_empty()).unwrap_or("unknown").to_owned(),
        session_type: session_type(&env),
        desktop: env("XDG_CURRENT_DESKTOP").filter(|v| !v.is_empty()).unwrap_or_else(|| "unknown".to_owned()),
        decorations: if client_side { "client-side" } else { "server-side" },
        gpu: None,
    }
}

/// `PRETTY_NAME` is the distribution's display name; the file quotes it
/// when it holds spaces or a version.
fn pretty_name(os_release: Option<&str>) -> String {
    os_release
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")))
        .map(|value| value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value))
        .filter(|name| !name.is_empty())
        .unwrap_or("Linux")
        .to_owned()
}

/// What the session runs on. A session started outside a desktop, as over
/// ssh, names no type but still has one of the two displays.
fn session_type(env: &impl Fn(&str) -> Option<String>) -> String {
    let set = |k: &str| env(k).filter(|v| !v.is_empty());
    set("XDG_SESSION_TYPE")
        .or_else(|| set("WAYLAND_DISPLAY").map(|_| "wayland".to_owned()))
        .or_else(|| set("DISPLAY").map(|_| "x11".to_owned()))
        .unwrap_or_else(|| "unknown".to_owned())
}

pub(crate) fn offered_api_range() -> String {
    use rex_core::control::{API_MIN_REVISION, offered_max_revision};
    format!("r{API_MIN_REVISION}–r{}", offered_max_revision())
}

impl Report {
    pub fn app_version_info(&self) -> String {
        format!("{}, API {}", self.app_version, offered_api_range())
    }

    /// The server's version and API revision, as the Developer card and the
    /// About window show them.
    pub fn server_info(&self) -> String {
        match &self.server {
            Some(s) => format!("{} (API r{})", s.rex_version, s.api_revision),
            // The About window puts "Rex Server" in front of it.
            None if self.connected => "unknown".to_owned(),
            None => "not connected".to_owned(),
        }
    }

    /// What this window runs, without the API range: a copy's toast names it
    /// beside the server's version, which the API range would crowd out.
    pub fn version_only(&self) -> &str {
        self.app_version.split_once(" (").map_or(&self.app_version, |(version, _)| version)
    }

    /// The line under a copy toast: the versions of this window and of the
    /// server it is connected to.
    pub fn copy_summary(&self) -> String {
        let server = match &self.server {
            Some(s) => s.rex_version.as_str(),
            None if self.connected => "unknown",
            None => "not connected",
        };
        format!("rex-gui {}, Rex Server {server}", self.version_only())
    }

    pub fn version_info(&self) -> String {
        let mut summary = self.version_lines();
        if self.resolved_transport.is_some() {
            let _ = write!(summary, "\nEndpoint: {}", self.endpoint_label());
        }
        summary
    }

    fn version_lines(&self) -> String {
        let server = match &self.server {
            Some(s) => format!(
                "Rex {} (API r{}, {}, {})",
                s.rex_version,
                s.api_revision,
                s.platform,
                s.commit.chars().take(7).collect::<String>()
            ),
            None if self.connected => "Rex server: unknown".to_owned(),
            None => "Rex server: not connected".to_owned(),
        };
        let mut summary = format!("rex-gui {}\n{server}", self.app_version_info());
        if let Some(info) = self.connection {
            let _ = write!(summary, "\nNegotiated API r{}", info.revision);
            if info.server_range_reported {
                let _ =
                    write!(summary, " (server supports r{}–r{})", info.server_min_revision, info.server_max_revision);
            } else {
                summary.push_str(" (server range not reported)");
            }
        }
        summary
    }

    fn endpoint_label(&self) -> &'static str {
        match self.resolved_transport.or(self.transport) {
            Some(Transport::Unix) => "This Computer (Unix socket)",
            Some(Transport::Https) => "Remote host (HTTPS)",
            Some(Transport::Http) => "Remote host (HTTP)",
            Some(Transport::Ssh) => "Remote host (SSH)",
            None if self.address_refused => "Invalid address",
            None => "unknown",
        }
    }

    pub fn debug_info(&self) -> String {
        let lines = [
            format!("Endpoint: {}", self.endpoint_label()),
            format!("Connected: {}", if self.connected { "yes" } else { "no" }),
            format!("OS: {}", self.os),
            format!("Kernel: {}", self.kernel),
            format!("Session: {}", self.session_type),
            format!("Desktop: {}", self.desktop),
            format!("Window decorations: {}", self.decorations),
        ];
        let mut report = format!("{}\n{}", self.version_lines(), lines.join("\n"));
        if let Some(gpu) = &self.gpu {
            let (device, driver, info) = (gpu.device.trim(), gpu.driver.trim(), gpu.driver_info.trim());
            if !device.is_empty() {
                let _ = write!(report, "\nGPU: {device}");
            }
            match (driver, info) {
                ("", "") => {}
                ("", text) | (text, "") => {
                    let _ = write!(report, "\nDriver: {text}");
                }
                (name, details) => {
                    let _ = write!(report, "\nDriver: {name} ({details})");
                }
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| vars.iter().find(|(name, _)| *name == k).map(|(_, v)| (*v).to_owned())
    }

    const SOCKET_PATH: &str = "unix:///fixture/private/rex.sock";

    fn report(server: Option<rex_core::session::ServerVersion>) -> Report {
        let mut r = from_parts(
            env_of(&[("XDG_SESSION_TYPE", "wayland"), ("XDG_CURRENT_DESKTOP", "Fixture Desktop")]),
            Some("NAME=Arch\nPRETTY_NAME=\"Arch Linux\"\n"),
            Some("6.16.4-arch1-1\n"),
            SOCKET_PATH,
            true,
            true,
        );
        r.server = server;
        r
    }

    fn version() -> rex_core::session::ServerVersion {
        rex_core::session::ServerVersion {
            rex_version: "0.1.0-snapshot.2683".to_owned(),
            platform: "linux_amd64".to_owned(),
            commit: "8d139115".to_owned(),
            api_revision: 25,
            api_min_revision: 0,
        }
    }

    #[::core::prelude::v1::test]
    fn version_info_with_and_without_a_server() {
        assert_eq!(
            report(Some(version())).version_info(),
            format!(
                "rex-gui {}, API r20–r31\nRex 0.1.0-snapshot.2683 (API r25, linux_amd64, 8d13911)",
                rex_core::build_version!()
            )
        );

        let mut waiting = report(None);
        assert!(waiting.version_info().ends_with("\nRex server: unknown"), "{}", waiting.version_info());
        waiting.connected = false;
        assert!(waiting.version_info().ends_with("\nRex server: not connected"), "{}", waiting.version_info());
    }

    #[::core::prelude::v1::test]
    fn version_info_distinguishes_selected_revision_from_server_ceiling() {
        let mut r = report(Some(version()));
        r.connection = Some(rex_core::control::ConnectionInfo {
            revision: 20,
            server_min_revision: 0,
            server_max_revision: 25,
            server_range_reported: true,
            max_message_bytes: 1_048_576,
        });
        assert!(r.version_info().ends_with("Negotiated API r20 (server supports r0–r25)"));
        r.server = Some(rex_core::session::ServerVersion {
            rex_version: "1.0.1".into(),
            commit: "fd6318a2".into(),
            api_revision: 31,
            ..version()
        });
        r.connection = Some(rex_core::control::ConnectionInfo {
            revision: 31,
            server_min_revision: 0,
            server_max_revision: 31,
            server_range_reported: true,
            max_message_bytes: 1_048_576,
        });
        assert_eq!(
            r.version_info(),
            format!(
                "rex-gui {}, API r20–r31\nRex 1.0.1 (API r31, linux_amd64, fd6318a)\n\
                 Negotiated API r31 (server supports r0–r31)",
                rex_core::build_version!()
            )
        );
        assert!(!r.version_info().contains(SOCKET_PATH));
    }

    #[::core::prelude::v1::test]
    fn version_info_does_not_claim_an_inferred_range() {
        let mut r = report(None);
        r.connection = Some(rex_core::control::ConnectionInfo {
            revision: 24,
            server_min_revision: 0,
            server_max_revision: 24,
            server_range_reported: false,
            max_message_bytes: 65_536,
        });
        assert!(r.version_info().ends_with("Negotiated API r24 (server range not reported)"));
    }

    #[test]
    fn bare_http_choice_is_reported_without_the_host_in_diagnostics_and_version_info() {
        use rex_core::server::test_support::bare_host_choice;
        let host = "diagnostics.example.test";
        let _choice = bare_host_choice(host, Transport::Http, 7297);
        let report = from_parts(|_| None, None, None, host, true, false);
        for text in [report.debug_info(), report.version_info()] {
            assert_eq!(text.matches("Endpoint: Remote host (HTTP)").count(), 1, "{text}");
            assert!(!text.contains(host), "{text}");
        }
    }

    /// The toast's second line names both versions as they are, or says
    /// which one is missing.
    #[::core::prelude::v1::test]
    fn copy_summary_names_both_versions() {
        let mut r = report(Some(version()));
        r.app_version = "0.1.3 (ed2312c)".to_owned();
        assert_eq!(r.copy_summary(), "rex-gui 0.1.3, Rex Server 0.1.0-snapshot.2683");
        assert_eq!(r.server_info(), "0.1.0-snapshot.2683 (API r25)");

        let mut waiting = report(None);
        waiting.app_version = "0.1.3 (ed2312c)".to_owned();
        assert_eq!(waiting.copy_summary(), "rex-gui 0.1.3, Rex Server unknown");
        assert_eq!(waiting.server_info(), "unknown");
        waiting.connected = false;
        assert_eq!(waiting.copy_summary(), "rex-gui 0.1.3, Rex Server not connected");
        assert_eq!(waiting.server_info(), "not connected");
    }

    /// The commit, which `app_version` carries in brackets, is left out of
    /// the toast: the clipboard has it.
    #[::core::prelude::v1::test]
    fn version_only_drops_the_commit() {
        let mut r = report(None);
        r.app_version = "0.1.3 (ed2312c, modified)".to_owned();
        assert_eq!(r.version_only(), "0.1.3");
        r.app_version = "unknown".to_owned();
        assert_eq!(r.version_only(), "unknown");
    }

    #[::core::prelude::v1::test]
    fn debug_info_lists_the_environment_without_the_socket_path() {
        let mut r = report(Some(version()));
        r.app_version = "0.1.3 (ed2312c)".to_owned();
        r.connection = Some(rex_core::control::ConnectionInfo {
            revision: 20,
            server_min_revision: 0,
            server_max_revision: 25,
            server_range_reported: true,
            max_message_bytes: 1_048_576,
        });
        let text = r.debug_info();
        assert_eq!(
            text,
            "rex-gui 0.1.3 (ed2312c), API r20–r31\n\
             Rex 0.1.0-snapshot.2683 (API r25, linux_amd64, 8d13911)\n\
             Negotiated API r20 (server supports r0–r25)\n\
             Endpoint: This Computer (Unix socket)\n\
             Connected: yes\n\
             OS: Arch Linux\n\
             Kernel: 6.16.4-arch1-1\n\
             Session: wayland\n\
             Desktop: Fixture Desktop\n\
             Window decorations: client-side"
        );
        assert!(!text.contains("/fixture/private/rex.sock"));
    }

    #[::core::prelude::v1::test]
    fn clipboard_reports_read_only_the_local_display_environment_allowlist() {
        let requested = std::cell::RefCell::new(Vec::new());
        let r = from_parts(
            |key| {
                requested.borrow_mut().push(key.to_owned());
                match key {
                    "LAB_FAKE_TOKEN" => Some("sk-test-SYNTHETIC-0000".into()),
                    "LAB_ALPHA" => Some("lab=only".into()),
                    _ => None,
                }
            },
            None,
            None,
            SOCKET_PATH,
            true,
            true,
        );
        assert_eq!(*requested.borrow(), ["XDG_SESSION_TYPE", "WAYLAND_DISPLAY", "DISPLAY", "XDG_CURRENT_DESKTOP"],);
        let baseline = from_parts(|_| None, None, None, SOCKET_PATH, true, true);
        assert_eq!(r.version_info(), baseline.version_info());
        assert_eq!(r.debug_info(), baseline.debug_info());
        for text in [r.version_info(), r.debug_info()] {
            for private in ["LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000", "LAB_ALPHA", "lab=only"] {
                assert!(!text.contains(private), "{text}");
            }
        }
    }

    #[::core::prelude::v1::test]
    fn debug_info_shows_only_the_transport_for_each_address_form() {
        for (address, label) in [
            ("./fixture/private/rex.sock", "This Computer (Unix socket)"),
            ("https://fixture-user:fixture-token@private.example.invalid:8443/", "Invalid address"),
            ("https://private.example.invalid?token=fixture-token", "Invalid address"),
            ("wss://private.example.invalid", "Remote host (HTTPS)"),
            ("private.example.invalid", "Remote host (HTTPS)"),
            ("http://192.0.2.77:8080", "Remote host (HTTP)"),
            ("ws://private.example.invalid", "Remote host (HTTP)"),
            ("ssh://fixture-user@private.example.invalid:2222/fixture/private/rex.sock", "Remote host (SSH)"),
            ("https://private.example.invalid:bad-port", "unknown"),
        ] {
            let mut r = from_parts(env_of(&[]), None, None, address, false, true);
            r.app_version = "0.1.3 (ed2312c)".to_owned();
            let text = r.debug_info();
            assert!(text.lines().any(|line| line.strip_prefix("Endpoint: ") == Some(label)), "{text}");
            for private in [
                "private.example.invalid",
                "192.0.2.77",
                "fixture-user",
                "fixture-token",
                "8443",
                "8080",
                "2222",
                "/fixture/private/rex.sock",
                "bad port",
                "bad-port",
            ] {
                assert!(!text.contains(private), "{text}");
            }
        }
    }

    #[::core::prelude::v1::test]
    fn debug_info_appends_known_gpu_and_driver() {
        let mut r = report(None);
        r.gpu = Some(Gpu {
            device: "Fixture GPU".to_owned(),
            driver: "Fixture Driver".to_owned(),
            driver_info: "1.2.3".to_owned(),
        });
        assert!(
            r.debug_info()
                .ends_with("\nWindow decorations: client-side\nGPU: Fixture GPU\nDriver: Fixture Driver (1.2.3)")
        );
    }

    #[::core::prelude::v1::test]
    fn session_type_falls_back_to_display_variables() {
        let session = |vars| from_parts(env_of(vars), None, None, "", false, true).session_type;
        assert_eq!(session(&[("XDG_SESSION_TYPE", "tty")]), "tty");
        assert_eq!(session(&[("XDG_SESSION_TYPE", ""), ("WAYLAND_DISPLAY", "wayland-0")]), "wayland");
        assert_eq!(session(&[("XDG_SESSION_TYPE", ""), ("WAYLAND_DISPLAY", ""), ("DISPLAY", ":0")]), "x11");
        assert_eq!(session(&[]), "unknown");
    }

    #[::core::prelude::v1::test]
    fn os_release_pretty_name_loses_its_quotes() {
        let os = |text: Option<&str>| from_parts(env_of(&[]), text, None, "", false, true).os;
        assert_eq!(os(Some("NAME=Arch\nPRETTY_NAME=\"Arch Linux\"\n")), "Arch Linux");
        assert_eq!(os(Some("PRETTY_NAME=\"Fedora Linux 44 (KDE Plasma)\"\n")), "Fedora Linux 44 (KDE Plasma)");
        assert_eq!(os(Some("PRETTY_NAME=NixOS\n")), "NixOS");
        assert_eq!(os(Some("NAME=Arch\n")), "Linux");
        assert_eq!(os(None), "Linux");
    }
}
