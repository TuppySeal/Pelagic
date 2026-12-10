//! "Open with": handing files (and links) to Pelagic, and handing downloads to other apps.
//!
//! - A path given on the command line (what Windows' "Open with" does) or typed into the address bar opens as a file.
//! - When Pelagic is already running, a new launch with files passes them to it and leaves, instead of starting a
//!   second browser on the same profile. The running one listens on this computer only, and only obeys a launch that
//!   knows the secret in `<profile>/instance.json`.
//! - Settings → Open with adds Pelagic to Windows' "Open with" lists and Default apps (this Windows account only).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

/// A path on this computer or network (`C:\…`, `\\server\share\…`) as a file: URL; None for anything else.
pub fn file_url(text: &str) -> Option<String> {
    let t = text.trim();
    // "Copy as path" puts quotes around it
    let t = t.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(t);
    let long_unc = t.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"));
    let t = long_unc.as_deref().unwrap_or_else(|| t.strip_prefix(r"\\?\").unwrap_or(t));
    let b = t.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/') {
        return Some(format!("file:///{}:{}", &t[..1], encode_path(&t[2..])));
    }
    if let Some(rest) = t.strip_prefix(r"\\") {
        let (server, path) = rest.split_once('\\')?;
        let valid = !server.is_empty() && server.chars().all(|c| c.is_alphanumeric() || ".-_".contains(c));
        return valid.then(|| format!("file://{server}/{}", encode_path(path)));
    }
    (cfg!(unix) && t.starts_with('/') && !t.starts_with("//")).then(|| format!("file://{}", encode_path(t)))
}

fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'\\' => out.push('/'),
            b if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b) => out.push(b as char),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// What a command-line argument asks to open: a file (also one named relative to the current folder), or else the
/// argument as it is (an address).
pub fn launch_target(arg: &str) -> String {
    if let Some(url) = file_url(arg) {
        return url;
    }
    if !arg.contains("://")
        && Path::new(arg).is_file()
        && let Ok(full) = std::path::absolute(arg)
        && let Some(url) = file_url(&full.to_string_lossy())
    {
        return url;
    }
    arg.to_string()
}

const INSTANCE_FILE: &str = "instance.json";

struct Instance {
    port: u16,
    token: String,
    pid: u32,
}

fn read_instance(root: &Path) -> Option<Instance> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(root.join(INSTANCE_FILE)).ok()?).ok()?;
    Some(Instance { port: v["port"].as_u64()?.try_into().ok()?, token: v["token"].as_str()?.to_string(),
                    pid: v["pid"].as_u64()?.try_into().ok()? })
}

fn send(to: &Instance, open: &[String]) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], to.port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(500)) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    if !open.is_empty() {
        allow_to_come_forward(to.pid);
    }
    if writeln!(stream, "{}", json!({"token": to.token, "open": open})).is_err() {
        return false;
    }
    let mut reply = String::new();
    BufReader::new(stream.take(64)).read_line(&mut reply).is_ok() && reply.trim() == "opened"
}

/// Hands `targets` to a Pelagic already running on this profile. True if it took them.
pub fn forward(root: &Path, targets: &[String]) -> bool {
    read_instance(root).is_some_and(|i| send(&i, targets))
}

/// Makes this the instance later launches hand their files to, unless a running one already is. False if one is:
/// this isn't the only Pelagic using the profile.
pub fn listen(root: &Path, ui: crate::Ui) -> bool {
    if read_instance(root).is_some_and(|i| send(&i, &[])) {
        return false;
    }
    let Ok(listener) = TcpListener::bind(("127.0.0.1", 0)) else { return true };
    let Ok(address) = listener.local_addr() else { return true };
    let token = sync::util::random_hex(32);
    let info = json!({"port": address.port(), "token": token, "pid": std::process::id()});
    if std::fs::write(root.join(INSTANCE_FILE), info.to_string()).is_err() {
        return true;
    }
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let Ok(copy) = stream.try_clone() else { continue };
            if BufReader::new(copy.take(64 * 1024)).read_line(&mut line).is_err() {
                continue;
            }
            let Some(open) = accept(&line, &token) else { continue };
            if !open.is_empty() {
                ui.run(move |app| app.open_forwarded(open));
            }
            let _ = writeln!(stream, "opened");
        }
    });
    true
}

/// The targets in a message from another launch, if it knows the secret.
fn accept(line: &str, token: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["token"].as_str()? != token {
        return None;
    }
    Some(v["open"].as_array()?.iter().filter_map(|t| t.as_str().map(String::from)).take(50).collect())
}

/// Windows only lets the program the user just started bring a window forward: pass that right on.
fn allow_to_come_forward(_pid: u32) {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(_pid);
    }
}

/// Windows' "How do you want to open this file?" chooser for a file.
pub fn choose_app_for(path: &str) {
    if crate::test_offscreen() {
        eprintln!("[test] open with: {path}"); // automated runs never put a dialog on the desktop
        return;
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
        use windows::Win32::UI::Shell::{OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO, SHOpenWithDialog};
        use windows::core::{HSTRING, PCWSTR};
        let file = HSTRING::from(path);
        // the chooser waits for the user, so it gets a thread of its own
        std::thread::spawn(move || unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let info = OPENASINFO { pcszFile: PCWSTR(file.as_ptr()), pcszClass: PCWSTR::null(),
                                    oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
            let _ = SHOpenWithDialog(None, &info);
            if com.is_ok() {
                CoUninitialize();
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

/// Windows Settings → Default apps, at Pelagic's entry.
pub fn open_default_apps() {
    if crate::test_offscreen() {
        eprintln!("[test] open default apps");
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("ms-settings:defaultapps?registeredAppUser={}", urlencoding::encode(windows_apps::NAME)))
            .spawn();
    }
}

#[cfg(windows)]
pub mod windows_apps {
    //! Pelagic's entries under HKEY_CURRENT_USER, written only when the user asks in Settings.
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteTreeW,
                                           RegGetValueW, RegSetKeyValueW};
    use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
    use windows::core::HSTRING;

    pub const NAME: &str = crate::APP_NAME;
    /// What the app was called before: entries listed under these names are renamed or taken away.
    const OLD_NAMES: &[&str] = &["Pelagic Rust Preview"];
    // (the ids below keep their first spelling, so entries made earlier stay the same entries)
    const FILE_ID: &str = "PelagicRustPreview.File";
    const LINK_ID: &str = "PelagicRustPreview.Link";
    const CLIENT: &str = r"Software\Clients\StartMenuInternet\PelagicRustPreview";
    const REGISTERED: &str = r"Software\RegisteredApplications";
    /// (Markdown and text files open in Pelagic's own readable view: see localfiles.rs)
    pub const FILE_TYPES: &[&str] = &[".htm", ".html", ".shtml", ".xht", ".xhtml", ".mht", ".mhtml", ".pdf", ".svg",
                                      ".webp", ".png", ".jpg", ".jpeg", ".gif", ".md", ".markdown", ".mdown", ".mkd",
                                      ".mkdn", ".txt", ".log"];

    /// Automated tests keep everything under a throwaway key instead.
    fn root() -> String {
        match std::env::var("PELAGIC_TEST_REGISTRY") {
            Ok(k) if crate::test_offscreen() && !k.is_empty() => format!(r"{k}\"),
            _ => String::new(),
        }
    }

    /// (key, value name ("" is the key's default value), text)
    fn entries(exe: &str) -> Vec<(String, String, String)> {
        let mut out: Vec<(String, String, String)> = Vec::new();
        let mut add = |key: String, name: &str, text: String| out.push((key, name.to_string(), text));
        let icon = format!("\"{exe}\",0");
        let open = format!("\"{exe}\" \"%1\"");
        for (id, what) in [(FILE_ID, "Pelagic document"), (LINK_ID, "URL:Web link")] {
            let key = format!(r"Software\Classes\{id}");
            add(key.clone(), "", what.into());
            add(format!(r"{key}\DefaultIcon"), "", icon.clone());
            add(format!(r"{key}\shell\open\command"), "", open.clone());
            add(format!(r"{key}\Application"), "ApplicationName", NAME.into());
            add(format!(r"{key}\Application"), "ApplicationIcon", icon.clone());
        }
        add(format!(r"Software\Classes\{LINK_ID}"), "URL Protocol", String::new());
        add(CLIENT.into(), "", NAME.into());
        add(format!(r"{CLIENT}\DefaultIcon"), "", icon.clone());
        add(format!(r"{CLIENT}\shell\open\command"), "", format!("\"{exe}\""));
        let caps = format!(r"{CLIENT}\Capabilities");
        add(caps.clone(), "ApplicationName", NAME.into());
        add(caps.clone(), "ApplicationDescription", "A web browser with a built-in AI assistant".into());
        add(caps.clone(), "ApplicationIcon", icon.clone());
        add(format!(r"{caps}\StartMenu"), "StartMenuInternet", "PelagicRustPreview".into());
        for protocol in ["http", "https"] {
            add(format!(r"{caps}\URLAssociations"), protocol, LINK_ID.into());
        }
        for ext in FILE_TYPES {
            add(format!(r"{caps}\FileAssociations"), ext, FILE_ID.into());
            // this is what puts Pelagic in the file type's "Open with" list, without taking the type over
            add(format!(r"Software\Classes\{ext}\OpenWithProgids"), FILE_ID, String::new());
        }
        add(REGISTERED.into(), NAME, caps);
        out
    }

    fn this_exe() -> Result<String, String> {
        std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).map_err(|e| e.to_string())
    }

    fn set(key: &str, name: &str, text: &str) -> Result<(), String> {
        let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let result = unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), REG_SZ.0,
                            Some(wide.as_ptr().cast()), (wide.len() * 2) as u32)
        };
        if result == ERROR_SUCCESS { Ok(()) } else { Err(format!("Windows refused to write {key} ({})", result.0)) }
    }

    fn get(key: &str, name: &str) -> Option<String> {
        let mut buffer = vec![0u16; 2048];
        let mut bytes = (buffer.len() * 2) as u32;
        let result = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None,
                         Some(buffer.as_mut_ptr().cast()), Some(&mut bytes))
        };
        if result != ERROR_SUCCESS {
            return None;
        }
        buffer.truncate(bytes as usize / 2);
        Some(String::from_utf16_lossy(&buffer).trim_end_matches('\0').to_string())
    }

    fn changed() {
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    }

    /// Is this copy of Pelagic in the lists?
    pub fn is_added() -> bool {
        let Ok(exe) = this_exe() else { return false };
        get(&format!(r"{}Software\Classes\{FILE_ID}\shell\open\command", root()), "") == Some(format!("\"{exe}\" \"%1\""))
    }

    pub fn add() -> Result<(), String> {
        let root = root();
        for (key, name, text) in entries(&this_exe()?) {
            set(&format!("{root}{key}"), &name, &text)?;
        }
        drop_old_names(&root);
        changed();
        Ok(())
    }

    fn drop_old_names(root: &str) {
        for old in OLD_NAMES {
            unsafe {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{root}{REGISTERED}")), &HSTRING::from(*old));
            }
        }
    }

    /// At start: if the user listed this copy under an earlier name of the app, list it under today's.
    pub fn rename_old_entries() {
        let root = root();
        // an automated test run without its own registry key leaves the real one alone
        if crate::test_offscreen() && root.is_empty() {
            return;
        }
        if is_added() && OLD_NAMES.iter().any(|old| get(&format!("{root}{REGISTERED}"), old).is_some())
            && let Err(e) = add()
        {
            eprintln!("could not rename the \"Open with\" entries: {e}");
        }
    }

    pub fn remove() {
        let root = root();
        unsafe {
            for key in [format!(r"Software\Classes\{FILE_ID}"), format!(r"Software\Classes\{LINK_ID}"), CLIENT.to_string()] {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(format!("{root}{key}")));
            }
            for ext in FILE_TYPES {
                let key = format!(r"{root}Software\Classes\{ext}\OpenWithProgids");
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(FILE_ID));
            }
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{root}{REGISTERED}")), &HSTRING::from(NAME));
        }
        drop_old_names(&root);
        changed();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn entries_never_take_a_file_type_over() {
            let all = entries(r"C:\p\pelagic.exe");
            // nothing writes a type's default value or UserChoice: Windows leaves the default to the user
            for (key, name, _) in &all {
                assert!(!key.contains("UserChoice"));
                if let Some(rest) = key.strip_prefix(r"Software\Classes\.") {
                    assert!(rest.ends_with(r"\OpenWithProgids") && name == FILE_ID, "{key} {name}");
                }
            }
            assert!(all.iter().any(|(k, _, v)| k.ends_with(r"File\shell\open\command") && v == r#""C:\p\pelagic.exe" "%1""#));
            // not under Applications\pelagic.exe, which the Python Pelagic's Pelagic.exe would share
            assert!(all.iter().all(|(k, _, _)| !k.contains(r"Classes\Applications")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_become_file_addresses() {
        assert_eq!(file_url(r"C:\Users\me\page.html").as_deref(), Some("file:///C:/Users/me/page.html"));
        assert_eq!(file_url(r#""D:\My Files\a #1 (100%).pdf""#).as_deref(), Some("file:///D:/My%20Files/a%20%231%20(100%25).pdf"));
        assert_eq!(file_url("c:/x/ü?.htm").as_deref(), Some("file:///c:/x/%C3%BC%3F.htm"));
        assert_eq!(file_url(r"\\nas\share\a b.txt").as_deref(), Some("file://nas/share/a%20b.txt"));
        assert_eq!(file_url(r"\\?\C:\long\a.txt").as_deref(), Some("file:///C:/long/a.txt"));
        assert_eq!(file_url(r"\\?\UNC\nas\share\a.txt").as_deref(), Some("file://nas/share/a.txt"));
        for text in ["example.com", "https://example.com/a", "c: drive", "note:\\x", "rust lang", r"\\bad server\x"] {
            assert_eq!(file_url(text), None, "{text}");
        }
    }

    #[test]
    fn launch_arguments() {
        assert_eq!(launch_target("https://example.com/x"), "https://example.com/x");
        assert_eq!(launch_target("example.com"), "example.com");
        // a file named relative to the current folder (cargo runs tests in the package folder)
        let url = launch_target("Cargo.toml");
        assert!(url.starts_with("file:///") && url.ends_with("/Cargo.toml"), "{url}");
    }

    #[test]
    fn only_a_launch_with_the_secret_is_obeyed() {
        assert_eq!(accept(r#"{"token":"s","open":["file:///C:/a.html"]}"#, "s"), Some(vec!["file:///C:/a.html".into()]));
        assert_eq!(accept(r#"{"token":"x","open":["file:///C:/a.html"]}"#, "s"), None);
        assert_eq!(accept(r#"{"open":["a"]}"#, "s"), None);
        assert_eq!(accept("GET / HTTP/1.1", "s"), None);
    }
}
