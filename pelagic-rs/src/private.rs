//! The private window (Ctrl+Shift+N), after `new_private_window` in app.py. It is another Pelagic process with a
//! throw-away profile in the temporary folder: it starts from a copy of the settings and bookmarks (not the history,
//! the passwords, the sign-ins, the tabs of last time), all its pages are InPrivate pages of the web engine, it keeps no
//! history, no session and no window place, runs no extensions, automations or sync, and offers to save no passwords.
//! When it closes, its folder is deleted. The AI keys are read from the profile it was opened from.
//!
//! The environment tells a private process what it is: PELAGIC_PRIVATE=1, PELAGIC_HOME=<its folder> and
//! PELAGIC_PARENT_HOME=<the profile it came from, for the AI keys and the filter lists>.

use crate::App;
use crate::store::Data;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const ENV: &str = "PELAGIC_PRIVATE";
pub const PARENT_ENV: &str = "PELAGIC_PARENT_HOME";
/// The folders in the temporary folder: this word and a random name.
const FOLDER_PREFIX: &str = "pelagic-private-";
const PID_FILE: &str = "private.pid";
/// Settings a private window must not carry over: another place to sync with, and the automations (the window they
/// came from runs those).
const LEFT_BEHIND: [&str; 3] = ["sync_folder", "watchers", "sync_secrets"];

/// This process is a private window.
pub fn is_private() -> bool {
    static PRIVATE: OnceLock<bool> = OnceLock::new();
    *PRIVATE.get_or_init(|| std::env::var(ENV).is_ok_and(|v| !v.is_empty() && v != "0"))
}

/// The profile this private window was opened from.
pub fn parent_home() -> Option<PathBuf> {
    std::env::var_os(PARENT_ENV).filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// The settings a private window starts from: the profile's, without what it must leave behind.
pub fn settings_for_private(settings: &Value) -> Value {
    let mut s = settings.clone();
    if let Some(o) = s.as_object_mut() {
        for k in LEFT_BEHIND {
            o.remove(k);
        }
        // the places and tabs of this profile are not the private window's
        for k in [crate::session::KEY, crate::session::LAYOUT_KEY, crate::session::TITLES_KEY, crate::session::ACTIVE_KEY,
                  crate::session::RUNNING_KEY, crate::session::WINDOW_KEY] {
            o.remove(k);
        }
        o.insert("sync_folder".into(), json!(""));
        o.insert("watchers".into(), json!([]));
    }
    s
}

/// Makes the folder of a new private window, with its copy of the settings and bookmarks. Returns the folder.
fn make_folder(from: &Path) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("{FOLDER_PREFIX}{}", sync::util::random_hex(8)));
    std::fs::create_dir_all(&dir)?;
    let read = |what: Data| std::fs::read(from.join(what.file())).ok();
    if let Some(bytes) = read(Data::Settings) {
        let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).to_string();
        let copy = serde_json::from_str::<Value>(&text).map(|v| settings_for_private(&v)).unwrap_or_else(|_| settings_for_private(&json!({})));
        std::fs::write(dir.join(Data::Settings.file()), serde_json::to_string_pretty(&copy).unwrap_or_default())?;
    } else {
        std::fs::write(dir.join(Data::Settings.file()), serde_json::to_string(&settings_for_private(&json!({}))).unwrap_or_default())?;
    }
    for what in [Data::Bookmarks, Data::Folders] {
        if let Some(bytes) = read(what) {
            std::fs::write(dir.join(what.file()), bytes)?;
        }
    }
    Ok(dir)
}

/// Starts a private window: a new process with its own folder.
fn start_private_process(from: &Path) -> Result<PathBuf, String> {
    let dir = make_folder(from).map_err(|e| format!("couldn't make the private window's folder ({e})"))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.env("PELAGIC_HOME", &dir).env(ENV, "1").env(PARENT_ENV, parent_home().unwrap_or_else(|| from.to_path_buf()));
    // engine switches (a proxy, a DevTools port) belong to this process; the new one applies its own settings
    cmd.env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
    crate::netproxy::clean_child(&mut cmd);
    match crate::resources::spawn_uncapped(&mut cmd, 0) {
        Ok(_) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(format!("couldn't start it ({e})"))
        }
    }
}

impl App {
    /// Ctrl+Shift+N.
    pub(crate) fn open_private_window(&mut self) {
        let root = {
            let mut store = self.store.lock().unwrap();
            store.flush(); // the copy the new window starts from is what is saved
            store.root.clone()
        };
        let from = parent_home().unwrap_or(root);
        if let Err(e) = start_private_process(&from) {
            self.show_infobar("private", &format!("The private window didn't open: {e}."), &[("", "OK")]);
        }
    }

    /// This is a private window that is closing: its folder goes once the web engine has let go of it.
    pub(crate) fn private_exit(&mut self) {
        if !is_private() {
            return;
        }
        let dir = self.store.lock().unwrap().root.clone();
        remove_folder_later(&dir);
    }
}

/// Removes a folder after this process has ended (the web engine still holds files in it for a moment): a hidden
/// helper tries every few seconds for about a minute.
fn remove_folder_later(dir: &Path) {
    // only ever one of our own temporary folders
    if !is_ours(dir) {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let d = dir.display();
        let script = format!("\"for /L %i in (1,1,20) do @if exist \"{d}\" (rmdir /s /q \"{d}\" 2>nul & ping -n 4 127.0.0.1 >nul)\"");
        let _ = std::process::Command::new("cmd").arg("/C").raw_arg(script).creation_flags(CREATE_NO_WINDOW).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("sh").arg("-c")
            .arg(format!("sleep 5; rm -rf '{}'", dir.display())).spawn();
    }
}

/// A folder this module made: in the temporary folder, named with our prefix.
fn is_ours(dir: &Path) -> bool {
    dir.parent().is_some_and(|p| p == std::env::temp_dir())
        && dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(FOLDER_PREFIX) && n.len() > FOLDER_PREFIX.len())
}

/// A private window writes its process number into its folder, so that a later start can tell whether the folder
/// is still in use.
pub fn mark_in_use(dir: &Path) {
    let _ = std::fs::write(dir.join(PID_FILE), std::process::id().to_string());
}

/// Deletes the folders of private windows that ended without cleaning up (a crash, a power cut).
pub fn sweep_old() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if !is_ours(&path) || !path.is_dir() {
            continue;
        }
        let pid = std::fs::read_to_string(path.join(PID_FILE)).ok().and_then(|t| t.trim().parse::<u32>().ok());
        let alive = pid.is_some_and(process_is_running);
        // (a folder without a process number is one that is just being made)
        let young = e.metadata().and_then(|m| m.modified()).ok()
            .is_some_and(|t| t.elapsed().is_ok_and(|age| age < std::time::Duration::from_secs(600)));
        if !alive && !(pid.is_none() && young) {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

#[cfg(windows)]
fn process_is_running(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle opened here is closed here; the exit code is written to a local
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code).is_ok();
        let _ = CloseHandle(h);
        ok && code == 259 // STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn process_is_running(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_window_leaves_some_things_behind() {
        let original = json!({"search_engine": "google", "sync_folder": "D:/sync", "sync_secrets": true, "watchers": [{"id": "x"}],
                              "session": ["https://a.example/"], "running": true, "window_state": {"x": 1}, "adblock": true});
        let copy = settings_for_private(&original);
        assert_eq!(copy["search_engine"], "google", "the settings stay");
        assert_eq!(copy["adblock"], true);
        assert_eq!(copy["sync_folder"], "", "no syncing");
        assert!(copy.get("sync_secrets").is_none());
        assert_eq!(copy["watchers"], json!([]), "no automations");
        for k in ["session", "running", "window_state"] {
            assert!(copy.get(k).is_none(), "{k}");
        }
        assert_eq!(settings_for_private(&json!({}))["watchers"], json!([]), "also from nothing");
    }

    #[test]
    fn only_our_own_folders_are_cleaned_up() {
        let tmp = std::env::temp_dir();
        assert!(is_ours(&tmp.join("pelagic-private-0123abcd")));
        assert!(!is_ours(&tmp.join("pelagic-private-")), "the prefix alone");
        assert!(!is_ours(&tmp.join("someone-elses-folder")));
        assert!(!is_ours(&tmp), "the temporary folder itself");
        assert!(!is_ours(&tmp.join("a").join("pelagic-private-0123abcd")), "not directly in it");
        assert!(!is_ours(Path::new("C:\\Users")));
    }

    #[test]
    fn a_new_folder_has_the_settings_and_bookmarks() {
        let src = std::env::temp_dir().join(format!("pelagic-test-src-{}", sync::util::random_hex(6)));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("settings.json"), r#"{"search_engine":"bing","sync_folder":"X","watchers":[1]}"#).unwrap();
        std::fs::write(src.join("bookmarks.json"), "[]").unwrap();
        std::fs::write(src.join("history.json"), "[1,2,3]").unwrap();
        std::fs::write(src.join("keys.dat"), "secret").unwrap();
        let dir = make_folder(&src).unwrap();
        assert!(is_ours(&dir));
        let settings: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["search_engine"], "bing");
        assert_eq!(settings["sync_folder"], "");
        assert!(dir.join("bookmarks.json").exists());
        assert!(!dir.join("history.json").exists(), "the history stays where it is");
        assert!(!dir.join("keys.dat").exists(), "so do the keys");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn this_process_is_running_and_a_made_up_one_is_not() {
        assert!(process_is_running(std::process::id()));
        assert!(!process_is_running(u32::MAX - 7));
    }
}
