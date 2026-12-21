//! The identity key under Windows data protection (DPAPI, D64): encrypted
//! for the signed-in user and kept as a blob in the home. Nothing global is
//! written, so a home of its own is a store of its own.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;
use wsf_core::DeviceId;
use wsf_core::identity::{DPAPI_FILE, KeyBytes, KeyStore, StoreKind};

/// Mixed into the encryption so that another program of the same user that
/// calls DPAPI on the blob without it gets nothing (it only raises the bar:
/// the string is not secret).
const ENTROPY: &[u8] = b"Workstation Fabric identity key v1";

pub struct Dpapi {
    blob: PathBuf,
}

pub fn key_store(home: &Path) -> Option<Box<dyn KeyStore>> {
    Some(Box::new(Dpapi {
        blob: home.join(DPAPI_FILE),
    }))
}

impl KeyStore for Dpapi {
    fn kind(&self) -> StoreKind {
        StoreKind::Dpapi
    }

    fn available(&self) -> Result<(), String> {
        Ok(())
    }

    // One blob per home: the device ID needs no key here, and the caller
    // checks what it reads against the certificate.
    fn put(&self, _: DeviceId, key: &[u8]) -> Result<(), String> {
        let blob = protect(key, ENTROPY)?;
        wsf_core::write_atomic(&self.blob, &blob, true).map_err(|e| e.to_string())
    }

    fn get(&self, _: DeviceId) -> Result<Option<KeyBytes>, String> {
        match fs::read(&self.blob) {
            Ok(blob) => unprotect(&blob, ENTROPY).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.blob.display())),
        }
    }

    fn delete(&self, _: DeviceId) -> Result<(), String> {
        match fs::remove_file(&self.blob) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    }
}

fn blob_of(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        // Only read by both calls.
        pbData: data.as_ptr().cast_mut(),
    }
}

/// Copies the output of a DPAPI call and frees it.
fn take(out: CRYPT_INTEGER_BLOB) -> KeyBytes {
    if out.pbData.is_null() {
        return KeyBytes::default();
    }
    let copy = if out.cbData == 0 {
        KeyBytes::default()
    } else {
        // SAFETY: DPAPI returned `cbData` bytes at the non-null `pbData`,
        // allocated with LocalAlloc; they are copied before LocalFree, and
        // nothing else holds the pointer.
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) };
        KeyBytes::new(bytes.to_vec())
    };
    // SAFETY: a non-null pointer DPAPI allocated with LocalAlloc, freed
    // exactly once.
    unsafe { LocalFree(Some(HLOCAL(out.pbData.cast()))) };
    copy
}

fn protect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let (input, extra) = (blob_of(data), blob_of(entropy));
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input blobs point into slices that outlive the call and
    // that DPAPI only reads; `out` is written by DPAPI on success.
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(&extra),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }
    .map_err(|e| format!("cannot encrypt the identity key: {e}"))?;
    Ok(take(out).to_vec())
}

fn unprotect(blob: &[u8], entropy: &[u8]) -> Result<KeyBytes, String> {
    let (input, extra) = (blob_of(blob), blob_of(entropy));
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`; the description is not asked for.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            Some(&extra),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    }
    .map_err(|e| format!("cannot decrypt {DPAPI_FILE} as this user: {e}"))?;
    Ok(take(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(tag: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("wsf-dpapi-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn a_key_round_trips_through_a_blob_in_the_home() {
        let home = temp_home("round");
        let store = key_store(&home).unwrap();
        let id = DeviceId([7; 32]);
        assert!(store.get(id).unwrap().is_none());
        store.put(id, b"secret key bytes").unwrap();
        let blob = fs::read(home.join(DPAPI_FILE)).unwrap();
        assert!(!blob.windows(6).any(|w| w == b"secret"), "encrypted");
        assert_eq!(&*store.get(id).unwrap().unwrap(), b"secret key bytes");
        store.delete(id).unwrap();
        assert!(store.get(id).unwrap().is_none());
        store.delete(id).unwrap();
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_changed_blob_or_other_entropy_does_not_decrypt() {
        let mut blob = protect(b"secret key bytes", ENTROPY).unwrap();
        assert!(unprotect(&blob, b"another program").is_err());
        let last = blob.len() - 1;
        blob[last] ^= 1;
        assert!(unprotect(&blob, ENTROPY).is_err());
    }

    #[test]
    fn an_empty_output_is_an_empty_key() {
        assert!(take(CRYPT_INTEGER_BLOB::default()).is_empty());
        let blob = protect(b"", ENTROPY).unwrap();
        assert!(unprotect(&blob, ENTROPY).unwrap().is_empty());
    }
}
