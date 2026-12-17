//! Device identity: Ed25519 key, self-signed certificate and `DeviceId`.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::str::FromStr;

use ring::digest::{SHA256, digest};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use crate::{Error, Result, write_atomic};

/// Shortest accepted device ID prefix in commands.
pub const MIN_PREFIX: usize = 6;
/// Length of the text form of a `DeviceId`.
pub const ID_TEXT_LEN: usize = 52;

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// `SHA-256(certificate DER)`. Text form: lowercase base32 without padding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub [u8; 32]);

impl DeviceId {
    pub fn from_cert(cert_der: &[u8]) -> DeviceId {
        let mut id = [0; 32];
        id.copy_from_slice(digest(&SHA256, cert_der).as_ref());
        DeviceId(id)
    }

    /// First 16 characters of the text form, used as mDNS instance name and
    /// in console output.
    pub fn short(&self) -> String {
        self.to_string()[..16].to_string()
    }

    /// Resolves a text prefix (at least [`MIN_PREFIX`] characters) against a
    /// set of known IDs.
    pub fn resolve_prefix(
        prefix: &str,
        known: impl IntoIterator<Item = DeviceId>,
    ) -> Result<DeviceId> {
        let prefix = prefix.trim().to_ascii_lowercase();
        if prefix.len() < MIN_PREFIX {
            return Err(Error::PrefixTooShort);
        }
        let mut found = None;
        for id in known {
            if id.to_string().starts_with(&prefix) && found != Some(id) {
                if found.is_some() {
                    return Err(Error::AmbiguousPrefix(prefix));
                }
                found = Some(id);
            }
        }
        found.ok_or(Error::UnknownDevice(prefix))
    }
}

pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &byte in data {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// Decodes unpadded lowercase base32. Rejects non-zero trailing bits so each
/// value has exactly one text form.
pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in text.bytes() {
        let value = BASE32.iter().position(|&b| b == c)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    (bits < 5 && buffer & ((1 << bits) - 1) == 0).then_some(out)
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&base32_encode(&self.0))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({})", self.short())
    }
}

impl FromStr for DeviceId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        let invalid = || Error::Protocol(format!("invalid device ID {s:?}"));
        if s.len() != ID_TEXT_LEN {
            return Err(invalid());
        }
        let bytes = base32_decode(s).ok_or_else(invalid)?;
        Ok(DeviceId(bytes.try_into().map_err(|_| invalid())?))
    }
}

impl serde::Serialize for DeviceId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for DeviceId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// This device's key pair and certificate.
pub struct Identity {
    id: DeviceId,
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    pub fn generate() -> Result<Identity> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
            .map_err(|e| Error::Identity(e.to_string()))?;
        let cert = rcgen::CertificateParams::new(vec!["wsf".to_string()])
            .and_then(|params| params.self_signed(&key))
            .map_err(|e| Error::Identity(e.to_string()))?;
        Ok(Identity::from_parts(
            cert.der().to_vec(),
            key.serialize_der(),
        ))
    }

    fn from_parts(cert: Vec<u8>, key: Vec<u8>) -> Identity {
        Identity {
            id: DeviceId::from_cert(&cert),
            cert: CertificateDer::from(cert),
            key: PrivatePkcs8KeyDer::from(key),
        }
    }

    /// Loads `identity.key` and `identity.crt` from `home`, creating them on
    /// first start. An identity is never regenerated: if only one of the two
    /// files exists, this fails instead.
    pub fn load_or_create(home: &Path) -> Result<Identity> {
        let key_path = home.join("identity.key");
        let cert_path = home.join("identity.crt");
        match (read_opt(&key_path)?, read_opt(&cert_path)?) {
            (Some(key), Some(cert)) => {
                let identity = Identity::from_parts(cert, key);
                identity.check()?;
                Ok(identity)
            }
            (None, None) => {
                fs::create_dir_all(home)?;
                let identity = Identity::generate()?;
                write_atomic(&key_path, identity.key.secret_pkcs8_der(), true)?;
                write_atomic(&cert_path, &identity.cert, false)?;
                Ok(identity)
            }
            _ => Err(Error::Identity(format!(
                "{} has only one of identity.key and identity.crt; refusing to create a new identity",
                home.display()
            ))),
        }
    }

    /// Checks that the key parses and belongs to the certificate.
    fn check(&self) -> Result<()> {
        rustls::sign::CertifiedKey::from_der(
            vec![self.cert.clone()],
            self.key_der(),
            &crate::tls::provider(),
        )
        .map(drop)
        .map_err(|e| Error::Identity(format!("identity key and certificate: {e}")))
    }

    pub fn id(&self) -> DeviceId {
        self.id
    }

    pub fn cert(&self) -> &CertificateDer<'static> {
        &self.cert
    }

    pub fn key_der(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key.clone_key())
    }
}

fn read_opt(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_rfc4648_vectors() {
        let vectors = [
            ("", ""),
            ("f", "my"),
            ("fo", "mzxq"),
            ("foo", "mzxw6"),
            ("foob", "mzxw6yq"),
            ("fooba", "mzxw6ytb"),
            ("foobar", "mzxw6ytboi"),
        ];
        for (plain, encoded) in vectors {
            assert_eq!(base32_encode(plain.as_bytes()), encoded);
            assert_eq!(base32_decode(encoded).unwrap(), plain.as_bytes());
        }
        assert_eq!(base32_decode("mz"), None, "non-zero trailing bits");
        assert_eq!(base32_decode("MY"), None, "uppercase");
    }

    #[test]
    fn device_id_known_vector() {
        let id = DeviceId::from_cert(b"abc");
        let text = "xj4bnp4pahh6uqkbidpf3lrceoyagyndsylxvhfucd7wd4qacwwq";
        assert_eq!(id.to_string(), text);
        assert_eq!(text.parse::<DeviceId>().unwrap(), id);
        assert_eq!(id.short(), "xj4bnp4pahh6uqkb");
        assert!("xj4bnp4p".parse::<DeviceId>().is_err());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<DeviceId>(&json).unwrap(), id);
    }

    #[test]
    fn prefix_resolution() {
        let a = DeviceId([0; 32]); // "aaaa..."
        let mut b_bytes = [0; 32];
        b_bytes[4] = 0xff; // "aaaaaa" then differs
        let b = DeviceId(b_bytes);
        let ids = [a, b];
        assert_eq!(DeviceId::resolve_prefix("aaaaaaa", ids).unwrap(), a);
        assert_eq!(
            DeviceId::resolve_prefix(&b.to_string()[..10], ids).unwrap(),
            b
        );
        assert!(matches!(
            DeviceId::resolve_prefix("aaaaaa", ids),
            Err(Error::AmbiguousPrefix(_))
        ));
        assert!(matches!(
            DeviceId::resolve_prefix("aaaa", ids),
            Err(Error::PrefixTooShort)
        ));
        assert!(matches!(
            DeviceId::resolve_prefix("zzzzzz", ids),
            Err(Error::UnknownDevice(_))
        ));
    }

    #[test]
    fn identity_persists_and_reloads() {
        let home = crate::temp_dir("identity");
        let first = Identity::load_or_create(&home).unwrap();
        let second = Identity::load_or_create(&home).unwrap();
        assert_eq!(first.id(), second.id());
        assert_eq!(first.id(), DeviceId::from_cert(first.cert()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(home.join("identity.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        fs::remove_file(home.join("identity.crt")).unwrap();
        assert!(matches!(
            Identity::load_or_create(&home),
            Err(Error::Identity(_))
        ));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn mismatched_key_is_rejected() {
        let home = crate::temp_dir("mismatch");
        Identity::load_or_create(&home).unwrap();
        let other = Identity::generate().unwrap();
        fs::write(home.join("identity.crt"), other.cert()).unwrap();
        assert!(matches!(
            Identity::load_or_create(&home),
            Err(Error::Identity(_))
        ));
        fs::remove_dir_all(home).unwrap();
    }
}
