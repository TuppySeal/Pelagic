//! On Windows GNU builds the exe loads WebView2Loader.dll at start, so copy the one shipped with the
//! webview2-com-sys crate next to the exe (target/<profile>/). MSVC builds link it statically and don't need it.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu")
    {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // OUT_DIR is target/<profile>/build/<crate...>/out: the profile folder is the parent of "build"
    let Some(profile_dir) = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(|b| b.parent()) else { return };
    let home = std::env::var("CARGO_HOME").map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join(".cargo"));
    let mut found: Vec<PathBuf> = vec![];
    if let Ok(regs) = std::fs::read_dir(home.join("registry").join("src")) {
        for reg in regs.flatten() {
            if let Ok(crates) = std::fs::read_dir(reg.path()) {
                for c in crates.flatten() {
                    if c.file_name().to_string_lossy().starts_with("webview2-com-sys-") {
                        let dll = c.path().join(arch).join("WebView2Loader.dll");
                        if dll.exists() {
                            found.push(dll);
                        }
                    }
                }
            }
        }
    }
    found.sort();
    if let Some(dll) = found.last() {
        let _ = std::fs::copy(dll, profile_dir.join("WebView2Loader.dll"));
    } else {
        println!("cargo:warning=WebView2Loader.dll not found; copy it next to pelagic.exe");
    }
}
