//! DDC/CI and EDID without I/O: the packets that switch a monitor's input,
//! the replies, the capabilities string and the EDID base block. The OS
//! adapters (`wsf-platform`) send and read the bytes. See
//! `docs/research/contexts.md`, section 4, and DECISIONS.md D63.
//!
//! Everything here comes from a monitor, so it is untrusted: every length is
//! checked and malformed input is an error, never a panic.

use crate::{Error, Result};

/// The monitor's 7-bit I2C address for DDC/CI.
pub const DDC_ADDRESS: u16 = 0x37;
/// The 7-bit I2C address of the EDID.
pub const EDID_ADDRESS: u16 = 0x50;
/// The host's write address, the first byte of every request on the wire.
const HOST: u8 = 0x6E;
/// The source address of a request, its first byte after the address.
pub const SOURCE: u8 = 0x51;
/// Seed of a reply's checksum.
const REPLY_SEED: u8 = 0x50;
/// The input source feature.
pub const VCP_INPUT: u8 = 0x60;
/// Most data bytes in one message.
const MAX_DATA: usize = 35;
/// Longest capabilities string read, in bytes.
pub const MAX_CAPABILITIES: usize = 8192;
/// Length of the EDID base block.
pub const EDID_LEN: usize = 128;

/// Pauses the specification asks for: before reading a reply, after a set and
/// between capability fragments.
pub const REPLY_DELAY: std::time::Duration = std::time::Duration::from_millis(40);
pub const SET_DELAY: std::time::Duration = std::time::Duration::from_millis(50);

fn bad(what: &str) -> Error {
    Error::Protocol(format!("DDC/CI: {what}"))
}

fn xor(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |a, b| a ^ b)
}

/// A request as written after the address byte: `0x51`, the length, the data
/// and the checksum over `0x6E`, `0x51`, the length and the data.
fn request(data: &[u8]) -> Vec<u8> {
    let mut packet = vec![SOURCE, 0x80 | data.len() as u8];
    packet.extend_from_slice(data);
    packet.push(HOST ^ xor(&packet));
    packet
}

/// Get VCP Feature.
pub fn get_vcp(code: u8) -> Vec<u8> {
    request(&[0x01, code])
}

/// Set VCP Feature. The monitor sends no reply.
pub fn set_vcp(code: u8, value: u16) -> Vec<u8> {
    let [high, low] = value.to_be_bytes();
    request(&[0x03, code, high, low])
}

/// Capabilities Request for the fragment at `offset`.
pub fn capabilities(offset: u16) -> Vec<u8> {
    let [high, low] = offset.to_be_bytes();
    request(&[0xF3, high, low])
}

/// The data of a reply read from the monitor, which starts with `0x6E` (some
/// monitors send it twice). `None` for the null message: no answer, or not
/// ready.
pub fn reply(bytes: &[u8]) -> Result<Option<&[u8]>> {
    let bytes = match bytes {
        [HOST, HOST, rest @ ..] if rest.first().is_some_and(|b| b & 0x80 != 0) => &bytes[1..],
        _ => bytes,
    };
    let [HOST, length, rest @ ..] = bytes else {
        return Err(bad("a reply that does not start with 0x6E"));
    };
    if length & 0x80 == 0 {
        return Err(bad("a reply without its length marker"));
    }
    let n = usize::from(length & 0x7F);
    if n > MAX_DATA {
        return Err(bad("a reply longer than 35 bytes"));
    }
    let (Some(data), Some(&checksum)) = (rest.get(..n), rest.get(n)) else {
        return Err(bad("a truncated reply"));
    };
    if REPLY_SEED ^ HOST ^ length ^ xor(data) != checksum {
        return Err(bad("a reply with a wrong checksum"));
    }
    Ok((n > 0).then_some(data))
}

/// What a monitor said about a VCP feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcpValue {
    pub current: u16,
    pub maximum: u16,
}

/// The data of a Get VCP Feature reply for `code`: `02 RC code TP MH ML SH SL`.
pub fn vcp_value(data: &[u8], code: u8) -> Result<VcpValue> {
    let [0x02, result, got, _kind, mh, ml, sh, sl] = *data else {
        return Err(bad("not a VCP feature reply"));
    };
    match result {
        0 => {}
        1 => {
            return Err(bad(&format!(
                "the monitor does not support VCP {code:#04x}"
            )));
        }
        _ => return Err(bad(&format!("result code {result}"))),
    }
    if got != code {
        return Err(bad(&format!("a reply for VCP {got:#04x}, not {code:#04x}")));
    }
    Ok(VcpValue {
        current: u16::from_be_bytes([sh, sl]),
        maximum: u16::from_be_bytes([mh, ml]),
    })
}

/// The bytes of a Capabilities Reply for the fragment at `offset`: `E3 OH OL`
/// and at most 32 bytes. Empty: the string ended.
pub fn capability_fragment(data: &[u8], offset: u16) -> Result<&[u8]> {
    let [0xE3, high, low, rest @ ..] = data else {
        return Err(bad("not a capabilities reply"));
    };
    if u16::from_be_bytes([*high, *low]) != offset {
        return Err(bad("a capabilities fragment at another offset"));
    }
    if rest.len() > 32 {
        return Err(bad("a capabilities fragment longer than 32 bytes"));
    }
    Ok(rest)
}

/// The features of a capabilities string's `vcp(...)` list, each with its
/// values, in order, merging duplicates. Tolerant of what real monitors send:
/// no spaces between codes, junk before a tag, no outer parentheses, a
/// trailing NUL, nested values, lowercase hex. Hex is read in pairs.
pub fn vcp_features(caps: &str) -> Vec<(u8, Vec<u8>)> {
    let caps = caps.as_bytes();
    let caps = &caps[..caps.len().min(MAX_CAPABILITIES)];
    let lower: Vec<u8> = caps.iter().map(u8::to_ascii_lowercase).collect();
    let Some(start) = lower.windows(4).position(|w| w == b"vcp(") else {
        return Vec::new();
    };
    let mut features: Vec<(u8, Vec<u8>)> = Vec::new();
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let (mut depth, mut i) = (1usize, start + 4);
    while i < lower.len() && depth > 0 {
        let b = lower[i];
        let pair = lower.get(i + 1).and_then(|n| Some((hex(b)?, hex(*n)?)));
        match (b, pair) {
            (b'(', _) => depth += 1,
            (b')', _) => depth -= 1,
            (_, Some((h, l))) => {
                let value = h << 4 | l;
                match depth {
                    1 => match features.iter().position(|(c, _)| *c == value) {
                        // A duplicate: its values join the first.
                        Some(at) => {
                            let found = features.remove(at);
                            features.push(found);
                        }
                        None => features.push((value, Vec::new())),
                    },
                    2 => {
                        if let Some((_, values)) = features.last_mut()
                            && !values.contains(&value)
                        {
                            values.push(value);
                        }
                    }
                    // Values of values are not used.
                    _ => {}
                }
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    features
}

/// The input values a capabilities string offers (VCP 0x60).
pub fn inputs(caps: &str) -> Vec<u16> {
    let features = vcp_features(caps);
    let found = features.into_iter().find(|(code, _)| *code == VCP_INPUT);
    found.map_or_else(Vec::new, |(_, values)| {
        values.into_iter().map(u16::from).collect()
    })
}

/// Input values as MCCS names them, with short names for typing.
const INPUTS: [(u8, &str, &str); 18] = [
    (0x01, "VGA 1", "vga1"),
    (0x02, "VGA 2", "vga2"),
    (0x03, "DVI 1", "dvi1"),
    (0x04, "DVI 2", "dvi2"),
    (0x05, "Composite 1", "composite1"),
    (0x06, "Composite 2", "composite2"),
    (0x07, "S-Video 1", "svideo1"),
    (0x08, "S-Video 2", "svideo2"),
    (0x09, "Tuner 1", "tuner1"),
    (0x0A, "Tuner 2", "tuner2"),
    (0x0B, "Tuner 3", "tuner3"),
    (0x0C, "Component 1", "component1"),
    (0x0D, "Component 2", "component2"),
    (0x0E, "Component 3", "component3"),
    (0x0F, "DisplayPort 1", "dp1"),
    (0x10, "DisplayPort 2", "dp2"),
    (0x11, "HDMI 1", "hdmi1"),
    (0x12, "HDMI 2", "hdmi2"),
];

/// Whether two input values are the same input: only the low byte counts,
/// as some monitors repeat it in the high byte.
pub fn same_input(a: u16, b: u16) -> bool {
    a & 0xFF == b & 0xFF
}

/// `HDMI 1`, or `input 0x1b` for a value without a standard name.
pub fn input_name(value: u16) -> String {
    let found = INPUTS
        .iter()
        .find(|(v, ..)| same_input(u16::from(*v), value));
    found.map_or_else(
        || format!("input {value:#04x}"),
        |(_, name, _)| name.to_string(),
    )
}

/// `hdmi1`, `dp2`, `HDMI 1` (case and spaces ignored), a decimal number or
/// `0x` and hex digits.
pub fn parse_input(text: &str) -> Option<u16> {
    let squeezed: String = text.split_whitespace().collect::<String>().to_lowercase();
    let named = INPUTS.iter().find(|(_, name, short)| {
        squeezed == *short || squeezed == name.split_whitespace().collect::<String>().to_lowercase()
    });
    if let Some((value, ..)) = named {
        return Some(u16::from(*value));
    }
    match squeezed.strip_prefix("0x") {
        Some(hex) => u16::from_str_radix(hex, 16).ok(),
        None => squeezed.parse().ok(),
    }
}

/// What identifies a monitor in its EDID base block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edid {
    /// Three letters, such as `DEL`.
    pub manufacturer: String,
    pub product: u16,
    pub serial: u32,
    /// The monitor name descriptor (0xFC).
    pub name: Option<String>,
    /// The serial text descriptor (0xFF).
    pub serial_text: Option<String>,
}

impl Edid {
    /// The base block: header, checksum, manufacturer, product, serial and the
    /// name and serial descriptors. Bytes after the first 128 are ignored.
    pub fn parse(bytes: &[u8]) -> Result<Edid> {
        let bad = |what: &str| Error::Protocol(format!("EDID: {what}"));
        let block = bytes
            .get(..EDID_LEN)
            .ok_or_else(|| bad("shorter than 128 bytes"))?;
        if block[..8] != [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00] {
            return Err(bad("no header"));
        }
        if block.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != 0 {
            return Err(bad("a wrong checksum"));
        }
        let id = u16::from_be_bytes([block[8], block[9]]);
        let letter = |shift: u16| match (id >> shift) & 0x1F {
            n @ 1..=26 => char::from(b'A' + n as u8 - 1),
            _ => '?',
        };
        let mut edid = Edid {
            manufacturer: [letter(10), letter(5), letter(0)].iter().collect(),
            product: u16::from_le_bytes([block[10], block[11]]),
            serial: u32::from_le_bytes([block[12], block[13], block[14], block[15]]),
            name: None,
            serial_text: None,
        };
        for at in [54, 72, 90, 108] {
            let d = &block[at..at + 18];
            if d[..3] != [0, 0, 0] {
                continue;
            }
            let text = descriptor_text(&d[5..]);
            match d[3] {
                0xFC if edid.name.is_none() => edid.name = text,
                0xFF if edid.serial_text.is_none() => edid.serial_text = text,
                _ => {}
            }
        }
        Ok(edid)
    }

    /// The same for the same monitor on any port and after a restart:
    /// `DEL-a0b1-CN0ABC123`, with the serial text, else the serial number,
    /// else `0`. Two identical monitors without a serial share it.
    pub fn key(&self) -> String {
        let serial = match (&self.serial_text, self.serial) {
            (Some(text), _) => text.clone(),
            (None, 0) => "0".into(),
            (None, n) => n.to_string(),
        };
        format!("{}-{:04x}-{serial}", self.manufacturer, self.product)
    }

    /// Its name, else its manufacturer and product code.
    pub fn display_name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("{} {:04x}", self.manufacturer, self.product))
    }
}

/// A descriptor's text: up to a line feed, printable ASCII only, without the
/// padding spaces.
fn descriptor_text(bytes: &[u8]) -> Option<String> {
    let end = bytes
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(bytes.len());
    let text: String = (bytes[..end].iter())
        .filter(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|b| char::from(*b))
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The specification's test vectors as ddcutil quotes them: requests with
    /// the host address in front, replies as read.
    #[test]
    fn checksums_match_the_specification_vectors() {
        // 6E 51 82 F5 01 -> 0x49: a request with data F5 01.
        assert_eq!(request(&[0xF5, 0x01]), [0x51, 0x82, 0xF5, 0x01, 0x49]);
        // 6E 51 81 B1 -> 0x0F.
        assert_eq!(request(&[0xB1]), [0x51, 0x81, 0xB1, 0x0F]);
        // The reply 6E 82 A1 00 with 0x1D.
        assert_eq!(
            reply(&[0x6E, 0x82, 0xA1, 0x00, 0x1D]).unwrap(),
            Some(&[0xA1, 0x00][..])
        );
        assert!(reply(&[0x6E, 0x82, 0xA1, 0x00, 0x1C]).is_err());
        // The null message 6E 80 with 0xBE.
        assert_eq!(reply(&[0x6E, 0x80, 0xBE]).unwrap(), None);
        assert!(reply(&[0x6E, 0x80, 0xBF]).is_err());
        // A doubled leading 0x6E.
        assert_eq!(reply(&[0x6E, 0x6E, 0x80, 0xBE]).unwrap(), None);
    }

    #[test]
    fn requests_for_input_switching() {
        let get = get_vcp(VCP_INPUT);
        assert_eq!(get[..4], [0x51, 0x82, 0x01, 0x60]);
        assert_eq!(get[4], 0x6E ^ 0x51 ^ 0x82 ^ 0x01 ^ 0x60);
        let set = set_vcp(VCP_INPUT, 0x0011);
        assert_eq!(set[..6], [0x51, 0x84, 0x03, 0x60, 0x00, 0x11]);
        assert_eq!(set[6], 0x6E ^ 0x51 ^ 0x84 ^ 0x03 ^ 0x60 ^ 0x11);
        let caps = capabilities(0x0120);
        assert_eq!(caps[..5], [0x51, 0x83, 0xF3, 0x01, 0x20]);
    }

    fn framed(data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x6E, 0x80 | data.len() as u8];
        bytes.extend_from_slice(data);
        bytes.push(0x50 ^ xor(&bytes));
        bytes
    }

    #[test]
    fn vcp_replies() {
        let data = [0x02, 0x00, 0x60, 0x00, 0x00, 0x12, 0x0F, 0x0F];
        let bytes = framed(&data);
        let value = vcp_value(reply(&bytes).unwrap().unwrap(), VCP_INPUT).unwrap();
        assert_eq!(value.current, 0x0F0F);
        assert_eq!(value.maximum, 0x0012);
        // The low byte counts: 0x0F0F is DisplayPort 1.
        assert!(same_input(value.current, 0x0F));
        assert_eq!(input_name(value.current), "DisplayPort 1");
        let unsupported = [0x02, 0x01, 0x60, 0, 0, 0, 0, 0];
        assert!(vcp_value(&unsupported, VCP_INPUT).is_err());
        let other = [0x02, 0x00, 0x10, 0, 0, 0x64, 0, 0x32];
        assert!(vcp_value(&other, VCP_INPUT).is_err());
        assert!(vcp_value(&data[..7], VCP_INPUT).is_err());
    }

    #[test]
    fn capability_fragments() {
        let data = [&[0xE3, 0x00, 0x20][..], b"(prot(monitor)"].concat();
        assert_eq!(capability_fragment(&data, 0x20).unwrap(), b"(prot(monitor)");
        assert!(capability_fragment(&data, 0).is_err(), "another offset");
        assert_eq!(
            capability_fragment(&[0xE3, 0x01, 0x00], 0x100).unwrap(),
            b""
        );
        assert!(capability_fragment(&[0xE3, 0x00], 0).is_err());
        let long = [&[0xE3, 0, 0][..], &[b'a'; 33]].concat();
        assert!(capability_fragment(&long, 0).is_err());
    }

    #[test]
    fn capabilities_strings_as_monitors_send_them() {
        let dell = "(prot(monitor)type(LCD)model(U2720Q)cmds(01 02 03 07 0C E3 F3)\
                    vcp(02 04 05 08 10 12 14(01 04 05 06 08 09 0B 0C) 16 18 1A 52 60( 0F 11 12 1B) \
                    AA(01 02 04) AC AE B2 B6 C6 C8 C9 D6(01 04 05) DC(00 03 05) DF E0 E1 E2(00 1D) \
                    F0(0C) F1 F2 FD)mswhql(1)asset_eep(40)mccs_ver(2.1))";
        assert_eq!(inputs(dell), [0x0F, 0x11, 0x12, 0x1B]);
        // No spaces between codes, lowercase, no outer parentheses, a
        // trailing NUL.
        assert_eq!(
            vcp_features("type(lcd)vcp(0203(10 00)0405 60(0f10))\0"),
            [
                (0x02, vec![]),
                (0x03, vec![0x10, 0x00]),
                (0x04, vec![]),
                (0x05, vec![]),
                (0x60, vec![0x0F, 0x10]),
            ]
        );
        // Junk before the tag, nested values, a duplicate, a string cut off.
        let odd = "\u{1}xx vcp(60(11 (01 02) 12) 10 60(0F 11) 14(05";
        let features = vcp_features(odd);
        assert_eq!(features[0], (0x10, vec![]));
        assert_eq!(features[1], (0x60, vec![0x11, 0x12, 0x0F]));
        assert_eq!(features[2], (0x14, vec![0x05]));
        // `vcpname(...)` is not the list.
        assert!(vcp_features("vcpname(10(Brightness))").is_empty());
        assert!(inputs("(prot(monitor))").is_empty());
    }

    #[test]
    fn input_names_and_values() {
        assert_eq!(input_name(0x11), "HDMI 1");
        assert_eq!(input_name(0x1B), "input 0x1b");
        for (text, value) in [
            ("hdmi1", 0x11),
            ("HDMI 2", 0x12),
            ("dp1", 0x0F),
            ("DisplayPort 2", 0x10),
            ("27", 27),
            ("0x1b", 0x1B),
            ("0X1B", 0x1B),
        ] {
            assert_eq!(parse_input(text), Some(value), "{text}");
        }
        for text in ["", "hdmi", "0x", "70000", "-1", "usb-c"] {
            assert_eq!(parse_input(text), None, "{text}");
        }
    }

    /// A Dell base block: `DEL`, product 0xA0B1, serial 0x01020304, name
    /// `DELL U2720Q`, serial text `CN0ABC123`.
    fn dell_edid() -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        // D=4, E=5, L=12: 00100 00101 01100.
        let id: u16 = (4 << 10) | (5 << 5) | 12;
        b[8..10].copy_from_slice(&id.to_be_bytes());
        b[10..12].copy_from_slice(&0xA0B1u16.to_le_bytes());
        b[12..16].copy_from_slice(&0x0102_0304u32.to_le_bytes());
        let descriptor = |tag: u8, text: &[u8]| {
            let mut d = vec![0, 0, 0, tag, 0];
            d.extend_from_slice(text);
            d.push(b'\n');
            d.resize(18, b' ');
            d
        };
        b[54..72].copy_from_slice(&[0x01; 18]); // a timing: not a descriptor
        b[72..90].copy_from_slice(&descriptor(0xFF, b"CN0ABC123"));
        b[90..108].copy_from_slice(&descriptor(0xFC, b"DELL U2720Q"));
        b[108..126].copy_from_slice(&descriptor(0xFD, b"ranges"));
        let sum = b[..127].iter().fold(0u8, |a, x| a.wrapping_add(*x));
        b[127] = 0u8.wrapping_sub(sum);
        b
    }

    #[test]
    fn edid_base_block() {
        let bytes = dell_edid();
        let edid = Edid::parse(&bytes).unwrap();
        assert_eq!(edid.manufacturer, "DEL");
        assert_eq!(edid.product, 0xA0B1);
        assert_eq!(edid.serial, 0x0102_0304);
        assert_eq!(edid.name.as_deref(), Some("DELL U2720Q"));
        assert_eq!(edid.serial_text.as_deref(), Some("CN0ABC123"));
        assert_eq!(edid.key(), "DEL-a0b1-CN0ABC123");
        assert_eq!(edid.display_name(), "DELL U2720Q");
        // Extension blocks after the base block are ignored.
        let mut longer = bytes.clone();
        longer.extend_from_slice(&[0xAA; 128]);
        assert_eq!(Edid::parse(&longer).unwrap(), edid);
        // Without the serial text the number counts, then nothing.
        let plain = Edid {
            serial_text: None,
            name: None,
            ..edid
        };
        assert_eq!(plain.key(), "DEL-a0b1-16909060");
        assert_eq!(
            Edid {
                serial: 0,
                ..plain.clone()
            }
            .key(),
            "DEL-a0b1-0"
        );
        assert_eq!(plain.display_name(), "DEL a0b1");

        let mut wrong = bytes.clone();
        wrong[20] ^= 1;
        assert!(Edid::parse(&wrong).is_err(), "checksum");
        let mut headless = bytes.clone();
        headless[0] = 1;
        headless[127] = headless[127].wrapping_sub(1);
        assert!(Edid::parse(&headless).is_err(), "header");
        assert!(Edid::parse(&bytes[..127]).is_err());
    }

    /// xorshift: the same bytes on every run.
    fn noise(seed: &mut u64) -> u8 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed as u8
    }

    #[test]
    fn random_and_truncated_bytes_are_errors_not_panics() {
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        let edid = dell_edid();
        let vcp = framed(&[0x02, 0x00, 0x60, 0x00, 0x00, 0x12, 0x00, 0x11]);
        let caps = framed(&[&[0xE3, 0x00, 0x00][..], b"vcp(60(0F 11))"].concat());
        for round in 0..5000 {
            let len = usize::from(noise(&mut seed)) % 300;
            let mut bytes: Vec<u8> = (0..len).map(|_| noise(&mut seed)).collect();
            // Some start like the real thing, to get past the first checks.
            match round % 4 {
                1 if len > 8 => bytes[..8].copy_from_slice(&edid[..8]),
                2 if len > 1 => bytes[0] = 0x6E,
                _ => {}
            }
            let _ = Edid::parse(&bytes);
            if let Ok(Some(data)) = reply(&bytes) {
                let _ = vcp_value(data, VCP_INPUT);
                let _ = capability_fragment(data, 0);
            }
            let _ = vcp_features(&String::from_utf8_lossy(&bytes));
            let _ = parse_input(&String::from_utf8_lossy(&bytes));
        }
        for real in [&edid, &vcp, &caps] {
            for end in 0..real.len() {
                let _ = Edid::parse(&real[..end]);
                if let Ok(Some(data)) = reply(&real[..end]) {
                    let _ = vcp_value(data, VCP_INPUT);
                    let _ = capability_fragment(data, 0);
                }
            }
        }
        assert_eq!(reply(&vcp).unwrap().map(|d| d.len()), Some(8));
        assert!(reply(&vcp[..vcp.len() - 1]).is_err());
        let fragment = capability_fragment(reply(&caps).unwrap().unwrap(), 0).unwrap();
        assert_eq!(inputs(&String::from_utf8_lossy(fragment)), [0x0F, 0x11]);
    }
}
