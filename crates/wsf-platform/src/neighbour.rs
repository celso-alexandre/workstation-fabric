//! The hardware address of a computer on the same network, from what the system knows of its
//! neighbours.

use std::net::Ipv4Addr;

/// The hardware address of `ip`; `None` where the system does not know it. May wait for an
/// answer from the network.
pub fn hardware_address(ip: Ipv4Addr) -> Option<[u8; 6]> {
    find(ip).filter(|mac| *mac != [0; 6] && mac[0] & 1 == 0)
}

#[cfg(target_os = "linux")]
fn find(ip: Ipv4Addr) -> Option<[u8; 6]> {
    in_proc(&std::fs::read_to_string("/proc/net/arp").ok()?, ip)
}

#[cfg(target_os = "macos")]
fn find(ip: Ipv4Addr) -> Option<[u8; 6]> {
    let mut arp = std::process::Command::new("/usr/sbin/arp");
    let output = arp.arg("-n").arg(ip.to_string()).output().ok()?;
    in_arp(&String::from_utf8_lossy(&output.stdout), ip)
}

#[cfg(windows)]
fn find(ip: Ipv4Addr) -> Option<[u8; 6]> {
    use windows::Win32::NetworkManagement::IpHelper::SendARP;
    let mut mac = [0_u8; 6];
    let mut length = mac.len() as u32;
    let to = u32::from_ne_bytes(ip.octets());
    // SAFETY: `mac` has room for the `length` bytes given, and both live through the call.
    let failed = unsafe { SendARP(to, 0, mac.as_mut_ptr().cast(), &mut length) };
    (failed == 0 && length == 6).then_some(mac)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn find(_: Ipv4Addr) -> Option<[u8; 6]> {
    None
}

/// `192.168.0.2  0x1  0x2  30:de:4b:00:00:01  *  eno1`, below a heading.
#[cfg(any(test, target_os = "linux"))]
fn in_proc(table: &str, ip: Ipv4Addr) -> Option<[u8; 6]> {
    table.lines().skip(1).find_map(|line| {
        let mut columns = line.split_whitespace();
        let same = columns.next()?.parse() == Ok(ip);
        same.then(|| wsf_core::parse_mac(columns.nth(2)?)).flatten()
    })
}

/// `? (192.168.0.2) at 30:de:4b:0:0:1 on en0 ifscope [ethernet]`
#[cfg(any(test, target_os = "macos"))]
fn in_arp(output: &str, ip: Ipv4Addr) -> Option<[u8; 6]> {
    let of = format!("({ip})");
    output.lines().find_map(|line| {
        let mut words = line.split_whitespace().skip_while(|word| *word != of);
        words.next()?;
        let at = words.next()? == "at";
        at.then(|| wsf_core::parse_mac(words.next()?)).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [0x30, 0xde, 0x4b, 0, 0, 1];

    #[test]
    fn linux_lists_neighbours_in_a_table() {
        let table = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.0.20     0x1         0x2         aa:bb:cc:00:00:20     *        eno1
192.168.0.2      0x1         0x2         30:de:4b:00:00:01     *        eno1
";
        let find = |last| in_proc(table, Ipv4Addr::new(192, 168, 0, last));
        assert_eq!(find(2), Some(MAC));
        assert_eq!(find(3), None);
    }

    #[test]
    fn macos_leaves_out_leading_zeros() {
        let ip = Ipv4Addr::new(192, 168, 0, 2);
        let known = "? (192.168.0.2) at 30:de:4b:0:0:1 on en0 ifscope [ethernet]\n";
        assert_eq!(in_arp(known, ip), Some(MAC));
        assert_eq!(in_arp(known, Ipv4Addr::new(192, 168, 0, 20)), None);
        for unknown in [
            "? (192.168.0.2) at (incomplete) on en0 ifscope [ethernet]\n",
            "192.168.0.2 (192.168.0.2) -- no entry\n",
            "",
        ] {
            assert_eq!(in_arp(unknown, ip), None, "{unknown}");
        }
    }
}
