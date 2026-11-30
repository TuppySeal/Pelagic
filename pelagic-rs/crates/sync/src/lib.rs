//! Pelagic's data plumbing without a browser engine, ported from the Python app:
//!
//! - [`sync`]: folder sync through OneDrive/Google Drive/Dropbox (sync.py), same folder format as Python.
//! - [`crypto`]: the passphrase vault used by sync (scrypt + HMAC-SHA256, encrypt-then-MAC).
//! - [`safebrowsing`]: threat lists and the per-profile guard (safebrowsing.py).
//! - [`profiles`]: the profile registry, profiles.json (profiles.py).
//! - [`sitesettings`]: per-site permission decisions (sitesettings.py).
//! - [`pyjson`]: JSON written exactly like Python's `json.dumps`.

pub mod crypto;
mod http;
pub mod profiles;
pub mod pyjson;
pub mod safebrowsing;
pub mod sitesettings;
pub mod sync;
pub mod util;

pub use crypto::{VaultError, VaultKey, derive_key, seal, unseal};
pub use profiles::{DEFAULT_ID, Profile, Profiles};
pub use safebrowsing::{Guard, ThreatKind, ThreatLists, shared_lists};
pub use sitesettings::{Decision, Permission, SitePermissions};
pub use sync::{Bookmark, Collection, FolderSync, HistoryEntry, ReadingItem, SyncConfig, SyncData, SyncReport};
