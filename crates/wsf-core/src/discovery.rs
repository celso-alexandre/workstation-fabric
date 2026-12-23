//! mDNS / DNS-SD advertisement and browsing. Everything learned here is
//! untrusted: display names and address hints only.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::protocol::sanitize;
use crate::{DeviceId, Error, Result};

pub const SERVICE_TYPE: &str = "_wsf._udp.local.";
/// Protocol major announced in the `v` TXT record.
const MAJOR: &str = "1";
/// Bytes of the device name put in TXT (a TXT string holds at most 255).
const MAX_TXT_NAME: usize = 200;
/// Addresses kept per discovered device. Anyone on the LAN can advertise.
const MAX_ADDRS: usize = 8;
/// Discovered devices kept. Paired devices are always kept.
pub(crate) const MAX_DISCOVERED: usize = 64;

/// A device seen over mDNS. Untrusted.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredPeer {
    pub id: DeviceId,
    pub name: String,
    pub addrs: Vec<SocketAddr>,
    pub pairing_open: bool,
    /// Filled in by the node: whether this ID is in the trust store.
    pub paired: bool,
}

pub(crate) enum Event {
    Resolved(DiscoveredPeer),
    /// Instance name (short device ID) of a service that went away.
    Removed(String),
}

pub(crate) struct Discovery {
    daemon: ServiceDaemon,
    id: DeviceId,
    name: String,
    port: u16,
}

impl Discovery {
    /// Advertises this node and browses for others. `on_event` runs on a
    /// dedicated thread.
    pub(crate) fn start(
        id: DeviceId,
        name: &str,
        port: u16,
        mut on_event: impl FnMut(Event) + Send + 'static,
    ) -> Result<Discovery> {
        let daemon = ServiceDaemon::new().map_err(mdns_error)?;
        let discovery = Discovery {
            daemon,
            id,
            name: name.to_string(),
            port,
        };
        discovery.advertise(false)?;
        let events = discovery.daemon.browse(SERVICE_TYPE).map_err(mdns_error)?;
        std::thread::Builder::new()
            .name("wsf-discovery".into())
            .spawn(move || {
                while let Ok(event) = events.recv() {
                    match event {
                        ServiceEvent::ServiceResolved(svc) => {
                            if let Some(peer) = parse(&svc) {
                                on_event(Event::Resolved(peer));
                            }
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            on_event(Event::Removed(instance(&fullname).to_string()));
                        }
                        _ => {}
                    }
                }
            })?;
        Ok(discovery)
    }

    /// (Re)announces this node with the current pairing window state.
    pub(crate) fn advertise(&self, pairing_open: bool) -> Result<()> {
        let short = self.id.short();
        let id = self.id.to_string();
        let name = truncate_bytes(&self.name, MAX_TXT_NAME);
        let pair = if pairing_open { "1" } else { "0" };
        let properties = [
            ("id", id.as_str()),
            ("name", name),
            ("v", MAJOR),
            ("pair", pair),
        ];
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &short,
            &format!("{short}.local."),
            (),
            self.port,
            &properties[..],
        )
        .map_err(mdns_error)?
        .enable_addr_auto();
        self.daemon.register(info).map_err(mdns_error)
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.daemon.shutdown();
    }
}

/// Browses for `duration` without advertising. Used by `wsf discover`.
pub fn browse(duration: Duration) -> Result<Vec<DiscoveredPeer>> {
    let daemon = ServiceDaemon::new().map_err(mdns_error)?;
    let events = daemon.browse(SERVICE_TYPE).map_err(mdns_error)?;
    let deadline = Instant::now() + duration;
    let mut found: HashMap<DeviceId, DiscoveredPeer> = HashMap::new();
    while let Ok(event) = events.recv_deadline(deadline) {
        match event {
            ServiceEvent::ServiceResolved(svc) => {
                if let Some(peer) = parse(&svc)
                    && (found.len() < MAX_DISCOVERED || found.contains_key(&peer.id))
                {
                    found.insert(peer.id, peer);
                }
            }
            ServiceEvent::ServiceRemoved(_, fullname) => {
                let short = instance(&fullname);
                found.retain(|id, _| id.short() != short);
            }
            _ => {}
        }
    }
    let _ = daemon.shutdown();
    let mut peers: Vec<_> = found.into_values().collect();
    peers.sort_by_key(|p| p.id);
    Ok(peers)
}

fn mdns_error(e: mdns_sd::Error) -> Error {
    Error::Discovery(e.to_string())
}

/// `"<instance>._wsf._udp.local."` -> `"<instance>"`
fn instance(fullname: &str) -> &str {
    fullname
        .strip_suffix(SERVICE_TYPE)
        .and_then(|s| s.strip_suffix('.'))
        .unwrap_or(fullname)
}

fn truncate_bytes(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Validates a resolved service. Ignores instances whose name does not match
/// their `id` record and other protocol majors.
fn parse(svc: &ResolvedService) -> Option<DiscoveredPeer> {
    let props = svc.get_properties();
    let id: DeviceId = props.get_property_val_str("id")?.parse().ok()?;
    if instance(svc.get_fullname()) != id.short() || props.get_property_val_str("v") != Some(MAJOR)
    {
        return None;
    }
    let mut addrs: Vec<SocketAddr> = svc
        .get_addresses()
        .iter()
        .map(|ip| ip.to_ip_addr())
        // Link-local IPv6 needs a scope ID this address form does not carry.
        .filter(|ip| !matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()))
        .filter(|ip| crate::lan::is_local(*ip))
        .map(|ip| SocketAddr::new(ip, svc.get_port()))
        .collect();
    addrs.sort_by_key(|a| (a.is_ipv6(), *a));
    addrs.dedup();
    addrs.truncate(MAX_ADDRS);
    Some(DiscoveredPeer {
        id,
        name: sanitize(props.get_property_val_str("name").unwrap_or("")),
        addrs,
        pairing_open: props.get_property_val_str("pair") == Some("1"),
        paired: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names() {
        assert_eq!(
            instance("abcdefghijklmnop._wsf._udp.local."),
            "abcdefghijklmnop"
        );
        assert_eq!(truncate_bytes("ééé", 3), "é");
    }
}
