//! Profiles (like Chrome's), port of profiles.py's `Profiles` without Qt: `profiles.json` in the main data folder
//! holds names, colours, the last used profile and folders waiting to be deleted:
//!
//! ```text
//! {"profiles": [{"id": "default", "name": "Personal", "color": "#2FB3B4"}, …], "last": "default", "delete": []}
//! ```
//!
//! The first profile ("default") is the main data folder itself; others live in `<root>/profiles/<id>`.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use crate::pyjson;
use crate::util;

pub const DEFAULT_ID: &str = "default";
pub const DEFAULT_NAME: &str = "Personal";
pub const COLORS: [&str; 7] = ["#2FB3B4", "#2f9e6e", "#e0793a", "#d4497a", "#3a8be0", "#c9a227", "#8a8fa3"];
pub const FILE: &str = "profiles.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub color: String,
    /// Any other fields in the file, kept as they are.
    pub extra: Map<String, Value>,
}

impl Profile {
    /// Fields in file order: id, name, color, then any others.
    fn pairs(&self) -> pyjson::Object {
        let mut obj: pyjson::Object = vec![
            ("id".into(), self.id.clone().into()),
            ("name".into(), self.name.clone().into()),
            ("color".into(), self.color.clone().into()),
        ];
        obj.extend(self.extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        obj
    }

    fn from_value(v: &Value) -> Option<Profile> {
        let m = v.as_object()?;
        let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
        let mut extra = m.clone();
        for k in ["id", "name", "color"] {
            extra.remove(k);
        }
        Some(Profile {
            id: s("id")?,
            name: s("name").unwrap_or_else(|| "Profile".into()),
            color: s("color").unwrap_or_else(|| COLORS[0].into()),
            extra,
        })
    }
}

/// The profile registry.
#[derive(Clone, Debug)]
pub struct Profiles {
    pub root: PathBuf,
    pub items: Vec<Profile>,
    /// The last used profile (opened at start).
    pub last: String,
    /// Profile folders to erase at the next start.
    pub pending_delete: Vec<String>,
}

fn default_profile() -> Profile {
    Profile { id: DEFAULT_ID.into(), name: DEFAULT_NAME.into(), color: COLORS[0].into(), extra: Map::new() }
}

/// Is `pid` safe to use as one folder name under `<root>/profiles` (no separators, no "." or "..")?
fn plain_id(pid: &str) -> bool {
    let mut parts = Path::new(pid).components();
    matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) && !pid.contains(['/', '\\', ':'])
}

impl Profiles {
    /// Loads `<root>/profiles.json` (a missing or broken file means just the first profile).
    pub fn load(root: impl Into<PathBuf>) -> Profiles {
        let root = root.into();
        let data = util::load_json(&root.join(FILE)).unwrap_or(Value::Null);
        let mut items: Vec<Profile> = data
            .get("profiles")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Profile::from_value).collect())
            .unwrap_or_default();
        if items.is_empty() {
            items.push(default_profile());
        }
        let mut last = data.get("last").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_ID).to_string();
        let pending_delete = data
            .get("delete")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        if !items.iter().any(|p| p.id == last) {
            last = DEFAULT_ID.into();
        }
        Profiles { root, items, last, pending_delete }
    }

    pub fn path(&self) -> PathBuf {
        self.root.join(FILE)
    }

    /// Writes profiles.json like Python's `json.dumps(…, indent=2)`.
    pub fn save(&self) -> io::Result<()> {
        // Build the text by hand so each profile keeps its key order (id, name, color, extras).
        let profiles: Vec<String> = self
            .items
            .iter()
            .map(|p| indent_block(&pyjson::dumps_object(&p.pairs(), Some(2)), 4))
            .collect();
        let list = if profiles.is_empty() { "[]".to_string() } else { format!("[\n    {}\n  ]", profiles.join(",\n    ")) };
        let delete = Value::Array(self.pending_delete.iter().map(|s| Value::String(s.clone())).collect());
        let text = format!(
            "{{\n  \"profiles\": {list},\n  \"last\": {},\n  \"delete\": {}\n}}",
            pyjson::dumps(&Value::String(self.last.clone()), false),
            indent_block(&pyjson::dumps_indent(&delete, 2), 2),
        );
        fs::create_dir_all(&self.root)?;
        util::atomic_write(&self.path(), &text)
    }

    pub fn get(&self, pid: &str) -> Option<&Profile> {
        self.items.iter().find(|p| p.id == pid)
    }

    /// The profile's data folder: the main folder for the first profile, else `<root>/profiles/<id>`.
    pub fn folder(&self, pid: &str) -> PathBuf {
        if pid == DEFAULT_ID { self.root.clone() } else { self.root.join("profiles").join(pid) }
    }

    /// True when there's more than one profile (window titles then name the profile).
    pub fn many(&self) -> bool {
        self.items.len() > 1
    }

    /// Adds a profile: blank names become "Profile"; without a colour, the first one not in use.
    pub fn add(&mut self, name: &str, color: Option<&str>) -> io::Result<Profile> {
        let color = match color.filter(|c| !c.is_empty()) {
            Some(c) => c.to_string(),
            None => COLORS
                .iter()
                .find(|c| !self.items.iter().any(|p| p.color == **c))
                .copied()
                .unwrap_or(COLORS[self.items.len() % COLORS.len()])
                .to_string(),
        };
        let name = name.trim();
        let p = Profile {
            id: util::random_hex(10),
            name: if name.is_empty() { "Profile".into() } else { name.into() },
            color,
            extra: Map::new(),
        };
        self.items.push(p.clone());
        self.save()?;
        Ok(p)
    }

    /// Rename and/or recolour (empty values are ignored).
    pub fn update(&mut self, pid: &str, name: Option<&str>, color: Option<&str>) -> io::Result<()> {
        let Some(p) = self.items.iter_mut().find(|p| p.id == pid) else { return Ok(()) };
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            p.name = n.to_string();
        }
        if let Some(c) = color.filter(|c| !c.is_empty()) {
            p.color = c.to_string();
        }
        self.save()
    }

    pub fn set_last(&mut self, pid: &str) -> io::Result<()> {
        if self.get(pid).is_some() && self.last != pid {
            self.last = pid.to_string();
            self.save()?;
        }
        Ok(())
    }

    /// Forget a profile now; its folder is deleted on the next start ([`purge_pending`](Self::purge_pending)),
    /// when no browser engine holds it open. The first profile can't be deleted.
    pub fn remove(&mut self, pid: &str) -> Result<(), String> {
        if pid == DEFAULT_ID {
            return Err("The first profile can't be deleted.".into());
        }
        self.items.retain(|p| p.id != pid);
        if !self.pending_delete.iter().any(|p| p == pid) {
            self.pending_delete.push(pid.to_string());
        }
        if self.last == pid {
            self.last = DEFAULT_ID.into();
        }
        self.save().map_err(|e| e.to_string())
    }

    /// Erases queued profile folders; ones still in use stay queued. Ids that aren't a plain folder name are dropped
    /// without touching the disk.
    pub fn purge_pending(&mut self) -> io::Result<()> {
        let mut left = Vec::new();
        for pid in &self.pending_delete {
            if pid == DEFAULT_ID || !plain_id(pid) {
                continue;
            }
            let folder = self.folder(pid);
            let _ = fs::remove_dir_all(&folder);
            if folder.exists() {
                left.push(pid.clone());
            }
        }
        if left != self.pending_delete {
            self.pending_delete = left;
            self.save()?;
        }
        Ok(())
    }
}

fn indent_block(text: &str, by: usize) -> String {
    let pad = " ".repeat(by);
    text.lines().enumerate().map(|(i, l)| if i == 0 { l.to_string() } else { format!("{pad}{l}") }).collect::<Vec<_>>().join("\n")
}
