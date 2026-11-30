//! A temporary folder removed when dropped (no tempfile crate in the offline cache).
#![allow(dead_code)]
use std::path::{Path, PathBuf};

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn tempdir() -> TempDir {
    let id: String = vault::crypto::random_bytes(8).iter().map(|b| format!("{b:02x}")).collect();
    let p = std::env::temp_dir().join(format!("pelagic_vault_test_{id}"));
    std::fs::create_dir_all(&p).unwrap();
    TempDir(p)
}
