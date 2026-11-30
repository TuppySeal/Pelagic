//! AI provider API keys: `<profile>/keys.dat`, a JSON object {provider id: key}, encrypted like the other stores.
//! Port of `Store._load_keys/get_key/set_key` in atlasbrowser/store.py. (Profiles that share the first profile's
//! keys simply open the KeyStore of that profile's folder.)

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use crate::encfile::{ReadError, read_json, write_json};
use crate::secretbox::{SecretBox, SecretError};

pub struct KeyStore {
    path: PathBuf,
    sb: Arc<SecretBox>,
    cache: Mutex<Option<Map<String, Value>>>,
}

impl KeyStore {
    pub fn new(root: impl AsRef<Path>, sb: Arc<SecretBox>) -> Self {
        KeyStore { path: root.as_ref().join("keys.dat"), sb, cache: Mutex::new(None) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A locked/missing keyring is an error (never cached, so the next call tries again); a missing or
    /// unreadable file reads as no keys (as in Python).
    fn load<'a>(&self, cache: &'a mut Option<Map<String, Value>>) -> Result<&'a mut Map<String, Value>, SecretError> {
        if cache.is_none() {
            let map = match read_json(&self.sb, &self.path) {
                Ok(Value::Object(m)) => m,
                Err(ReadError::Secret(e @ SecretError::KeyringMissing(_))) => return Err(e),
                _ => Map::new(),
            };
            *cache = Some(map);
        }
        Ok(cache.as_mut().unwrap())
    }

    /// The key for a provider; "" when there is none or the keyring is locked.
    pub fn get_key(&self, pid: &str) -> String {
        let mut c = self.cache.lock().unwrap();
        match self.load(&mut c) {
            Ok(m) => m.get(pid).and_then(Value::as_str).unwrap_or("").to_string(),
            Err(_) => String::new(),
        }
    }

    /// Provider ids that have a key.
    pub fn providers(&self) -> Vec<String> {
        let mut c = self.cache.lock().unwrap();
        self.load(&mut c).map(|m| m.keys().cloned().collect()).unwrap_or_default()
    }

    /// Save (or with an empty key, remove) a provider's key. `Err(KeyringMissing)` when the key is out of reach:
    /// keys.dat is then left untouched.
    pub fn set_key(&self, pid: &str, key: &str) -> Result<(), SecretError> {
        let mut c = self.cache.lock().unwrap();
        let map = self.load(&mut c)?;
        if key.is_empty() {
            map.remove(pid);
        } else {
            map.insert(pid.to_string(), Value::String(key.to_string()));
        }
        let value = Value::Object(map.clone());
        write_json(&self.sb, &self.path, &value)
    }
}
