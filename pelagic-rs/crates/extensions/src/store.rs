//! One profile's extensions (extensions.py `Extensions`): `<profile>/extensions/index.json` plus `<id>.user.js` and
//! an optional `<id>.requires.json` per extension. Same files and fields as the Python app, so either can read them.
//!
//! index.json: a JSON array of
//! `{"id": "12 hex", "enabled": bool, "installed": unix secs, "name", "description", "version",
//!   "kind": "userscript"|"style"|"custom", "source": url or "pelagic:darkmode" or "pelagic-gallery:<file>" or "",
//!   "sites": [match/include patterns], "updated": unix secs}`. Unknown fields are kept.
//! <id>.requires.json: a JSON object `{ "<@require url>": "<code>", … }`, in `@require` order.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::darkmode;
use crate::matching::{Matcher, injectable_url};
use crate::meta::{RunAt, header_for, header_range, parse_meta};
use crate::shim::{LOADER, SHIM};

pub const KIND_USERSCRIPT: &str = "userscript";
pub const KIND_STYLE: &str = "style";
pub const KIND_CUSTOM: &str = "custom";

fn yes() -> bool {
    true
}
fn userscript() -> String {
    KIND_USERSCRIPT.into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Extension {
    pub id: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub installed: f64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default = "userscript")]
    pub kind: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub sites: Vec<String>,
    #[serde(default)]
    pub updated: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Extension {
    /// "Style", "Script" or "Userscript", for lists.
    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            KIND_STYLE => "Style",
            KIND_CUSTOM => "Script",
            _ => "Userscript",
        }
    }
    /// The second line in Manage extensions: "Userscript · *://*.youtube.com/*, …" (sites cut at 90 characters).
    pub fn list_line(&self) -> String {
        let sites = if self.sites.is_empty() { "every site".to_string() } else { self.sites.join(", ") };
        let cut: String = sites.chars().take(90).collect();
        format!("{} · {}", self.kind_label(), cut)
    }
}

/// `@require` code, in order: `(url, code)`.
pub type Requires = Vec<(String, String)>;

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    format!("{:012x}", h.finish() & 0xffff_ffff_ffff)
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

/// Reads a JSON object's entries in file order (serde_json's own Map would sort them).
fn ordered_pairs(text: &str) -> Option<Requires> {
    struct Pairs(Requires);
    impl<'de> Deserialize<'de> for Pairs {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> serde::de::Visitor<'de> for V {
                type Value = Pairs;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("an object of strings")
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Pairs, A::Error> {
                    let mut out = Vec::new();
                    while let Some((k, v)) = m.next_entry::<String, Value>()? {
                        out.push((k, v.as_str().unwrap_or("").to_string()));
                    }
                    Ok(Pairs(out))
                }
            }
            d.deserialize_map(V)
        }
    }
    serde_json::from_str::<Pairs>(text).ok().map(|p| p.0)
}

fn pairs_json(reqs: &[(String, String)]) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in reqs.iter().enumerate() {
        if i > 0 {
            out += ", ";
        }
        out += &serde_json::to_string(k).unwrap();
        out += ": ";
        out += &serde_json::to_string(v).unwrap();
    }
    out + "}"
}

/// A script chosen for a page: what [`Extensions::scripts_for`] returns.
#[derive(Debug, Clone, PartialEq)]
pub struct PageScript {
    pub id: String,
    pub run_at: RunAt,
    /// Runs in sub-frames too (no `@noframes`).
    pub frames: bool,
    /// The whole script, ready for `evaluate_script` (shim + @require code + body in one function).
    pub source: String,
}

pub struct Extensions {
    pub folder: PathBuf,
    pub index_path: PathBuf,
    pub items: Vec<Extension>,
    /// The web engine draws pages dark itself: the built-in dark mode injects [`darkmode::native_helper`] instead
    /// of its script's own code (which turns the colours of the whole page and its pictures). Off by default.
    pub native_dark: bool,
}

impl Extensions {
    /// Opens `<root>/extensions` (created if missing). A missing or broken index.json gives an empty list.
    pub fn open(root: &Path) -> Extensions {
        let folder = root.join("extensions");
        let _ = fs::create_dir_all(&folder);
        let index_path = folder.join("index.json");
        let items = fs::read_to_string(&index_path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<Extension>>(&t).ok())
            .unwrap_or_default();
        Extensions { folder, index_path, items, native_dark: false }
    }

    pub fn save(&self) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let text = serde_json::to_string_pretty(&self.items).map_err(io::Error::other)?;
        write_atomic(&self.index_path, text.as_bytes())
    }

    fn file(&self, id: &str, suffix: &str) -> PathBuf {
        self.folder.join(format!("{id}{suffix}"))
    }

    pub fn code(&self, ext: &Extension) -> String {
        fs::read_to_string(self.file(&ext.id, ".user.js")).unwrap_or_default()
    }

    pub fn requires(&self, ext: &Extension) -> Requires {
        fs::read_to_string(self.file(&ext.id, ".requires.json")).ok().and_then(|t| ordered_pairs(&t)).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<&Extension> {
        self.items.iter().find(|e| e.id == id)
    }

    pub fn by_source(&self, source: &str) -> Option<&Extension> {
        if source.is_empty() {
            return None;
        }
        self.items.iter().find(|e| e.source == source)
    }

    /// Installs or replaces a script. It replaces `ext_id` if given, else the one installed from `source_url`.
    /// `requires`: `Some` writes `<id>.requires.json` (an old one is kept when `None`).
    pub fn install(
        &mut self,
        code: &str,
        source_url: &str,
        kind: &str,
        requires: Option<&[(String, String)]>,
        ext_id: Option<&str>,
    ) -> io::Result<Extension> {
        let meta = parse_meta(code);
        let pos = match ext_id {
            Some(id) => self.items.iter().position(|e| e.id == id),
            None if !source_url.is_empty() => self.items.iter().position(|e| e.source == source_url),
            None => None,
        };
        let t = now();
        let mut ext = match pos {
            Some(i) => self.items[i].clone(),
            None => Extension {
                id: new_id(),
                enabled: true,
                installed: t,
                name: String::new(),
                description: String::new(),
                version: String::new(),
                kind: KIND_USERSCRIPT.into(),
                source: String::new(),
                sites: vec![],
                updated: t,
                extra: Map::new(),
            },
        };
        ext.name = if meta.name().is_empty() { "Untitled script".into() } else { meta.name().into() };
        ext.description = meta.description().into();
        ext.version = meta.version().into();
        ext.kind = kind.into();
        if !source_url.is_empty() {
            ext.source = source_url.into();
        }
        ext.sites = meta.sites();
        ext.updated = t;
        fs::create_dir_all(&self.folder)?;
        fs::write(self.file(&ext.id, ".user.js"), code)?;
        if let Some(r) = requires {
            fs::write(self.file(&ext.id, ".requires.json"), pairs_json(r))?;
        }
        match pos {
            Some(i) => self.items[i] = ext.clone(),
            None => self.items.push(ext.clone()),
        }
        self.save()?;
        Ok(ext)
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) -> io::Result<()> {
        if let Some(e) = self.items.iter_mut().find(|e| e.id == id) {
            e.enabled = on;
            self.save()?;
        }
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> io::Result<()> {
        self.items.retain(|e| e.id != id);
        for suffix in [".user.js", ".requires.json"] {
            let _ = fs::remove_file(self.file(id, suffix));
        }
        self.save()
    }

    // -- injection

    /// The script as it runs in a page: its header, then one function with the GM_* shim, its `@require` code and
    /// its body (errors are caught and logged). `dark_off` is the dark mode off list, used only by that extension.
    pub fn build_source(&self, ext: &Extension, dark_off: &[String]) -> String {
        let code = self.code(ext);
        let (header, mut body) = match header_range(&code) {
            Some(r) => (code[r.clone()].to_string(), code[r.end..].to_string()),
            None => (header_for(&ext.name, &["*://*/*".into()], "document-end", ""), code.clone()),
        };
        if self.native_dark && ext.source == darkmode::SOURCE {
            body = darkmode::native_helper(); // (the engine darkens the page)
        }
        let info = serde_json::json!({"name": ext.name, "version": ext.version, "description": ext.description});
        let shim = SHIM.replace("%ID%", &serde_json::to_string(&ext.id).unwrap()).replace("%INFO%", &info.to_string());
        let prelude = if ext.source == darkmode::SOURCE { darkmode::prelude(dark_off) } else { String::new() };
        let reqs: Vec<String> = self.requires(ext).into_iter().map(|(_, c)| c).collect();
        let fail = serde_json::to_string(&format!("[Pelagic] {} failed:", ext.name)).unwrap();
        format!(
            "{header}\n(function () {{\n{shim}\n{prelude}try {{\n{}\n;\n{body}\n}} catch (e) {{ console.error({fail}, e); }}\n}})();\n",
            reqs.join("\n;\n")
        )
    }

    /// Enabled extensions whose patterns match `url` (`top_frame`: false for a sub-frame, which skips @noframes).
    pub fn scripts_for(&self, url: &str, top_frame: bool, dark_off: &[String]) -> Vec<PageScript> {
        if !injectable_url(url) {
            return vec![];
        }
        let mut out = vec![];
        for ext in self.items.iter().filter(|e| e.enabled) {
            let meta = parse_meta(&self.code(ext));
            if (!top_frame && meta.noframes()) || !Matcher::from_meta(&meta).matches(url) {
                continue;
            }
            out.push(PageScript {
                id: ext.id.clone(),
                run_at: meta.run_at(),
                frames: !meta.noframes(),
                source: self.build_source(ext, dark_off),
            });
        }
        out
    }

    fn loader(&self, only: Option<&[String]>, dark_off: &[String]) -> String {
        let mut entries = vec![];
        for ext in self.items.iter().filter(|e| e.enabled) {
            if only.is_some_and(|ids| !ids.contains(&ext.id)) {
                continue;
            }
            let meta = parse_meta(&self.code(ext));
            let m = Matcher::from_meta(&meta);
            let rules = |rs: &[crate::matching::Rule]| {
                serde_json::to_string(&rs.iter().map(|r| [&r.source, &r.flags]).collect::<Vec<_>>()).unwrap()
            };
            entries.push(format!(
                "{{id: {}, frames: {}, runAt: {}, all: {}, inc: {}, exc: {}, run: function () {{\n{}\n}}}}",
                serde_json::to_string(&ext.id).unwrap(),
                !meta.noframes(),
                serde_json::to_string(meta.run_at().as_str()).unwrap(),
                m.everywhere,
                rules(&m.include),
                rules(&m.exclude),
                self.build_source(ext, dark_off)
            ));
        }
        LOADER.replace("%SCRIPTS%", &format!("[\n{}\n]", entries.join(",\n")))
    }

    /// One script for wry's `with_initialization_script` (pass main-frame-only = false): at document start, in every
    /// frame, it picks the enabled extensions that match the page and runs each at its @run-at time. Built from
    /// the extensions as they are now: after a change, new webviews need a new one, and already-open pages pick it up
    /// on their next load only if the app re-registers it. Don't use it for private windows.
    pub fn init_script(&self, dark_off: &[String]) -> String {
        self.loader(None, dark_off)
    }

    /// The same loader for one page (for `evaluate_script` after a navigation): only the scripts matching `url`.
    /// Scripts that already ran in the document are skipped, so it is safe alongside [`Self::init_script`].
    pub fn page_script(&self, url: &str, dark_off: &[String]) -> String {
        let ids: Vec<String> = self.scripts_for(url, true, dark_off).into_iter().map(|s| s.id).collect();
        self.loader(Some(&ids), dark_off)
    }
}

/// Host of an address, lower-case ("" if none).
pub fn url_host(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase())).unwrap_or_default()
}
