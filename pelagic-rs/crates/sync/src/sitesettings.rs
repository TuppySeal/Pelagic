//! Per-site permission decisions (location, camera, microphone, notifications, clipboard…). In the Python app the
//! Qt engine remembered the answers and sitesettings.py only showed/changed them; the Rust app keeps them itself in
//! `<profile>/site_permissions.json`:
//!
//! ```text
//! {"example.com": {"geolocation": "allow", "notifications": "block"}, …}
//! ```
//!
//! A site is the origin's host (or the whole origin when it has none). "Ask" is the absence of an entry.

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

    /// The decision for `origin` (an address or origin) and `perm`; Ask when nothing is remembered.
    pub fn get(&self, origin: &str, perm: Permission) -> Decision {
        self.sites.get(&site_of(origin)).and_then(|m| m.get(&perm)).copied().unwrap_or(Decision::Ask)
    }

    /// Remember a decision (Ask forgets it) and save.
    pub fn set(&mut self, origin: &str, perm: Permission, decision: Decision) -> io::Result<()> {
        let site = site_of(origin);
        if decision == Decision::Ask {
            if let Some(m) = self.sites.get_mut(&site) {
                m.remove(&perm);
                if m.is_empty() {
                    self.sites.remove(&site);
                }
            }
        } else {
            self.sites.entry(site).or_default().insert(perm, decision);
        }
        self.save()
    }

    /// Forget every choice for a site (it will ask again) and save.
    pub fn reset_site(&mut self, site: &str) -> io::Result<()> {
        if self.sites.remove(site).is_some() || self.sites.remove(&site_of(site)).is_some() {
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
