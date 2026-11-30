//! Extension gallery (extensions_gallery.py): Pelagic's own extensions, bundled in the binary, installed or removed
//! with one click. Each is an ordinary userscript with the source `pelagic-gallery:<file>`, so it shows up, switches
//! off and can be edited like any other script. A newer bundled version offers an Update.

use std::io;

use crate::meta::{is_newer, parse_meta, plain_site, Meta};
use crate::store::{Extension, Extensions, KIND_USERSCRIPT};

pub const SOURCE: &str = "pelagic-gallery:";

/// Shown order: file, icon, the one line that tells you how to use it, and the bundled code.
pub const CATALOG: &[(&str, &str, &str, &str)] = &[
    ("youtube-enhancer.user.js", "▶", "Options are in the puzzle menu while you're on YouTube.",
     include_str!("../assets/gallery/youtube-enhancer.user.js")),
    ("focus-blocker.user.js", "◎", "Edit the blocked sites and study hours with Manage extensions… → Edit.",
     include_str!("../assets/gallery/focus-blocker.user.js")),
    ("cookie-banner-skipper.user.js", "✕", "Works by itself. Pause it for a site from the puzzle menu.",
     include_str!("../assets/gallery/cookie-banner-skipper.user.js")),
    ("highlighter-notes.user.js", "✎", "Select text to highlight it. Alt+N opens your notes.",
     include_str!("../assets/gallery/highlighter-notes.user.js")),
    ("word-count.user.js", "¶", "Select text or type in a box to count it. Alt+W hides it.",
     include_str!("../assets/gallery/word-count.user.js")),
    ("cite-this-page.user.js", "❝", "Press Alt+C on any page.", include_str!("../assets/gallery/cite-this-page.user.js")),
    ("video-speed.user.js", "»", "D faster, S slower, R back to 1×, Z and X skip 10 seconds.",
     include_str!("../assets/gallery/video-speed.user.js")),
    ("auto-scroll.user.js", "↓", "Alt+S starts and stops. Arrow keys change the speed.",
     include_str!("../assets/gallery/auto-scroll.user.js")),
    ("password-strength.user.js", "✱", "Appears when you make a new password.",
     include_str!("../assets/gallery/password-strength.user.js")),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub file: String,
    pub icon: String,
    pub tip: String,
    pub code: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// "youtube.com" or "Every site".
    pub sites: String,
}

impl Entry {
    pub fn source(&self) -> String {
        format!("{SOURCE}{}", self.file)
    }
    /// The card's grey line: sites · tip.
    pub fn more(&self) -> String {
        [self.sites.as_str(), self.tip.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ")
    }
}

pub fn sites_label(meta: &Meta) -> String {
    let mut shown: Vec<String> = vec![];
    for pat in meta.sites() {
        let plain = plain_site(&pat);
        if plain.is_empty() || plain == "*" || plain.starts_with('*') {
            return "Every site".into();
        }
        if !shown.contains(&plain) {
            shown.push(plain);
        }
    }
    if shown.is_empty() { "Every site".into() } else { shown.join(", ") }
}

pub fn entries() -> Vec<Entry> {
    CATALOG
        .iter()
        .map(|(file, icon, tip, code)| {
            let meta = parse_meta(code);
            Entry {
                file: file.to_string(),
                icon: icon.to_string(),
                tip: tip.to_string(),
                code: code.to_string(),
                name: if meta.name().is_empty() { file.to_string() } else { meta.name().into() },
                description: meta.description().into(),
                version: meta.version().into(),
                sites: sites_label(&meta),
            }
        })
        .collect()
}

pub fn installed<'a>(exts: &'a Extensions, entry: &Entry) -> Option<&'a Extension> {
    let src = entry.source();
    exts.items.iter().find(|e| e.source == src)
}

pub fn has_update(exts: &Extensions, entry: &Entry) -> bool {
    installed(exts, entry).is_some_and(|e| is_newer(&entry.version, &e.version))
}

/// Not installed, or an update is waiting ("Install all" covers these).
pub fn needs_install(exts: &Extensions, entry: &Entry) -> bool {
    installed(exts, entry).is_none() || has_update(exts, entry)
}

/// The card's button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardState {
    Install,
    /// Replaces your copy, including any edits.
    Update,
    Installed,
}

pub fn card_state(exts: &Extensions, entry: &Entry) -> CardState {
    match installed(exts, entry) {
        None => CardState::Install,
        Some(_) if has_update(exts, entry) => CardState::Update,
        Some(_) => CardState::Installed,
    }
}

pub fn install(exts: &mut Extensions, entry: &Entry) -> io::Result<Extension> {
    let id = installed(exts, entry).map(|e| e.id.clone());
    exts.install(&entry.code, &entry.source(), KIND_USERSCRIPT, None, id.as_deref())
}

pub fn uninstall(exts: &mut Extensions, entry: &Entry) -> io::Result<()> {
    if let Some(id) = installed(exts, entry).map(|e| e.id.clone()) {
        exts.remove(&id)?;
    }
    Ok(())
}

/// "Install all": installs or updates every entry that needs it. Returns how many changed.
pub fn install_all(exts: &mut Extensions) -> io::Result<usize> {
    let mut n = 0;
    for e in entries() {
        if needs_install(exts, &e) {
            install(exts, &e)?;
            n += 1;
        }
    }
    Ok(n)
}
