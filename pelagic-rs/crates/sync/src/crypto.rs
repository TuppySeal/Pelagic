//! The sync vault's encryption, byte-compatible with sync.py: scrypt(N=2^14, r=8, p=1, 64 bytes) for the key,
//! an HMAC-SHA256 counter-mode keystream with the first 32 key bytes, and an HMAC-SHA256 tag over
//! `"PS1" + nonce + ciphertext` with the last 32 (encrypt-then-MAC). Blob: base64("PS1" + nonce16 + tag32 + ct).
//!
//! HMAC, PBKDF2 and scrypt are written out here on top of RustCrypto's `sha2` (the build is offline-only, so the
//! `hmac`/`scrypt` crates aren't available); they're checked against the RFC 4231 / RFC 7914 test vectors.

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use crate::util;

pub const MAGIC: &[u8] = b"PS1";
pub const SCRYPT_LOG_N: u32 = 14;
pub const SCRYPT_R: usize = 8;
pub const SCRYPT_P: usize = 1;
pub const KEY_LEN: usize = 64;

/// The 64-byte vault key derived from the sync passphrase (stored by the app as hex, like Python's `key.hex()`).
#[derive(Clone, PartialEq, Eq)]
pub struct VaultKey(pub [u8; KEY_LEN]);

impl VaultKey {
    pub fn to_hex(&self) -> String {
        util::hex(&self.0)
    }
    pub fn from_hex(s: &str) -> Option<VaultKey> {
        util::unhex(s)?.try_into().ok().map(VaultKey)
    }
}

impl fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VaultKey(..)")
    }
}

/// Why a vault blob couldn't be opened; Display matches Python's ValueError text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    NotAVault,
    WrongPassphrase,
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            VaultError::NotAVault => "not a Pelagic vault",
            VaultError::WrongPassphrase => "wrong sync passphrase",
        })
    }
}

impl std::error::Error for VaultError {}

// ---------------------------------------------------------------- HMAC / PBKDF2 / scrypt
pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    for p in parts {
        inner.update(p);
    }
    let ih = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(ih);
    outer.finalize().into()
}

pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
    for (i, chunk) in out.chunks_mut(32).enumerate() {
        let idx = (i as u32 + 1).to_be_bytes();
        let mut u = hmac_sha256(password, &[salt, &idx]);
        let mut t = u;
        for _ in 1..rounds {
            u = hmac_sha256(password, &[&u]);
            t.iter_mut().zip(u).for_each(|(a, b)| *a ^= b);
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
}

fn salsa20_8(b: &mut [u32; 16]) {
    let mut x = *b;
    for _ in 0..4 {
        macro_rules! qr {
            ($a:expr, $b:expr, $c:expr, $d:expr) => {
                x[$b] ^= x[$a].wrapping_add(x[$d]).rotate_left(7);
                x[$c] ^= x[$b].wrapping_add(x[$a]).rotate_left(9);
                x[$d] ^= x[$c].wrapping_add(x[$b]).rotate_left(13);
                x[$a] ^= x[$d].wrapping_add(x[$c]).rotate_left(18);
            };
        }
        qr!(0, 4, 8, 12);
        qr!(5, 9, 13, 1);
        qr!(10, 14, 2, 6);
        qr!(15, 3, 7, 11);
        qr!(0, 1, 2, 3);
        qr!(5, 6, 7, 4);
        qr!(10, 11, 8, 9);
        qr!(15, 12, 13, 14);
    }
    for i in 0..16 {
        b[i] = b[i].wrapping_add(x[i]);
    }
}

/// scryptBlockMix on 2r 64-byte blocks (as u32 words).
fn block_mix(b: &[u32], out: &mut [u32], r: usize) {
    let mut x = [0u32; 16];
    x.copy_from_slice(&b[(2 * r - 1) * 16..2 * r * 16]);
    for i in 0..2 * r {
        for j in 0..16 {
            x[j] ^= b[i * 16 + j];
        }
        salsa20_8(&mut x);
        let dst = if i % 2 == 0 { i / 2 } else { r + i / 2 };
        out[dst * 16..dst * 16 + 16].copy_from_slice(&x);
    }
}

fn ro_mix(block: &mut [u8], n: usize, r: usize) {
    let words = 32 * r;
    let mut x: Vec<u32> = block.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let mut v = vec![0u32; words * n];
    let mut tmp = vec![0u32; words];
    for i in 0..n {
        v[i * words..(i + 1) * words].copy_from_slice(&x);
        block_mix(&x, &mut tmp, r);
        std::mem::swap(&mut x, &mut tmp);
    }
    for _ in 0..n {
        let j = (x[(2 * r - 1) * 16] as usize) & (n - 1);
        for k in 0..words {
            x[k] ^= v[j * words + k];
        }
        block_mix(&x, &mut tmp, r);
        std::mem::swap(&mut x, &mut tmp);
    }
    for (c, w) in block.chunks_mut(4).zip(x) {
        c.copy_from_slice(&w.to_le_bytes());
    }
}

/// RFC 7914 scrypt (`hashlib.scrypt`).
pub fn scrypt(password: &[u8], salt: &[u8], log_n: u32, r: usize, p: usize, out: &mut [u8]) {
    let n = 1usize << log_n;
    let mut b = vec![0u8; 128 * r * p];
    pbkdf2_sha256(password, salt, 1, &mut b);
    for chunk in b.chunks_mut(128 * r) {
        ro_mix(chunk, n, r);
    }
    pbkdf2_sha256(password, &b, 1, out);
}

// ---------------------------------------------------------------- the vault
/// `derive_key(passphrase, salt)` in sync.py.
pub fn derive_key(passphrase: &str, salt: &[u8]) -> VaultKey {
    let mut k = [0u8; KEY_LEN];
    scrypt(passphrase.as_bytes(), salt, SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, &mut k);
    VaultKey(k)
}

fn stream(key: &[u8], nonce: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n.div_ceil(32) * 32);
    for i in 0..n.div_ceil(32) as u64 {
        out.extend_from_slice(&hmac_sha256(key, &[nonce, &i.to_be_bytes()]));
    }
    out.truncate(n);
    out
}

pub fn seal(data: &[u8], key: &VaultKey) -> String {
    seal_with_nonce(data, key, &util::random_bytes(16))
}

fn seal_with_nonce(data: &[u8], key: &VaultKey, nonce: &[u8]) -> String {
    let ks = stream(&key.0[..32], nonce, data.len());
    let ct: Vec<u8> = data.iter().zip(ks).map(|(a, b)| a ^ b).collect();
    let tag = hmac_sha256(&key.0[32..], &[MAGIC, nonce, &ct]);
    let mut raw = Vec::with_capacity(51 + ct.len());
    raw.extend_from_slice(MAGIC);
    raw.extend_from_slice(nonce);
    raw.extend_from_slice(&tag);
    raw.extend_from_slice(&ct);
    STANDARD.encode(raw)
}

/// Python's lenient `base64.b64decode` (characters outside the alphabet are skipped).
pub fn b64decode(s: &str) -> Option<Vec<u8>> {
    let clean: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')).collect();
    STANDARD.decode(clean).ok()
}

pub fn b64encode(data: &[u8]) -> String {
    STANDARD.encode(data)
}

pub fn unseal(blob: &str, key: &VaultKey) -> Result<Vec<u8>, VaultError> {
    let raw = b64decode(blob).ok_or(VaultError::NotAVault)?;
    if raw.len() < 51 || &raw[..3] != MAGIC {
        return Err(VaultError::NotAVault);
    }
    let (nonce, tag, ct) = (&raw[3..19], &raw[19..51], &raw[51..]);
    let want = hmac_sha256(&key.0[32..], &[MAGIC, nonce, ct]);
    // constant-time compare
    if tag.iter().zip(want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
        return Err(VaultError::WrongPassphrase);
    }
    let ks = stream(&key.0[..32], nonce, ct.len());
    Ok(ct.iter().zip(ks).map(|(a, b)| a ^ b).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_rfc4231_case2() {
        let mac = hmac_sha256(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(util::hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn scrypt_rfc7914_vectors() {
        let mut out = [0u8; 64];
        scrypt(b"", b"", 4, 1, 1, &mut out);
        assert!(util::hex(&out).starts_with("77d6576238657b203b19ca42c18a0497f16b4844e3074ae8dfdffa3fede21442"));
        scrypt(b"password", b"NaCl", 10, 8, 16, &mut out);
        assert!(util::hex(&out).starts_with("fdbabe1c9d3472007856e7190d01e9fe7c6ad7cbc8237830e77376634b373162"));
    }

    #[test]
    fn deterministic_seal_shape() {
        let key = VaultKey([7u8; 64]);
        let blob = seal_with_nonce(b"hello", &key, &[1u8; 16]);
        let raw = b64decode(&blob).unwrap();
        assert_eq!(&raw[..3], MAGIC);
        assert_eq!(raw.len(), 51 + 5);
        assert_eq!(unseal(&blob, &key).unwrap(), b"hello");
        assert_eq!(unseal(&seal(b"", &key), &key).unwrap(), b"");
    }
}
