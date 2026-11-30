//! The encrypted JSON files (keys.dat, passwords.dat, autofill.dat): text file = base64(protect(json utf-8)).

use std::fs;
use std::path::Path;

use crate::secretbox::{SecretBox, SecretError, b64_decode_loose, b64_encode};

/// Why an encrypted file could not be read.
#[derive(Debug)]
pub(crate) enum ReadError {
    Missing,
    Secret(SecretError),
    Other(String),
}

pub(crate) fn read_json(sb: &SecretBox, path: &Path) -> Result<serde_json::Value, ReadError> {
    let text = match fs::read(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ReadError::Missing),
        Err(e) => return Err(ReadError::Other(e.to_string())),
    };
    let raw = b64_decode_loose(&text).map_err(|e| ReadError::Other(e.to_string()))?;
    let plain = sb.unprotect(&raw).map_err(ReadError::Secret)?;
    serde_json::from_slice(&plain).map_err(|e| ReadError::Other(e.to_string()))
}

/// Encrypt and write atomically (a `.tmp` beside it, then rename over).
pub(crate) fn write_json(sb: &SecretBox, path: &Path, value: &serde_json::Value) -> Result<(), SecretError> {
    let plain = serde_json::to_vec(value).map_err(|e| SecretError::Os(e.to_string()))?;
    let raw = sb.protect(&plain)?;
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, b64_encode(&raw)).map_err(|e| SecretError::Os(e.to_string()))?;
    fs::rename(&tmp, path).map_err(|e| SecretError::Os(e.to_string()))
}

pub(crate) fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
