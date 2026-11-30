//! Port of tests/secretbox_test.py: the non-Windows scheme is forced on any system and the keyring is an in-memory
//! fake, so the real keyring and user profile are never touched.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use vault::secretbox::{KEYRING_SERVICE, KEYRING_USER, seal, unseal};
use vault::crypto::hmac_sha256;
use vault::{KeyStore, KeyringBackend, SecretBox, SecretError};

#[derive(Default)]
struct FakeKeyring {
    items: Mutex<HashMap<(String, String), String>>,
    locked: Mutex<bool>,
}

impl KeyringBackend for FakeKeyring {
    fn present(&self) -> bool {
        true
    }
    fn get(&self) -> Result<Option<String>, String> {
        if *self.locked.lock().unwrap() {
            return Err("keyring is locked".into());
        }
        Ok(self.items.lock().unwrap().get(&(KEYRING_SERVICE.into(), KEYRING_USER.into())).cloned())
    }
    fn set(&self, value: &str) -> Result<(), String> {
        self.items.lock().unwrap().insert((KEYRING_SERVICE.into(), KEYRING_USER.into()), value.into());
        Ok(())
    }
}

fn b64(b: &[u8]) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(b).unwrap()
}

#[cfg(windows)]
#[test]
fn windows_uses_dpapi() {
    let dir = common::tempdir();
    let sb = SecretBox::new(dir.path());
    assert!(sb.uses_dpapi());
    let blob = sb.protect(b"dpapi").unwrap();
    assert_ne!(&blob[..3], b"PS1");
    assert_eq!(sb.unprotect(&blob).unwrap(), b"dpapi");
    assert_eq!(sb.available(), "");
    assert_eq!(sb.protected_by(), "your Windows account");
}

#[test]
fn with_a_keyring() {
    let dir = common::tempdir();
    let kr = Arc::new(FakeKeyring::default());
    let sb = SecretBox::sealed(dir.path(), Some(kr.clone()), false);
    let sealed = sb.protect(br#"{"openai": "sk-test-123"}"#).unwrap();
    assert!(!sealed.windows(11).any(|w| w == b"sk-test-123"), "sealed data is not plain text");
    assert_eq!(sb.unprotect(&sealed).unwrap(), br#"{"openai": "sk-test-123"}"#);
    assert!(kr.items.lock().unwrap().contains_key(&(KEYRING_SERVICE.into(), KEYRING_USER.into())));
    assert!(!dir.path().join("secretbox.key").exists(), "no key file when the keyring is used");
    assert_eq!(std::fs::read_to_string(dir.path().join("secretbox.backend")).unwrap(), "keyring");
    assert!(sb.protected_by().contains("keyring"));
    sb.forget_key();
    assert_eq!(sb.unprotect(&sealed).unwrap(), br#"{"openai": "sk-test-123"}"#, "same key after a restart");
    let mut tampered = sealed.clone();
    *tampered.last_mut().unwrap() ^= 1;
    assert!(matches!(sb.unprotect(&tampered), Err(SecretError::Invalid(_))), "tampering is detected");
    assert_eq!(sb.unprotect(br#"{"a": 1}"#).unwrap(), br#"{"a": 1}"#, "old plain-JSON files still load");
}

#[test]
fn api_keys_and_a_locked_keyring() {
    let dir = common::tempdir();
    let kr = Arc::new(FakeKeyring::default());
    let sb = Arc::new(SecretBox::sealed(dir.path(), Some(kr.clone()), false));
    let store = KeyStore::new(dir.path(), sb.clone());
    store.set_key("openai", "sk-test-abc").unwrap();
    let raw = b64(&std::fs::read(dir.path().join("keys.dat")).unwrap());
    assert!(!raw.windows(11).any(|w| w == b"sk-test-abc"), "keys.dat is encrypted");
    assert_eq!(KeyStore::new(dir.path(), sb.clone()).get_key("openai"), "sk-test-abc");

    sb.forget_key();
    *kr.locked.lock().unwrap() = true;
    let locked = KeyStore::new(dir.path(), sb.clone());
    assert_eq!(locked.get_key("openai"), "", "locked keyring: key reads as empty");
    assert!(matches!(locked.set_key("anthropic", "sk-ant"), Err(SecretError::KeyringMissing(_))));
    *kr.locked.lock().unwrap() = false;
    assert_eq!(KeyStore::new(dir.path(), sb.clone()).get_key("openai"), "sk-test-abc", "nothing was lost");
    locked.set_key("anthropic", "sk-ant").unwrap();
    let both = KeyStore::new(dir.path(), sb.clone());
    assert_eq!(both.get_key("openai"), "sk-test-abc");
    assert_eq!(both.get_key("anthropic"), "sk-ant");
    both.set_key("openai", "").unwrap();
    assert_eq!(KeyStore::new(dir.path(), sb).get_key("openai"), "", "an empty key removes it");
}

#[test]
fn without_a_keyring() {
    let dir = common::tempdir();
    let sb = SecretBox::sealed(dir.path(), None, false);
    assert!(sb.available().contains("keyring"));
    assert!(matches!(sb.protect(b"secret"), Err(SecretError::KeyringMissing(_))));
    assert!(!dir.path().join("secretbox.key").exists());
}

#[test]
fn keyring_gone_later_never_makes_a_new_key() {
    let dir = common::tempdir();
    let kr: Arc<dyn KeyringBackend> = Arc::new(FakeKeyring::default());
    let sealed = SecretBox::sealed(dir.path(), Some(kr), false).protect(b"x").unwrap();
    let gone = SecretBox::sealed(dir.path(), None, false);
    assert!(matches!(gone.unprotect(&sealed), Err(SecretError::KeyringMissing(_))));
    // and it still wouldn't use a key file even when basic is asked for now
    let basic_now = SecretBox::sealed(dir.path(), None, true);
    assert!(matches!(basic_now.unprotect(&sealed), Err(SecretError::KeyringMissing(_))));
    assert!(!dir.path().join("secretbox.key").exists());
}

#[test]
fn basic_key_file() {
    let dir = common::tempdir();
    let sb = SecretBox::sealed(dir.path(), None, true);
    assert_eq!(sb.available(), "");
    let sealed = sb.protect(b"card 4242").unwrap();
    let key_file = dir.path().join("secretbox.key");
    assert!(key_file.exists());
    assert_eq!(std::fs::read_to_string(dir.path().join("secretbox.backend")).unwrap(), "file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(b64(&std::fs::read(&key_file).unwrap()).len(), 64);
    sb.forget_key();
    assert_eq!(sb.unprotect(&sealed).unwrap(), b"card 4242");
    assert!(sb.protected_by().contains("key file"));
    let without_var = SecretBox::sealed(dir.path(), None, false);
    assert_eq!(without_var.unprotect(&sealed).unwrap(), b"card 4242", "basic stays basic without the variable");
    assert_eq!(without_var.available(), "");
}

#[test]
fn seal_format() {
    let key: Vec<u8> = (0u8..64).collect();
    let blob = seal(b"hello world, a bit longer than one 32-byte block of keystream", &key);
    let raw = b64(blob.as_bytes());
    assert_eq!(&raw[..3], b"PS1");
    assert_eq!(raw.len(), 3 + 16 + 32 + 61);
    assert_eq!(unseal(&blob, &key).unwrap(), b"hello world, a bit longer than one 32-byte block of keystream");
    assert_eq!(unseal(&seal(b"", &key), &key).unwrap(), b"");
    let mut other = key.clone();
    other[40] ^= 1;
    assert_eq!(unseal(&blob, &other), Err(SecretError::Invalid("wrong sync passphrase".into())));
    assert_eq!(unseal("AAAA", &key), Err(SecretError::Invalid("not a Pelagic vault".into())));
}

/// A blob made by Python's sync.seal with key bytes 0..63 and nonce bytes 0..15 for b"pelagic":
/// python -c "import base64,hmac,hashlib;k=bytes(range(64));n=bytes(range(16));d=b'pelagic';
///   ks=hmac.new(k[:32],n+(0).to_bytes(8,'big'),hashlib.sha256).digest()[:len(d)];ct=bytes(a^b for a,b in zip(d,ks));
///   t=hmac.new(k[32:],b'PS1'+n+ct,hashlib.sha256).digest();print(base64.b64encode(b'PS1'+n+t+ct).decode())"
/// printed UFMxAAECAwQFBgcICQoLDA0OD9X3NIk+qIntSL1SYxG+jA6P6rYvR3BCwaGZJxObCA7Da0851hlo1Q== (pinned below); it is
/// also rebuilt here from hmac_sha256, so the layout is checked independently of `seal`.
#[test]
fn python_compatible_layout() {
    let k: Vec<u8> = (0u8..64).collect();
    let n: Vec<u8> = (0u8..16).collect();
    let d = b"pelagic";
    let ks = hmac_sha256(&k[..32], &[&n, &0u64.to_be_bytes()]);
    let ct: Vec<u8> = d.iter().zip(ks.iter()).map(|(a, b)| a ^ b).collect();
    let tag = hmac_sha256(&k[32..], &[b"PS1", &n, &ct]);
    let mut raw = b"PS1".to_vec();
    raw.extend(&n);
    raw.extend(tag);
    raw.extend(&ct);
    let blob = base64::engine::general_purpose::STANDARD.encode(raw);
    const FROM_PYTHON: &str = "UFMxAAECAwQFBgcICQoLDA0OD9X3NIk+qIntSL1SYxG+jA6P6rYvR3BCwaGZJxObCA7Da0851hlo1Q==";
    assert_eq!(blob, FROM_PYTHON);
    assert_eq!(unseal(FROM_PYTHON, &k).unwrap(), b"pelagic");
}
