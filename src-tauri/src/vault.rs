//! The secrets of apps added from a file: one encrypted file per app, with the key in the macOS Keychain or the
//! Windows Credential Manager. (Each secret in the key store itself would not fit: Windows allows 2,560 bytes.)
//!
//! A missing key is only created when nothing was encrypted yet. Otherwise the saved secrets cannot be read, and a
//! new key would hide that: the person is told to enter them again.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

const SERVICE: &str = "ca.tech-fa.buho";
const ACCOUNT: &str = "apps-key";
const HEADER: &[u8] = b"buho1";
const NONCE: usize = 24;
pub const FILE_NAME: &str = "secrets";

pub type Secrets = BTreeMap<String, String>;

pub trait KeyStore: Send + Sync {
    /// None: the store works and has no key.
    fn read(&self) -> Result<Option<String>, String>;
    fn write(&self, value: &str) -> Result<(), String>;
}

pub struct SystemKeyStore;

impl SystemKeyStore {
    fn entry() -> Result<keyring::Entry, String> {
        // Elsewhere the keyring crate keeps keys in memory only, and every secret would be lost on quitting.
        if !cfg!(any(target_os = "macos", windows)) {
            return Err("Buho can keep app secrets on macOS and Windows only.".into());
        }
        keyring::Entry::new(SERVICE, ACCOUNT).map_err(|err| store_error(&err))
    }
}

fn store_error(err: &keyring::Error) -> String {
    format!("Buho could not use this computer's password store: {err}")
}

impl KeyStore for SystemKeyStore {
    fn read(&self) -> Result<Option<String>, String> {
        match Self::entry()?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(store_error(&err)),
        }
    }

    fn write(&self, value: &str) -> Result<(), String> {
        Self::entry()?.set_password(value).map_err(|err| store_error(&err))
    }
}

pub struct Vault {
    store: Box<dyn KeyStore>,
    /// Kept after the first use, so the system asks at most once while Buho is open.
    key: Mutex<Option<[u8; 32]>>,
}

impl Vault {
    pub fn new(store: Box<dyn KeyStore>) -> Self {
        Self { store, key: Mutex::new(None) }
    }

    /// `apps_dir` holds every app's folder: an encrypted file in any of them means a key must exist already.
    fn cipher(&self, apps_dir: &Path) -> Result<XChaCha20Poly1305, String> {
        let mut slot = self.key.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_none() {
            let engine = base64::engine::general_purpose::STANDARD;
            *slot = Some(match self.store.read()? {
                Some(text) => engine
                    .decode(text.trim())
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or("Buho's key in this computer's password store is damaged.")?,
                None if any_encrypted(apps_dir) => {
                    return Err("The key for your saved app secrets is missing from this computer's password store. \
                                Remove the app and add it again, then enter its secrets."
                        .into());
                }
                None => {
                    let key: [u8; 32] = random_bytes()?;
                    self.store.write(&engine.encode(key))?;
                    key
                }
            });
        }
        let key = slot.as_ref().ok_or("Buho has no key.")?;
        Ok(XChaCha20Poly1305::new(key.into()))
    }

    pub fn load(&self, apps_dir: &Path, app: &str) -> Result<Secrets, String> {
        let path = file(apps_dir, app);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Secrets::new()),
            Err(err) => return Err(format!("Could not read the saved secrets: {err}")),
        };
        let unreadable = || "The saved secrets of this app cannot be read. Remove the app and add it again, then enter its secrets.".to_string();
        let sealed = bytes.strip_prefix(HEADER).filter(|rest| rest.len() > NONCE).ok_or_else(unreadable)?;
        let (nonce, sealed) = sealed.split_at(NONCE);
        let plain = self
            .cipher(apps_dir)?
            // The app's id is part of what is checked, so one app's file cannot stand in for another's.
            .decrypt(XNonce::from_slice(nonce), Payload { msg: sealed, aad: app.as_bytes() })
            .map_err(|_| unreadable())?;
        serde_json::from_slice(&plain).map_err(|_| unreadable())
    }

    pub fn save(&self, apps_dir: &Path, app: &str, secrets: &Secrets) -> Result<(), String> {
        let path = file(apps_dir, app);
        if secrets.is_empty() {
            return match fs::remove_file(&path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.to_string()),
                _ => Ok(()),
            };
        }
        let cipher = self.cipher(apps_dir)?;
        let nonce: [u8; NONCE] = random_bytes()?;
        let plain = serde_json::to_vec(secrets).map_err(|err| err.to_string())?;
        let sealed = cipher
            .encrypt(XNonce::from_slice(&nonce), Payload { msg: &plain, aad: app.as_bytes() })
            .map_err(|_| "Could not encrypt the secrets.".to_string())?;
        crate::apps::write_file(&path, &[HEADER, &nonce, &sealed].concat())
    }
}

fn file(apps_dir: &Path, app: &str) -> PathBuf {
    apps_dir.join(app).join(FILE_NAME)
}

fn any_encrypted(apps_dir: &Path) -> bool {
    fs::read_dir(apps_dir)
        .map(|entries| entries.flatten().any(|entry| entry.path().join(FILE_NAME).is_file()))
        .unwrap_or(false)
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|err| format!("This computer gave no random numbers: {err}"))?;
    Ok(bytes)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    pub struct MemoryStore(pub Arc<Mutex<Option<String>>>);

    impl KeyStore for MemoryStore {
        fn read(&self) -> Result<Option<String>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, value: &str) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(value.into());
            Ok(())
        }
    }

    struct Locked;
    impl KeyStore for Locked {
        fn read(&self) -> Result<Option<String>, String> {
            Err("locked".into())
        }
        fn write(&self, _: &str) -> Result<(), String> {
            panic!("a key that could not be read must not be replaced")
        }
    }

    fn secrets() -> Secrets {
        Secrets::from([("token".to_string(), "s3cret-value\nline two".to_string())])
    }

    #[test]
    fn secrets_come_back_and_are_not_readable_on_disk() {
        let dir = crate::apps::tests::temp_dir("vault");
        let store = MemoryStore::default();
        Vault::new(Box::new(store.clone())).save(&dir, "one", &secrets()).unwrap();
        let raw = fs::read(dir.join("one/secrets")).unwrap();
        assert!(!raw.windows(6).any(|part| part == b"s3cret"));
        // A new Buho, with the same key store.
        let vault = Vault::new(Box::new(store));
        assert_eq!(vault.load(&dir, "one").unwrap(), secrets());
        assert!(vault.load(&dir, "two").unwrap().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(dir.join("one/secrets")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        vault.save(&dir, "one", &Secrets::new()).unwrap();
        assert!(!dir.join("one/secrets").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_changed_or_moved_file_is_refused() {
        let dir = crate::apps::tests::temp_dir("vault-moved");
        let vault = Vault::new(Box::new(MemoryStore::default()));
        vault.save(&dir, "one", &secrets()).unwrap();
        let raw = fs::read(dir.join("one/secrets")).unwrap();
        crate::apps::write_file(&dir.join("two/secrets"), &raw).unwrap();
        assert!(vault.load(&dir, "two").is_err());
        let mut changed = raw;
        *changed.last_mut().unwrap() ^= 1;
        fs::write(dir.join("one/secrets"), changed).unwrap();
        assert!(vault.load(&dir, "one").is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_lost_or_locked_key_is_never_replaced() {
        let dir = crate::apps::tests::temp_dir("vault-lost");
        Vault::new(Box::new(MemoryStore::default())).save(&dir, "one", &secrets()).unwrap();
        let empty = MemoryStore::default();
        let vault = Vault::new(Box::new(empty.clone()));
        assert!(vault.load(&dir, "one").unwrap_err().contains("missing"));
        assert!(vault.save(&dir, "two", &secrets()).is_err());
        assert!(empty.0.lock().unwrap().is_none());
        assert!(Vault::new(Box::new(Locked)).save(&dir, "one", &secrets()).is_err());
        let _ = fs::remove_dir_all(dir);
    }
}
