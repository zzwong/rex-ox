//! Manually configured endpoints. The TUI owns no GUI settings or SSH trust records.

use std::{
    collections::HashSet,
    env,
    fs::OpenOptions,
    io::{self, Read},
    net::Ipv6Addr,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use rex_core::server::{self, Transport};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub id: String,
    pub name: String,
    pub address: String,
}

impl Host {
    pub fn address_refusal(&self) -> Option<server::AddressRefusal> {
        server::address_refusal(&self.address)
    }
}

pub fn load(launch: &str) -> Result<Vec<Host>> {
    let path = config_path(env::var_os("XDG_CONFIG_HOME").map(PathBuf::from), env::var_os("HOME").map(PathBuf::from));
    let hosts = path.as_deref().map(read).transpose()?.unwrap_or_default();
    Ok(with_launch(hosts, launch))
}

fn config_path(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    xdg.filter(|path| path.is_absolute())
        .or_else(|| home.filter(|path| path.is_absolute()).map(|home| home.join(".config")))
        .map(|base| base.join("rex-tui/hosts.json"))
}

fn read(path: &Path) -> Result<Vec<Host>> {
    const MAX_BYTES: u64 = 64 * 1024;
    let file = match OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).context("Could not read hosts.json"),
    };
    ensure!(file.metadata()?.is_file(), "hosts.json must be a regular file");
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).context("Could not read hosts.json")?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "hosts.json is larger than 64 KiB");
    parse(&bytes).context("hosts.json")
}

fn parse(bytes: &[u8]) -> Result<Vec<Host>> {
    let data: Value = serde_json::from_slice(bytes).context("Invalid JSON")?;
    let rows = data.as_array().context("Expected an array of hosts")?;
    let (mut ids, mut endpoints) = (HashSet::new(), HashSet::new());
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            let field = |key| {
                row[key]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.contains(char::is_control))
                    .ok_or_else(|| anyhow!("Invalid {key}"))
            };
            let mut parse_row = || -> Result<Host> {
                ensure!(row.as_object().is_some_and(|row| row.len() == 3), "Expected id, name and address");
                let id = field("id")?;
                let name = field("name")?;
                let address = field("address")?;
                // Keep refused rows visible so the user can repair hosts.json.
                // Unlike an endpoint identity, the raw value matches only itself.
                let endpoint = identity(address)
                    .or_else(|| server::address_refusal(address).map(|_| address.to_owned()))
                    .context("Invalid address")?;
                ensure!(ids.insert(id), "Duplicate host ID");
                ensure!(endpoints.insert(endpoint), "Duplicate host address");
                Ok(Host { id: id.into(), name: name.into(), address: address.into() })
            };
            parse_row().with_context(|| format!("Host {}", i + 1))
        })
        .collect()
}

fn identity(address: &str) -> Option<String> {
    // Use the core's endpoint identity, including the original SSH spelling
    // because OpenSSH config can distinguish aliases and implicit ports.
    let identity = server::permission_endpoint(address)?;
    if matches!(server::transport(address)?, Transport::Https | Transport::Http) {
        let authority = address.split_once("://").map_or(address, |(_, rest)| rest).trim_end_matches('/');
        if let Some(literal) = authority.strip_prefix('[') {
            let (host, suffix) = literal.split_once(']')?;
            host.parse::<Ipv6Addr>().ok()?;
            if !suffix.is_empty() {
                suffix.strip_prefix(':')?.parse::<u16>().ok().filter(|port| *port != 0)?;
            }
        } else {
            let host = server::host_part(address)?;
            if !host.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
                return None;
            }
            if let Some((_, port)) = authority.split_once(':') {
                port.parse::<u16>().ok().filter(|port| *port != 0)?;
            }
        }
    }
    Some(identity)
}

pub fn same_address(a: &str, b: &str) -> bool {
    a == b || identity(a).is_some_and(|id| identity(b).as_ref() == Some(&id))
}

fn with_launch(mut hosts: Vec<Host>, launch: &str) -> Vec<Host> {
    if let Some(saved) = hosts.iter_mut().find(|host| same_address(launch, &host.address)) {
        saved.address = launch.into();
    } else {
        // An empty ID is reserved for the implicit row.
        hosts.insert(0, Host { id: String::new(), name: "Launch server".into(), address: launch.into() });
    }
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_is_separate_and_launch_address_keeps_precedence() {
        assert_eq!(
            config_path(Some("/xdg".into()), Some("/home/fixture".into())).unwrap(),
            Path::new("/xdg/rex-tui/hosts.json")
        );
        assert_eq!(
            config_path(Some("relative".into()), Some("/home/fixture".into())).unwrap(),
            Path::new("/home/fixture/.config/rex-tui/hosts.json")
        );
        let data = br#"[{"id":"work","name":"Work","address":"https://rex.example.test"}]"#;
        let hosts = parse(data).unwrap();
        assert_eq!(with_launch(hosts.clone(), "/private/server.sock")[0].address, "/private/server.sock");
        assert_eq!(with_launch(hosts, "wss://REX.example.test:443/")[0].address, "wss://REX.example.test:443/");
    }

    #[test]
    fn validates_addresses_without_rewriting_ssh_aliases_or_accepting_trust_fields() {
        let invalid = br#"[{"id":"x","name":"X","address":"https://:443"}]"#;
        assert!(format!("{:#}", parse(invalid).unwrap_err()).contains("Host 1: Invalid address"));
        for address in [
            "unix://",
            "unix://./server.sock",
            "https://",
            "https://:443",
            "https://a@b",
            "http://host?query",
            "http://host:0",
            "http://[::1]extra",
            "ssh://-x",
            "ftp://example.test",
        ] {
            assert!(identity(address).is_none(), "{address}");
        }
        assert!(same_address("wss://REX.example.test:443/", "rex.example.test"));
        assert!(same_address("unix:///private/sock", "/private/sock"));
        assert!(!same_address("ssh://user@Alias/socket", "ssh://user@alias/socket"));
        assert!(!same_address("ssh://alias/socket", "ssh://alias:22/socket"));
        for input in [
            r#"[{"id":"","name":"Work","address":"work.example.test"}]"#,
            r#"[{"id":"x","name":"Work\u001b","address":"work.example.test"}]"#,
            r#"[{"id":"x","name":"Work","address":"ssh://alias","trust":true}]"#,
            r#"[{"id":"x","name":"A","address":"/a"},{"id":"x","name":"B","address":"/b"}]"#,
            r#"[{"id":"a","name":"A","address":"/a"},{"id":"b","name":"B","address":"unix:///a"}]"#,
        ] {
            assert!(parse(input.as_bytes()).is_err(), "{input}");
        }
    }

    #[test]
    fn reads_persisted_hosts_without_changing_the_file() {
        let root =
            env::var_os("TMPDIR").filter(|p| !p.is_empty()).map_or_else(|| PathBuf::from("/var/tmp"), PathBuf::from);
        let dir = root.join(format!("rex-ox-saved-hosts-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Scratch(dir);
        let file = dir.0.join("hosts.json");
        assert!(read(&file).unwrap().is_empty());
        let contents = r#"[{"id":"office","name":"Office","address":"ssh://alias"}]"#;
        std::fs::write(&file, contents).unwrap();
        assert_eq!(read(&file).unwrap()[0].id, "office");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
        let contents = r#"[
            {"id":"ok","name":"Office","address":"office.example.test"},
            {"id":"password","name":"Build","address":"https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443"},
            {"id":"query","name":"Lab","address":"https://fixture.invalid?token=SYNTHETIC_QUERY"}
        ]"#;
        std::fs::write(&file, contents).unwrap();
        let hosts = read(&file).unwrap();
        assert_eq!(hosts[0].address_refusal(), None);
        assert_eq!(hosts[1].address_refusal(), Some(server::AddressRefusal::Credentials));
        assert_eq!(hosts[2].address_refusal(), Some(server::AddressRefusal::Query));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
        std::fs::write(&file, "[]").unwrap();
        assert!(read(&file).unwrap().is_empty());
    }
}
