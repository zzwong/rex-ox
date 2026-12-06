//! Listener snapshots for the focused terminal.

use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub address: String,
    pub port: u16,
    pub program: Option<String>,
    pid: Option<u64>,
    first_seen: Value,
}

impl Listener {
    pub fn host(&self) -> &str {
        match self.address.as_str() {
            "0.0.0.0" => "127.0.0.1",
            "::" => "::1",
            address => address,
        }
    }

    pub fn same_listener(&self, other: &Self) -> bool {
        self.address == other.address
            && self.port == other.port
            && self.pid == other.pid
            && self.first_seen == other.first_seen
    }
}

pub struct Inventory {
    pub listeners: Vec<Listener>,
    pub message: Option<&'static str>,
    pub complete: bool,
}

impl Inventory {
    pub fn failed() -> Self {
        Self { listeners: vec![], message: Some("Could not read listeners."), complete: false }
    }

    pub fn parse(reply: &Value) -> Self {
        if reply["status"] == "unsupported" {
            return Self { listeners: vec![], message: Some("This server cannot list listeners."), complete: false };
        }
        let Some(ports) = reply["ports"].as_array() else { return Self::failed() };
        let processes = reply["processes"].as_array();
        let mut partial = reply["status"] != "ok"
            || processes.is_none()
            || reply["truncated"] == true
            || reply.get("truncated").is_some_and(|v| !v.is_boolean());
        let processes: HashMap<_, _> =
            processes.into_iter().flatten().filter_map(|p| Some((p["pid"].as_u64()?, p))).collect();
        let mut seen = HashSet::new();
        let mut listeners = Vec::new();
        for row in ports {
            match row["protocol"].as_str() {
                Some("tcp") => {}
                Some(_) => continue,
                None => {
                    partial = true;
                    continue;
                }
            }
            let parsed = (|| {
                let address = row["address"].as_str()?;
                let (ip, zone) = address.split_once('%').map_or((address, None), |(a, z)| (a, Some(z)));
                let ip: IpAddr = ip.parse().ok()?;
                if let Some(zone) = zone
                    && (!ip.is_ipv6() || ip.is_unspecified() || zone.parse::<u32>().is_err())
                {
                    return None;
                }
                let port = row["port"].as_u64().and_then(|v| u16::try_from(v).ok()).filter(|v| *v > 0)?;
                let address = zone.map_or_else(|| ip.to_string(), |zone| format!("{ip}%{zone}"));
                Some((address, port))
            })();
            let Some((address, port)) = parsed else {
                partial = true;
                continue;
            };
            if !seen.insert((address.clone(), port)) {
                continue;
            }
            let pid = row["pid"].as_u64();
            let program = pid.and_then(|pid| processes.get(&pid)).and_then(|p| {
                ["script", "argv0", "name"]
                    .iter()
                    .filter_map(|key| p[*key].as_str()?.rsplit('/').next())
                    .find(|s| !s.is_empty() && !s.chars().any(char::is_control))
                    .map(str::to_owned)
            });
            listeners.push(Listener { address, port, program, pid, first_seen: row["first_seen_at"].clone() });
        }
        let message = if partial {
            Some("Rex returned an incomplete listener list.")
        } else if listeners.is_empty() {
            Some("No TCP listeners in this pane.")
        } else {
            None
        };
        Self { listeners, message, complete: !partial }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn preserves_distinct_addresses_and_process_metadata() {
        let inventory = Inventory::parse(&json!({"status":"ok", "ports":[
            {"protocol":"tcp","address":"0.0.0.0","port":8080,"pid":1},
            {"protocol":"tcp","address":"127.0.0.1","port":8080},
            {"protocol":"tcp","address":"0.0.0.0","port":8080},
            {"protocol":"udp","address":"127.0.0.1","port":53}
        ], "processes":[{"pid":1,"argv0":"/bin/server"}]}));
        assert_eq!(inventory.listeners.len(), 2);
        assert_eq!(inventory.listeners[0].program.as_deref(), Some("server"));
        assert_eq!(inventory.message, None);
    }
    #[test]
    fn reports_partial_and_unsupported_results() {
        assert!(
            Inventory::parse(
                &json!({"status":"ok","ports":[{"protocol":"tcp","address":"bad","port":1}],"processes":[]})
            )
            .message
            .unwrap()
            .contains("incomplete")
        );
        assert!(Inventory::parse(&json!({"status":"unsupported"})).message.unwrap().contains("cannot"));
    }
}
