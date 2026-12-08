//! The user's own API keys for AI providers, entered in the AI panel or in Settings → AI. They are saved encrypted
//! (vault `keys.dat` in this profile). A key is only ever sent to its provider: Pelagic's pages are told where a key
//! comes from and its last four characters, never the key.

use crate::App;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub fn key_store(root: &Path) -> vault::KeyStore {
    vault::KeyStore::new(root, Arc::new(vault::SecretBox::new(root)))
}

/// A pasted key with the quotes and spaces that tend to come with it removed.
fn clean(key: &str) -> Result<String, String> {
    let key = key.trim().trim_matches(['"', '\'']).trim();
    if key.is_empty() {
        return Err("Paste your API key first.".into());
    }
    if key.len() > 4000 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("That doesn't look like an API key: it should be one unbroken line of text.".into());
    }
    Ok(key.to_string())
}

/// The last four characters, to tell keys apart (nothing for something too short to spare them).
pub fn tail(key: &str) -> String {
    let n = key.chars().count();
    if n < 12 { String::new() } else { key.chars().skip(n - 4).collect() }
}

/// Where a provider's key comes from: `saved` (here), `regular` (the regular Pelagic's), `env` or `none`.
pub fn status(root: &Path, others: Option<&str>, provider: &ai::Provider) -> Value {
    let own = key_store(root).get_key(&provider.id);
    let env = provider.env.iter().find(|v| std::env::var(v).is_ok_and(|k| !k.is_empty()));
    let source = if !own.is_empty() {
        "saved"
    } else if others.is_some_and(|k| !k.is_empty()) {
        "regular"
    } else if env.is_some() {
        "env"
    } else {
        "none"
    };
    json!({"needs": provider.needs_key, "source": source, "tail": tail(&own),
           "env": env.or(provider.env.first()).cloned().unwrap_or_default(), "name": provider.name})
}

impl App {
    fn known_provider(&self, id: &str) -> Result<ai::Provider, String> {
        let cfg = ai::ProviderConfig::from_settings(&self.store.lock().unwrap().settings);
        ai::find_provider(&cfg, id).ok_or_else(|| "Pick an AI provider first.".to_string())
    }

    pub(crate) fn save_api_key(&mut self, id: &str, key: &str) -> Result<(), String> {
        self.known_provider(id)?;
        let key = clean(key)?;
        let root = self.store.lock().unwrap().root.clone();
        key_store(&root).set_key(id, &key).map_err(|e| format!("The key couldn't be saved: {e}"))?;
        if let Ok(mut map) = self.api_keys.lock() {
            map.insert(id.to_string(), key);
        }
        // a first key: use it, unless the selected provider already works
        let selected = self.store.lock().unwrap().get_str("selected");
        let selected = if selected.is_empty() { "gemini".to_string() } else { selected };
        let works = self.known_provider(&selected).is_ok_and(|p| ai::is_configured(self.key_lookup()(&p.id).as_deref(), &p));
        if !works {
            self.store.lock().unwrap().set("selected", json!(id));
        }
        Ok(())
    }

    pub(crate) fn remove_api_key(&mut self, id: &str) -> Result<(), String> {
        let root = self.store.lock().unwrap().root.clone();
        key_store(&root).set_key(id, "").map_err(|e| format!("The key couldn't be removed: {e}"))?;
        // read the keys again: the regular Pelagic may have one for this provider too
        if let Ok(mut map) = self.api_keys.lock() {
            map.clear();
        }
        crate::load_api_keys(&self.api_keys, &root);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_keys_are_cleaned() {
        assert_eq!(clean("  \"sk-abc123\"  ").unwrap(), "sk-abc123");
        assert!(clean("   ").is_err());
        assert!(clean("two words").is_err());
        assert!(clean("line\nbreak").is_err());
    }

    #[test]
    fn only_the_end_of_a_long_key_is_ever_shown() {
        assert_eq!(tail("sk-1234567890abcd"), "abcd");
        assert_eq!(tail("short"), "");
    }

    #[test]
    fn status_never_carries_the_key() {
        let root = std::env::temp_dir().join(format!("pelagic-apikeys-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let provider = ai::find_provider(&ai::ProviderConfig::default(), "openai").unwrap();
        key_store(&root).set_key("openai", "sk-test-secret-value-9876").unwrap();
        let s = status(&root, None, &provider);
        assert_eq!((s["source"].as_str(), s["tail"].as_str()), (Some("saved"), Some("9876")));
        assert!(!s.to_string().contains("secret-value"));
        // on disk it is encrypted
        let disk = std::fs::read(root.join("keys.dat")).unwrap();
        assert!(!String::from_utf8_lossy(&disk).contains("secret-value"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
