//! The identity key in the login keychain (the file-based one, D64): a
//! generic password of the service "Workstation Fabric" whose account is the
//! device ID. Not the data protection keychain, which needs a team ID and a
//! provisioning profile.
//!
//! Verification: type-checked only; no Mac has run it.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use security_framework::base::Error as SecError;
use security_framework::passwords::{
    PasswordOptions, delete_generic_password, generic_password, set_generic_password,
};
use wsf_core::DeviceId;
use wsf_core::identity::{KeyBytes, KeyStore, StoreKind};

const SERVICE: &str = "Workstation Fabric";
/// How long a call may wait, for example on a keychain prompt.
const LIMIT: Duration = Duration::from_secs(60);
const ERR_ITEM_NOT_FOUND: i32 = -25300;
const ERR_INTERACTION_NOT_ALLOWED: i32 = -25308;

pub struct Keychain {
    service: &'static str,
}

pub fn key_store(_home: &std::path::Path) -> Option<Box<dyn KeyStore>> {
    Some(Box::new(Keychain { service: SERVICE }))
}

impl KeyStore for Keychain {
    fn kind(&self) -> StoreKind {
        StoreKind::Keychain
    }

    fn available(&self) -> Result<(), String> {
        Ok(())
    }

    fn put(&self, device: DeviceId, key: &[u8]) -> Result<(), String> {
        let (service, key) = (self.service, KeyBytes::new(key.to_vec()));
        bounded(move || set_generic_password(service, &device.to_string(), &key))?.map_err(describe)
    }

    fn get(&self, device: DeviceId) -> Result<Option<KeyBytes>, String> {
        let service = self.service;
        let found = bounded(move || {
            let options = PasswordOptions::new_generic_password(service, &device.to_string());
            generic_password(options).map(KeyBytes::new)
        })?;
        match found {
            Ok(key) => Ok(Some(key)),
            Err(e) if e.code() == ERR_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(describe(e)),
        }
    }

    fn delete(&self, device: DeviceId) -> Result<(), String> {
        let service = self.service;
        match bounded(move || delete_generic_password(service, &device.to_string()))? {
            Err(e) if e.code() != ERR_ITEM_NOT_FOUND => Err(describe(e)),
            _ => Ok(()),
        }
    }
}

fn describe(e: SecError) -> String {
    if e.code() == ERR_INTERACTION_NOT_ALLOWED {
        "the keychain is locked or asks for permission, and no prompt can show here".into()
    } else {
        format!("{e} ({})", e.code())
    }
}

/// Runs a keychain call on a thread of its own and gives up on it after
/// [`LIMIT`]; a prompt nobody answers must not hold the start forever.
fn bounded<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("wsf-keychain".into())
        .spawn(move || {
            let _ = tx.send(call());
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(LIMIT).map_err(|_| {
        format!(
            "the login keychain did not answer within {} s; a keychain prompt may be waiting",
            LIMIT.as_secs()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds an item to the login keychain of whoever runs it, then deletes
    /// it. May show a keychain prompt.
    #[test]
    #[ignore = "touches the login keychain; set WSF_LIVE_KEYCHAIN_TESTS=1"]
    fn keychain_put_get_delete() {
        if std::env::var_os("WSF_LIVE_KEYCHAIN_TESTS").is_none_or(|v| v != "1") {
            return;
        }
        let store = Keychain {
            service: "Workstation Fabric test",
        };
        let id = DeviceId([9; 32]);
        store.delete(id).unwrap();
        assert!(store.get(id).unwrap().is_none());
        store.put(id, b"first").unwrap();
        store.put(id, b"second").unwrap();
        assert_eq!(&*store.get(id).unwrap().unwrap(), b"second");
        store.delete(id).unwrap();
        assert!(store.get(id).unwrap().is_none());
    }
}
