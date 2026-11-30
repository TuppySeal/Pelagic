//! Encryption for what Pelagic saves on this computer: API keys (keys.dat), passwords (passwords.dat) and
//! addresses and cards (autofill.dat). Port of `atlasbrowser/secretbox.py`, byte-compatible with it.
//!
//! Windows: DPAPI, tied to the Windows account (description "AtlasBrowser", no entropy, flags 0 — exactly what the
//! Python app used, so blobs it wrote decrypt here and vice versa).
//!
//! Elsewhere: the sync vault's encrypt-then-MAC cipher ([`seal`]/[`unseal`], "PS1" magic) with a random 64-byte
//! key. The key lives in the system keyring (service "Pelagic", user "secretbox key", value = base64 of the key),
//! or, when `PELAGIC_PASSWORD_STORE=basic`, in `<data folder>/secretbox.key` (base64, mode 600). Which one was used
//! is remembered in `<data folder>/secretbox.backend` ("keyring" or "file"), so a keyring that is locked or missing
//! later never makes Pelagic start over with a new key.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;

use crate::crypto::{ct_eq, hmac_sha256};

pub const KEYRING_SERVICE: &str = "Pelagic";
pub const KEYRING_USER: &str = "secretbox key";
const MAGIC: &[u8; 3] = b"PS1";

const NO_KEYRING: &str = "No system keyring was found, so Pelagic won't save passwords, cards or API keys. Install and \
start GNOME Keyring or KWallet, or start Pelagic with PELAGIC_PASSWORD_STORE=basic to keep the key in a file only your \
user can read.";

/// Why a secret could not be protected or read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    /// The key is out of reach (no keyring, locked keyring, missing key file). Python's `KeyringMissing`.
    /// Never overwrite an existing encrypted file after this.
    KeyringMissing(String),
    /// Wrong key, damaged or tampered data (Python's ValueError from `unseal`).
    Invalid(String),
    /// DPAPI or file-system failure.
    Os(String),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretError::KeyringMissing(s) | SecretError::Invalid(s) | SecretError::Os(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for SecretError {}

/// A system keyring (Secret Service etc.). Tests supply an in-memory fake; the real one is [`SystemKeyring`].
pub trait KeyringBackend: Send + Sync {
    /// A real backend exists (Python: `keyring.get_keyring()` is not the fail/null backend). Must not unlock anything.
    fn present(&self) -> bool;
    /// The stored value for (KEYRING_SERVICE, KEYRING_USER); Ok(None) when there is none. Err when locked/broken.
    fn get(&self) -> Result<Option<String>, String>;
    fn set(&self, value: &str) -> Result<(), String>;
}

// ---------------------------------------------------------------- cipher (sync.py seal/unseal)
fn stream(key: &[u8], nonce: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n + 32);
    let mut i: u64 = 0;
    while out.len() < n {
        out.extend_from_slice(&hmac_sha256(key, &[nonce, &i.to_be_bytes()]));
        i += 1;
    }
    out.truncate(n);
    out
}

/// Encrypt-then-MAC with a 64-byte key (first half: HMAC-SHA256 keystream, second half: HMAC-SHA256 tag).
/// Returns base64("PS1" + nonce[16] + tag[32] + ciphertext), as Python's `sync.seal`.
pub fn seal(data: &[u8], key: &[u8]) -> String {
    assert!(key.len() >= 64, "seal needs a 64-byte key");
    let nonce = random_bytes(16);
    let ks = stream(&key[..32], &nonce, data.len());
    let ct: Vec<u8> = data.iter().zip(&ks).map(|(a, b)| a ^ b).collect();
    let tag = hmac_sha256(&key[32..], &[MAGIC, &nonce, &ct]);
    let mut out = Vec::with_capacity(51 + ct.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&tag);
    out.extend_from_slice(&ct);
    B64.encode(out)
}

/// The reverse of [`seal`]. `Invalid("not a Pelagic vault")` / `Invalid("wrong sync passphrase")` like Python.
pub fn unseal(blob: &str, key: &[u8]) -> Result<Vec<u8>, SecretError> {
    let raw = b64_decode_loose(blob.as_bytes()).map_err(|_| SecretError::Invalid("not a Pelagic vault".into()))?;
    unseal_raw(&raw, key)
}

fn unseal_raw(raw: &[u8], key: &[u8]) -> Result<Vec<u8>, SecretError> {
    if key.len() < 64 {
        return Err(SecretError::Invalid("bad key".into()));
    }
    if raw.len() < 51 || &raw[..3] != MAGIC {
        return Err(SecretError::Invalid("not a Pelagic vault".into()));
    }
    let (nonce, tag, ct) = (&raw[3..19], &raw[19..51], &raw[51..]);
    if !ct_eq(tag, &hmac_sha256(&key[32..], &[MAGIC, nonce, ct])) {
        return Err(SecretError::Invalid("wrong sync passphrase".into()));
    }
    let ks = stream(&key[..32], nonce, ct.len());
    Ok(ct.iter().zip(&ks).map(|(a, b)| a ^ b).collect())
}

pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    crate::crypto::random_bytes(n)
}

/// A random id in the format of Python's `uuid.uuid4().hex` (32 lower-case hex digits, version 4).
pub fn new_id() -> String {
    let mut b = random_bytes(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// base64 decoding that, like Python's `b64decode`, ignores whitespace and newlines.
pub(crate) fn b64_decode_loose(s: &[u8]) -> Result<Vec<u8>, base64::DecodeError> {
    let clean: Vec<u8> = s.iter().copied().filter(|c| !c.is_ascii_whitespace()).collect();
    B64.decode(clean)
}

pub(crate) fn b64_encode(b: &[u8]) -> String {
    B64.encode(b)
}

// ---------------------------------------------------------------- the box
enum Mode {
    #[cfg(windows)]
    Dpapi,
    Sealed { keyring: Option<Arc<dyn KeyringBackend>>, prefer_basic: bool },
}

/// Protects secrets for one data folder. Share it (`Arc<SecretBox>`) between the stores of that folder.
pub struct SecretBox {
    root: PathBuf,
    mode: Mode,
    key: Mutex<Option<Vec<u8>>>,
}

impl SecretBox {
    /// The platform's default: DPAPI on Windows; elsewhere the system keyring, or the key file when the
    /// environment variable `PELAGIC_PASSWORD_STORE=basic` is set (read once, here).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        #[cfg(windows)]
        {
            SecretBox { root: root.into(), mode: Mode::Dpapi, key: Mutex::new(None) }
        }
        #[cfg(not(windows))]
        {
            let keyring: Arc<dyn KeyringBackend> = Arc::new(SystemKeyring);
            Self::sealed(root, Some(keyring), env_wants_basic())
        }
    }

    /// The non-Windows scheme on any system (tests, or a future opt-in): `keyring` None means no keyring at all;
    /// `prefer_basic` is what `PELAGIC_PASSWORD_STORE=basic` sets.
    pub fn sealed(root: impl Into<PathBuf>, keyring: Option<Arc<dyn KeyringBackend>>, prefer_basic: bool) -> Self {
        SecretBox { root: root.into(), mode: Mode::Sealed { keyring, prefer_basic }, key: Mutex::new(None) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn uses_dpapi(&self) -> bool {
        match self.mode {
            #[cfg(windows)]
            Mode::Dpapi => true,
            _ => false,
        }
    }

    /// Encrypt. The result is raw bytes; the stores write base64 of it to their .dat files.
    pub fn protect(&self, data: &[u8]) -> Result<Vec<u8>, SecretError> {
        match &self.mode {
            #[cfg(windows)]
            Mode::Dpapi => dpapi::protect(data),
            Mode::Sealed { .. } => {
                let key = self.master_key()?;
                Ok(b64_decode_loose(seal(data, &key).as_bytes()).expect("own base64"))
            }
        }
    }

    pub fn unprotect(&self, raw: &[u8]) -> Result<Vec<u8>, SecretError> {
        match &self.mode {
            #[cfg(windows)]
            Mode::Dpapi => dpapi::unprotect(raw),
            Mode::Sealed { .. } => {
                let first = raw.iter().find(|c| !c.is_ascii_whitespace());
                if matches!(first, Some(b'{') | Some(b'[')) {
                    return Ok(raw.to_vec()); // plain JSON from an early non-Windows build; encrypted on the next save
                }
                let key = self.master_key()?;
                unseal_raw(raw, &key)
            }
        }
    }

    /// "" when secrets can be saved, else why not (without unlocking or creating anything).
    pub fn available(&self) -> String {
        let Mode::Sealed { keyring, prefer_basic } = &self.mode else { return String::new() };
        let used = self.backend_used();
        if used == "file" || (used.is_empty() && *prefer_basic) {
            return String::new();
        }
        if keyring.as_ref().is_none_or(|k| !k.present()) {
            return NO_KEYRING.to_string();
        }
        String::new()
    }

    /// How saved secrets are protected, for notes in the UI ("encrypted with ...").
    pub fn protected_by(&self) -> &'static str {
        let Mode::Sealed { prefer_basic, .. } = &self.mode else { return "your Windows account" };
        let used = match fs::read_to_string(self.backend_file()) {
            Ok(s) => s.trim().to_string(),
            Err(_) => if *prefer_basic { "file".into() } else { "keyring".into() },
        };
        if used == "file" { "a key file only your user can read" } else { "a key in your system keyring" }
    }

    /// Drop the cached key (tests, or after the data folder changes).
    pub fn forget_key(&self) {
        *self.key.lock().unwrap() = None;
    }

    // -- key handling (non-DPAPI)
    fn backend_file(&self) -> PathBuf {
        self.root.join("secretbox.backend")
    }

    fn backend_used(&self) -> String {
        fs::read_to_string(self.backend_file()).map(|s| s.trim().to_string()).unwrap_or_default()
    }

    fn master_key(&self) -> Result<Vec<u8>, SecretError> {
        let mut guard = self.key.lock().unwrap();
        if guard.is_none() {
            *guard = Some(self.load_key()?);
        }
        Ok(guard.clone().unwrap())
    }

    fn keyring_key(&self, keyring: &Option<Arc<dyn KeyringBackend>>, create: bool) -> Result<Option<Vec<u8>>, String> {
        let Some(kr) = keyring.as_ref().filter(|k| k.present()) else { return Ok(None) };
        if let Some(stored) = kr.get()?.filter(|s| !s.is_empty()) {
            return b64_decode_loose(stored.as_bytes()).map(Some).map_err(|e| e.to_string());
        }
        if !create {
            return Ok(None);
        }
        let key = random_bytes(64);
        kr.set(&b64_encode(&key))?;
        Ok(Some(key))
    }

    fn file_key(&self, create: bool) -> Result<Option<Vec<u8>>, SecretError> {
        let path = self.root.join("secretbox.key");
        match fs::read(&path) {
            Ok(b) => return b64_decode_loose(&b).map(Some).map_err(|e| SecretError::Invalid(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
            }
            Err(e) => return Err(SecretError::Os(e.to_string())),
        }
        let key = random_bytes(64);
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        use std::io::Write;
        let mut f = opts.open(&path).map_err(|e| SecretError::Os(e.to_string()))?;
        f.write_all(b64_encode(&key).as_bytes()).map_err(|e| SecretError::Os(e.to_string()))?;
        Ok(Some(key))
    }

    fn load_key(&self) -> Result<Vec<u8>, SecretError> {
        let Mode::Sealed { keyring, prefer_basic } = &self.mode else { unreachable!() };
        let marker = self.backend_file();
        let mut used = self.backend_used();
        let key;
        if used == "keyring" || (used.is_empty() && !*prefer_basic) {
            let k = self.keyring_key(keyring, used.is_empty()).map_err(|e| {
                SecretError::KeyringMissing(format!("The system keyring couldn't be used ({e})."))
            })?;
            key = match k {
                Some(k) => k,
                None if !used.is_empty() => {
                    return Err(SecretError::KeyringMissing(
                        "Pelagic's encryption key is kept in the system keyring, which isn't available right now. \
                         Unlock or start your keyring (GNOME Keyring, KWallet) and try again."
                            .into(),
                    ));
                }
                None => {
                    return Err(SecretError::KeyringMissing(
                        "No system keyring was found, so Pelagic won't save passwords, cards or API keys. Install and \
                         start GNOME Keyring or KWallet, or start Pelagic with PELAGIC_PASSWORD_STORE=basic to keep \
                         the key in a file only your user can read."
                            .into(),
                    ));
                }
            };
        } else {
            key = self.file_key(used.is_empty())?.ok_or_else(|| {
                SecretError::KeyringMissing("Pelagic's encryption key file (secretbox.key) is missing.".into())
            })?;
            if used.is_empty() {
                used = "file".into();
            }
        }
        if !marker.exists() {
            let _ = fs::create_dir_all(&self.root);
            fs::write(&marker, if used == "file" { "file" } else { "keyring" })
                .map_err(|e| SecretError::Os(e.to_string()))?;
        }
        Ok(key)
    }
}

/// `PELAGIC_PASSWORD_STORE=basic` (case-insensitive, trimmed).
pub fn env_wants_basic() -> bool {
    std::env::var("PELAGIC_PASSWORD_STORE").map(|v| v.trim().eq_ignore_ascii_case("basic")).unwrap_or(false)
}

// ---------------------------------------------------------------- the real keyring (not Windows)
/// The system keyring through libsecret's `secret-tool` (Secret Service over D-Bus: GNOME Keyring, KWallet 5.97+,
/// KeePassXC). It looks the key up by the attributes service="Pelagic", username="secretbox key", which is what
/// Python's `keyring` (SecretService backend) wrote, so the key the Python app made is found. On Windows this type
/// reports no keyring (DPAPI is used instead).
pub struct SystemKeyring;

#[cfg(not(windows))]
impl SystemKeyring {
    fn tool() -> std::process::Command {
        let mut c = std::process::Command::new("secret-tool");
        c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        c
    }
}

impl KeyringBackend for SystemKeyring {
    #[cfg(not(windows))]
    fn present(&self) -> bool {
        // Without touching (or unlocking) the keyring: a D-Bus session and secret-tool on PATH.
        let bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty())
            || std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| Path::new(&d).join("bus").exists());
        let tool = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("secret-tool").is_file()));
        bus && tool
    }

    #[cfg(not(windows))]
    fn get(&self) -> Result<Option<String>, String> {
        let out = Self::tool()
            .args(["lookup", "service", KEYRING_SERVICE, "username", KEYRING_USER])
            .output()
            .map_err(|e| e.to_string())?;
        let value = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !value.is_empty() {
            return Ok(Some(value));
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // secret-tool exits 1 with no output when nothing matches; anything on stderr is a real failure
        if err.is_empty() { Ok(None) } else { Err(err) }
    }

    #[cfg(not(windows))]
    fn set(&self, value: &str) -> Result<(), String> {
        use std::io::Write;
        let label = format!("Password for '{KEYRING_USER}' on '{KEYRING_SERVICE}'");
        let mut child = Self::tool()
            .args(["store", "--label", &label, "service", KEYRING_SERVICE, "username", KEYRING_USER])
            .spawn()
            .map_err(|e| e.to_string())?;
        child.stdin.take().unwrap().write_all(value.as_bytes()).map_err(|e| e.to_string())?;
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
    }

    #[cfg(windows)]
    fn present(&self) -> bool {
        false
    }

    #[cfg(windows)]
    fn get(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    #[cfg(windows)]
    fn set(&self, _value: &str) -> Result<(), String> {
        Err("no system keyring on Windows (DPAPI is used instead)".into())
    }
}

// ---------------------------------------------------------------- Windows DPAPI
#[cfg(windows)]
mod dpapi {
    use super::SecretError;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData};
    use windows::core::w;

    fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe {
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        }
        v
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, SecretError> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptProtectData(&input, w!("AtlasBrowser"), None, None, None, 0, &mut out) }
            .map_err(|e| SecretError::Os(format!("DPAPI: {e}")))?;
        Ok(take(out))
    }

    pub fn unprotect(raw: &[u8]) -> Result<Vec<u8>, SecretError> {
        let input = CRYPT_INTEGER_BLOB { cbData: raw.len() as u32, pbData: raw.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptUnprotectData(&input, None, None, None, None, 0, &mut out) }
            .map_err(|e| SecretError::Os(format!("DPAPI: {e}")))?;
        Ok(take(out))
    }
}
