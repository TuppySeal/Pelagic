//! Per-site permission decisions (location, camera, microphone, notifications, clipboard…). In the Python app the
//! Qt engine remembered the answers and sitesettings.py only showed/changed them; the Rust app keeps them itself in
//! `<profile>/site_permissions.json`:
//!
//! ```text
//! {"https://example.com": {"geolocation": "allow"}, "http://localhost:8080": {"notifications": "block"}, …}
//! ```
//!
//! A decision belongs to an origin: scheme, host and, when it isn't the scheme's usual one, port. (Earlier files
//! were keyed by host alone; such an entry still counts for that host's https address on the usual port, and nowhere
//! else.) "Ask" is the absence of an entry.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::pyjson;
use crate::util;

pub const FILE: &str = "site_permissions.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    Location,
    Microphone,
    Camera,
    CameraAndMicrophone,
    Notifications,
    Clipboard,
    ScreenSharing,
    ScreenAndAudioSharing,
    PointerLock,
    LocalFonts,
}

impl Permission {
    pub const ALL: [Permission; 10] = [
        Permission::Location,
        Permission::Microphone,
        Permission::Camera,
        Permission::CameraAndMicrophone,
        Permission::Notifications,
        Permission::Clipboard,
        Permission::ScreenSharing,
        Permission::ScreenAndAudioSharing,
        Permission::PointerLock,
        Permission::LocalFonts,
    ];

    /// Key in the JSON file.
    pub fn key(self) -> &'static str {
        match self {
            Permission::Location => "geolocation",
            Permission::Microphone => "microphone",
            Permission::Camera => "camera",
            Permission::CameraAndMicrophone => "camera-microphone",
            Permission::Notifications => "notifications",
            Permission::Clipboard => "clipboard",
            Permission::ScreenSharing => "screen",
            Permission::ScreenAndAudioSharing => "screen-audio",
            Permission::PointerLock => "pointer-lock",
            Permission::LocalFonts => "local-fonts",
        }
    }

    pub fn from_key(k: &str) -> Option<Permission> {
        Self::ALL.into_iter().find(|p| p.key() == k)
    }

    /// Name on the site permissions page.
    pub fn label(self) -> &'static str {
        match self {
            Permission::Location => "Location",
            Permission::Microphone => "Microphone",
            Permission::Camera => "Camera",
            Permission::CameraAndMicrophone => "Camera and microphone",
            Permission::Notifications => "Notifications",
            Permission::Clipboard => "Clipboard",
            Permission::ScreenSharing => "Screen sharing",
            Permission::ScreenAndAudioSharing => "Screen and audio sharing",
            Permission::PointerLock => "Pointer lock",
            Permission::LocalFonts => "Local fonts",
        }
    }

    /// For the prompt "<host> wants to access <phrase>. Allow?" (webview.py); None = never asked, denied outright
    /// (screen sharing is granted and its own picker asks instead).
    pub fn prompt_phrase(self) -> Option<&'static str> {
        match self {
            Permission::Location => Some("your location"),
            Permission::Microphone => Some("your microphone"),
            Permission::Camera => Some("your camera"),
            Permission::CameraAndMicrophone => Some("your camera and microphone"),
            Permission::Notifications => Some("show notifications"),
            Permission::Clipboard => Some("read your clipboard"),
            _ => None,
        }
    }

    /// The prompt text, e.g. "example.com wants to access your location. Allow?".
    pub fn prompt(self, host: &str) -> Option<String> {
        let host = if host.is_empty() { "This page" } else { host };
        self.prompt_phrase().map(|p| format!("{host} wants to access {p}. Allow?"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Block,
    Ask,
}

impl Decision {
    pub const CHOICES: [(&'static str, Decision); 3] =
        [("Allow", Decision::Allow), ("Block", Decision::Block), ("Ask", Decision::Ask)];

    fn key(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Block => "block",
            Decision::Ask => "ask",
        }
    }
}

/// The site an origin/address belongs to: its host, or the whole text when there's none (Python `site_of`).
pub fn site_of(origin: &str) -> String {
    match url::Url::parse(origin) {
        Ok(u) => match u.host_str() {
            Some(h) if !h.is_empty() => h.to_lowercase(),
            _ => origin.to_string(),
        },
        Err(_) => origin.to_string(),
    }
}

/// The origin of an address, as decisions are filed: "https://example.com", "http://localhost:8080". Addresses
/// without one (and text that isn't an address) stand for themselves.
pub fn origin_of(address: &str) -> String {
    match url::Url::parse(address) {
        Ok(u) if u.origin().is_tuple() => u.origin().ascii_serialization(),
        _ => address.to_string(),
    }
}

/// The host-only key of earlier files that still speaks for this origin: https on the usual port only.
fn host_key(origin: &str) -> Option<String> {
    let u = url::Url::parse(origin).ok()?;
    (u.scheme() == "https" && u.port().is_none()).then(|| u.host_str().map(str::to_lowercase)).flatten()
}

/// One site's remembered decisions, for the permissions page.
#[derive(Clone, Debug, PartialEq)]
pub struct SiteEntry {
    pub site: String,
    /// Sorted by label; never contains Ask.
    pub permissions: Vec<(Permission, Decision)>,
}

/// The stored decisions of one profile.
#[derive(Clone, Debug, Default)]
pub struct SitePermissions {
    path: PathBuf,
    sites: BTreeMap<String, BTreeMap<Permission, Decision>>,
}

impl SitePermissions {
    /// Loads `<profile folder>/site_permissions.json` (missing or broken = nothing remembered).
    pub fn load(profile_folder: &Path) -> SitePermissions {
        let path = profile_folder.join(FILE);
        let mut sites: BTreeMap<String, BTreeMap<Permission, Decision>> = BTreeMap::new();
        if let Some(Value::Object(m)) = util::load_json(&path) {
            for (site, perms) in m {
                let Value::Object(perms) = perms else { continue };
                let mut out = BTreeMap::new();
                for (k, v) in perms {
                    let d = match v.as_str() {
                        Some("allow") => Decision::Allow,
                        Some("block") => Decision::Block,
                        _ => continue,
                    };
                    if let Some(p) = Permission::from_key(&k) {
                        out.insert(p, d);
                    }
                }
                if !out.is_empty() {
                    sites.insert(site, out);
                }
            }
        }
        SitePermissions { path, sites }
    }

    pub fn save(&self) -> io::Result<()> {
        let m: Map<String, Value> = self
            .sites
            .iter()
            .map(|(s, perms)| {
                let pm: Map<String, Value> = perms.iter().map(|(p, d)| (p.key().to_string(), d.key().into())).collect();
                (s.clone(), Value::Object(pm))
            })
            .collect();
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        util::atomic_write(&self.path, &pyjson::dumps_indent(&Value::Object(m), 2))
    }

    fn lookup(&self, key: &str, perm: Permission) -> Option<Decision> {
        self.sites.get(key).and_then(|m| m.get(&perm)).copied()
    }

    fn drop_one(&mut self, key: &str, perm: Permission) {
        if let Some(m) = self.sites.get_mut(key) {
            m.remove(&perm);
            if m.is_empty() {
                self.sites.remove(key);
            }
        }
    }

    /// The decision for `origin` (an address or origin) and `perm`; Ask when nothing is remembered.
    pub fn get(&self, origin: &str, perm: Permission) -> Decision {
        let key = origin_of(origin);
        self.lookup(&key, perm)
            .or_else(|| host_key(&key).and_then(|old| self.lookup(&old, perm)))
            .unwrap_or(Decision::Ask)
    }

    /// Remember a decision (Ask forgets it) and save.
    pub fn set(&mut self, origin: &str, perm: Permission, decision: Decision) -> io::Result<()> {
        let key = origin_of(origin);
        if let Some(old) = host_key(&key) {
            self.drop_one(&old, perm); // the new decision replaces what an earlier file said
        }
        if decision == Decision::Ask {
            self.drop_one(&key, perm);
        } else {
            self.sites.entry(key).or_default().insert(perm, decision);
        }
        self.save()
    }

    /// Forget every choice for a listed site, or for an address's origin (it will ask again), and save.
    pub fn reset_site(&mut self, site: &str) -> io::Result<()> {
        let key = origin_of(site);
        let mut removed = self.sites.remove(site).is_some();
        removed |= self.sites.remove(&key).is_some();
        if let Some(old) = host_key(&key) {
            removed |= self.sites.remove(&old).is_some();
        }
        if removed {
            self.save()?;
        }
        Ok(())
    }

    /// Sites (sorted) whose name contains `query` (case-insensitive; "" = all), each with its permissions
    /// sorted by label.
    pub fn list(&self, query: &str) -> Vec<SiteEntry> {
        let q = query.trim().to_lowercase();
        self.sites
            .iter()
            .filter(|(s, _)| q.is_empty() || s.to_lowercase().contains(&q))
            .map(|(s, m)| {
                let mut permissions: Vec<_> = m.iter().map(|(p, d)| (*p, *d)).collect();
                permissions.sort_by_key(|(p, _)| p.label());
                SiteEntry { site: s.clone(), permissions }
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }
}

/// Text shown when nothing is remembered yet.
pub const EMPTY_TEXT: &str = "No sites yet. When a site asks for your camera, location and so on, your answer shows here.";
