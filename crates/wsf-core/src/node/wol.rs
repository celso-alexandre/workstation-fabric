//! Wake-on-LAN: starting the computer of a paired peer that is off or asleep. Only ever
//! because a user asked for something of that peer, and only for a few minutes.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

use super::*;
use crate::lan::is_local;

const AGAIN: Duration = Duration::from_secs(5);
const GIVE_UP: Duration = Duration::from_secs(180);
const DISCARD: u16 = 9;

pub type Mac = [u8; 6];

/// Whether a peer's computer can be started from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WolStatus {
    /// `None` until the peer was connected from the same network.
    pub mac: Option<Mac>,
    pub auto: bool,
}

pub fn format_mac(mac: Mac) -> String {
    mac.map(|b| format!("{b:02x}")).join(":")
}

fn parse_mac(text: &str) -> Option<Mac> {
    let mut mac = [0; 6];
    let mut parts = text.split(':');
    for byte in &mut mac {
        let hex = |p: &&str| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit());
        *byte = u8::from_str_radix(parts.next().filter(hex)?, 16).ok()?;
    }
    let usable = mac != [0; 6] && mac[0] & 1 == 0;
    (parts.next().is_none() && usable).then_some(mac)
}

/// The hardware address of `ip` in the text of `/proc/net/arp`.
fn neighbour(table: &str, ip: Ipv4Addr) -> Option<Mac> {
    table.lines().skip(1).find_map(|line| {
        let mut columns = line.split_whitespace();
        let same = columns.next()?.parse() == Ok(ip);
        same.then(|| columns.nth(2).and_then(parse_mac)).flatten()
    })
}

fn magic_packet(mac: Mac) -> Vec<u8> {
    let mut packet = vec![0xff; 6];
    packet.extend(mac.repeat(16));
    packet
}

fn same_network(ip: Ipv4Addr, own: Ipv4Addr, mask: Ipv4Addr) -> bool {
    let network = |ip: Ipv4Addr| u32::from(ip) & u32::from(mask);
    network(ip) == network(own)
}

/// The broadcast address of the network that this device and `peer` share.
fn broadcast(peer: Ipv4Addr) -> Option<Ipv4Addr> {
    let interfaces = if_addrs::get_if_addrs().ok()?;
    interfaces.into_iter().find_map(|i| match i.addr {
        if_addrs::IfAddr::V4(v4) if same_network(peer, v4.ip, v4.netmask) => {
            v4.broadcast.filter(|b| is_local(IpAddr::V4(*b)))
        }
        _ => None,
    })
}

fn send_magic(mac: Mac, addrs: &[SocketAddr]) -> std::io::Result<()> {
    let networks: std::collections::BTreeSet<Ipv4Addr> = (addrs.iter())
        .filter_map(|a| match a.ip().to_canonical() {
            IpAddr::V4(ip) if !ip.is_loopback() => broadcast(ip),
            _ => None,
        })
        .collect();
    if networks.is_empty() {
        return Err(std::io::Error::other(
            "it is not on a network of this device",
        ));
    }
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(true)?;
    let packet = magic_packet(mac);
    for network in networks {
        socket.send_to(&packet, (network, DISCARD))?;
    }
    Ok(())
}

impl Node {
    pub fn wol(&self, id: DeviceId) -> Result<WolStatus> {
        let st = self.inner.lock();
        let peer = (st.trust.get(id)).ok_or_else(|| Error::UnknownDevice(id.to_string()))?;
        Ok(WolStatus {
            mac: peer.wol_mac,
            auto: peer.wol_auto,
        })
    }

    /// Whether asking for something of `id` starts its computer without a question.
    pub fn set_wol_auto(&self, id: DeviceId, auto: bool) -> Result<()> {
        let known = self.inner.lock().trust.set_wol(id, None, Some(auto))?;
        known
            .then_some(())
            .ok_or_else(|| Error::UnknownDevice(id.to_string()))
    }
}

impl Inner {
    /// Remembers the hardware address of a peer that just connected from `addr`.
    pub(super) fn learn_mac(&self, st: &mut State, peer: DeviceId, addr: SocketAddr) {
        let IpAddr::V4(ip) = addr.ip().to_canonical() else {
            return;
        };
        let table = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();
        if let Some(mac) = neighbour(&table, ip)
            && let Err(e) = st.trust.set_wol(peer, Some(mac), None)
        {
            warn!("cannot save peers.json: {e}");
        }
    }

    /// [`Inner::rouse`] for a peer whose computer may be started without a question.
    pub(super) fn rouse_if_auto(self: &Arc<Self>, peer: DeviceId) {
        if self.lock().trust.get(peer).is_some_and(|p| p.wol_auto) {
            let _ = self.rouse(peer);
        }
    }

    /// Starts the computer of a peer that is not connected: asks again until it is, for a few
    /// minutes.
    pub(super) fn rouse(self: &Arc<Self>, peer: DeviceId) -> Result<()> {
        let (mac, addrs) = {
            let mut st = self.lock();
            if st.closing {
                return Err(Error::NotConnected(peer));
            }
            if st.sessions.contains_key(&peer) {
                return Ok(());
            }
            let known = st.trust.get(peer);
            let known = known.and_then(|p| Some((p.wol_mac?, p.addrs.clone())));
            let known = known.ok_or(Error::NotConnected(peer))?;
            if !st.rousing.insert(peer) {
                return Ok(());
            }
            known
        };
        let inner = self.clone();
        self.rt.spawn(async move {
            let start = Instant::now();
            info!(peer = %peer.short(), "starting its computer");
            while start.elapsed() < GIVE_UP {
                if let Err(e) = send_magic(mac, &addrs) {
                    warn!(peer = %peer.short(), "cannot start its computer: {e}");
                }
                {
                    let st = inner.lock();
                    inner.wake(&st, peer);
                }
                sleep(AGAIN).await;
                let st = inner.lock();
                if st.closing || st.sessions.contains_key(&peer) || !st.trust.contains(peer) {
                    break;
                }
            }
            inner.lock().rousing.remove(&peer);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.0.1      0x1         0x2         30:de:4b:00:00:01     *        eno1
192.168.0.238    0x1         0x2         3c:7c:3f:78:88:7e     *        eno1
192.168.0.50     0x1         0x0         00:00:00:00:00:00     *        eno1
";

    #[test]
    fn the_neighbour_table_gives_the_hardware_address() {
        let mac = |ip: [u8; 4]| neighbour(TABLE, ip.into()).map(format_mac);
        assert_eq!(mac([192, 168, 0, 238]).unwrap(), "3c:7c:3f:78:88:7e");
        assert_eq!(mac([192, 168, 0, 50]), None);
        assert_eq!(mac([192, 168, 0, 23]), None);
    }

    #[test]
    fn only_addresses_of_one_device_are_taken() {
        for text in [
            "",
            "3c:7c:3f:78:88",
            "3c:7c:3f:78:88:7e:00",
            "3c:7c:3f:78:88:zz",
            "+c:7c:3f:78:88:7e",
            "ff:ff:ff:ff:ff:ff",
            "00:00:00:00:00:00",
        ] {
            assert_eq!(parse_mac(text), None, "{text}");
        }
    }

    #[test]
    fn a_magic_packet_repeats_the_address() {
        let mac = [1, 2, 3, 4, 5, 6];
        let packet = magic_packet(mac);
        assert_eq!(packet.len(), 102);
        assert_eq!(packet[..6], [0xff; 6]);
        assert!(packet[6..].chunks(6).all(|part| part == mac));
    }

    #[test]
    fn networks_are_told_apart_by_the_mask() {
        let ip = |last| Ipv4Addr::new(192, 168, 0, last);
        let mask = Ipv4Addr::new(255, 255, 255, 0);
        assert!(same_network(ip(238), ip(116), mask));
        assert!(!same_network(Ipv4Addr::new(192, 168, 1, 1), ip(116), mask));
    }
}
