//! The identity key in the Secret Service (gnome-keyring, KWallet's
//! ksecretd, oo7's daemon, KeePassXC; D64), through `oo7`'s D-Bus client: an
//! item of the `default` collection with the attributes
//! `application=workstation-fabric` and `device=<ID>`.
//!
//! It never creates a collection: that asks for a new keyring password. With
//! no provider or no default collection the store is unavailable and the key
//! stays in its file; so it is when the default alias names gnome-keyring's
//! `session` collection, which is never saved. A move pending since this
//! boot stays pending ([`KeyStore::epoch`]). A locked collection is unlocked
//! through the provider's prompt; every call gives up after [`LIMIT`].
//!
//! Verification: against gnome-keyring 50 on a private session bus
//! (`scripts/linux-secret-service-test.sh`), not on a desktop.

use std::collections::HashMap;
use std::time::Duration;

use oo7::dbus::{Collection, Service};
use oo7::zbus;
use wsf_core::DeviceId;
use wsf_core::identity::{KeyBytes, KeyStore, StoreKind};

const PROVIDER: &str = "org.freedesktop.secrets";
const SESSION_COLLECTION: &str = "/org/freedesktop/secrets/collection/session";
/// Changes at each boot: a provider kept a key it read back under another
/// one, so it saved it.
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";
const APPLICATION: &str = "workstation-fabric";
const LABEL: &str = "Workstation Fabric device key";
/// How long a call may take, an unlock prompt included.
const LIMIT: Duration = Duration::from_secs(60);

pub struct SecretService {
    limit: Duration,
}

pub fn key_store(_home: &std::path::Path) -> Option<Box<dyn KeyStore>> {
    Some(Box::new(SecretService { limit: LIMIT }))
}

impl KeyStore for SecretService {
    fn kind(&self) -> StoreKind {
        StoreKind::SecretService
    }

    fn available(&self) -> Result<(), String> {
        self.run(async || default_collection(self.limit).await.map(drop))
    }

    fn put(&self, device: DeviceId, key: &[u8]) -> Result<(), String> {
        self.run(async || {
            unlocked(self.limit)
                .await?
                .create_item(
                    LABEL,
                    &attributes(device),
                    oo7::Secret::blob(key),
                    true,
                    None,
                )
                .await
                .map(drop)
                .map_err(|e| format!("cannot add the key to the default keyring: {e}"))
        })
    }

    fn get(&self, device: DeviceId) -> Result<Option<KeyBytes>, String> {
        self.run(async || {
            let collection = unlocked(self.limit).await?;
            let items = (collection.search_items(&attributes(device)).await)
                .map_err(|e| format!("cannot search the default keyring: {e}"))?;
            let Some(item) = items.first() else {
                return Ok(None);
            };
            let secret = (item.secret().await)
                .map_err(|e| format!("cannot read the key from the default keyring: {e}"))?;
            Ok(Some(KeyBytes::new(secret.as_bytes().to_vec())))
        })
    }

    fn delete(&self, device: DeviceId) -> Result<(), String> {
        self.run(async || {
            let collection = unlocked(self.limit).await?;
            let items = (collection.search_items(&attributes(device)).await)
                .map_err(|e| format!("cannot search the default keyring: {e}"))?;
            for item in items {
                (item.delete(None).await)
                    .map_err(|e| format!("cannot delete the key from the default keyring: {e}"))?;
            }
            Ok(())
        })
    }

    fn epoch(&self) -> Option<String> {
        let id = std::fs::read_to_string(BOOT_ID).ok()?;
        let id = id.trim();
        (!id.is_empty() && !id.contains(char::is_whitespace)).then(|| id.to_string())
    }

    fn needs_epoch(&self) -> bool {
        true
    }
}

impl SecretService {
    /// Runs a call on a thread and runtime of its own (the caller may be
    /// inside a tokio runtime), and gives up after the limit.
    fn run<T: Send>(
        &self,
        call: impl AsyncFnOnce() -> Result<T, String> + Send,
    ) -> Result<T, String> {
        let limit = self.limit;
        let work = move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            runtime.block_on(async {
                tokio::time::timeout(limit, call()).await.map_err(|_| {
                    format!(
                        "the Secret Service did not answer within {} s; an unlock prompt may be waiting",
                        limit.as_secs()
                    )
                })?
            })
        };
        std::thread::scope(|s| s.spawn(work).join())
            .map_err(|_| "the Secret Service call failed".to_string())?
    }
}

fn attributes(device: DeviceId) -> HashMap<&'static str, String> {
    HashMap::from([
        ("application", APPLICATION.to_string()),
        ("device", device.to_string()),
    ])
}

/// The `default` collection, without creating one and without unlocking it.
async fn default_collection(limit: Duration) -> Result<Collection, String> {
    let bus = zbus::connection::Builder::session()
        .method_timeout(limit)
        .build()
        .await
        .map_err(|e| format!("no D-Bus session bus: {e}"))?;
    let dbus = (zbus::fdo::DBusProxy::new(&bus).await).map_err(|e| e.to_string())?;
    let name = zbus::names::BusName::try_from(PROVIDER).map_err(|e| e.to_string())?;
    let owned = (dbus.name_has_owner(name).await).map_err(|e| e.to_string())?;
    if !owned {
        let names = (dbus.list_activatable_names().await).map_err(|e| e.to_string())?;
        if !names.iter().any(|n| n.as_str() == PROVIDER) {
            return Err(format!(
                "no Secret Service provider runs or can start (nothing provides {PROVIDER})"
            ));
        }
    }
    let service = (Service::new_with_connection(&bus).await)
        .map_err(|e| format!("cannot open a Secret Service session: {e}"))?;
    let collection = (service.with_alias(Service::DEFAULT_COLLECTION).await)
        .map_err(|e| format!("cannot find the default keyring: {e}"))?
        .ok_or_else(|| {
            "the Secret Service has no default keyring, and Workstation Fabric does not create one"
                .to_string()
        })?;
    // gnome-keyring's session collection lives in memory until logout.
    if collection.path().as_str() == SESSION_COLLECTION {
        return Err("the default keyring is not saved to disk".into());
    }
    Ok(collection)
}

/// The `default` collection, unlocked through the provider's prompt if it
/// is locked.
async fn unlocked(limit: Duration) -> Result<Collection, String> {
    let collection = default_collection(limit).await?;
    let locked = (collection.is_locked().await).map_err(|e| e.to_string())?;
    if locked {
        (collection.unlock(None).await)
            .map_err(|e| format!("the default keyring stayed locked: {e}"))?;
    }
    Ok(collection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_epoch_is_this_boot() {
        let boot = std::fs::read_to_string(BOOT_ID).unwrap();
        let store = SecretService { limit: LIMIT };
        assert_eq!(store.epoch().as_deref(), Some(boot.trim()));
        assert!(store.needs_epoch());
    }

    /// A prompt nobody answers: the call gives up at the limit. Runs inside
    /// a runtime, as in `Node::start`.
    #[tokio::test]
    async fn a_call_that_never_answers_fails_at_the_limit() {
        let store = SecretService {
            limit: Duration::from_millis(200),
        };
        let start = Instant::now();
        let reason = store
            .run(async || std::future::pending::<Result<(), String>>().await)
            .unwrap_err();
        assert!(reason.contains("did not answer"), "{reason}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// One step of `scripts/linux-secret-service-test.sh`, which runs each
    /// against a private session bus and gnome-keyring in the state the step
    /// names (`WSF_SECRET_SERVICE_STEP`).
    #[test]
    #[ignore = "needs a private Secret Service; run scripts/linux-secret-service-test.sh"]
    fn secret_service_step() {
        if std::env::var_os("WSF_SECRET_SERVICE_TESTS").is_none_or(|v| v != "1") {
            return;
        }
        let step = std::env::var("WSF_SECRET_SERVICE_STEP").unwrap();
        let store = SecretService {
            limit: Duration::from_secs(10),
        };
        let (id, other) = (DeviceId([5; 32]), DeviceId([6; 32]));
        match step.as_str() {
            "absent" => {
                let reason = store.available().unwrap_err();
                assert!(reason.contains(PROVIDER), "{reason}");
            }
            "no-default" => {
                let reason = store.available().unwrap_err();
                assert!(reason.contains("no default keyring"), "{reason}");
            }
            // gnome-keyring's session collection made the default.
            "session-default" => {
                let reason = store.available().unwrap_err();
                assert!(reason.contains("not saved to disk"), "{reason}");
            }
            "put" => {
                store.available().unwrap();
                store.delete(id).unwrap();
                assert!(store.get(id).unwrap().is_none());
                store.put(id, b"first").unwrap();
                store.put(id, b"second").unwrap();
                store.put(other, b"other").unwrap();
                assert_eq!(&*store.get(id).unwrap().unwrap(), b"second");
                store.delete(other).unwrap();
                assert!(store.get(other).unwrap().is_none());
            }
            // After a restart of the daemon.
            "get" => {
                assert_eq!(&*store.get(id).unwrap().unwrap(), b"second");
                store.delete(id).unwrap();
                assert!(store.get(id).unwrap().is_none());
            }
            // A locked keyring and no prompter.
            "locked" => {
                store.available().unwrap();
                let start = Instant::now();
                let reason = store.get(id).unwrap_err();
                assert!(start.elapsed() < Duration::from_secs(15), "{reason}");
                println!("locked: {reason} after {:?}", start.elapsed());
            }
            step => panic!("unknown step {step}"),
        }
    }
}
