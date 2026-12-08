//! On Windows GNU builds the exe loads WebView2Loader.dll at start, so copy the one shipped with the
//! webview2-com-sys crate (the version Cargo.lock pins) next to the exe (target/<profile>/). MSVC builds link it
//! statically and don't need it. Release builds set PELAGIC_REQUIRE_RESOURCES=1: then a missing loader, icon or
//! manifest stops the build instead of only warning.
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.lock");
    for name in ["PELAGIC_REQUIRE_RESOURCES", "WINDRES", "CARGO_HOME"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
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
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    if let Err(e) = resources(&manifest, &out, arch) {
        missing(&format!("{e}: pelagic.exe gets no icon, manifest or version"));
    }
    if let Err(e) = loader(&manifest, &out, arch) {
        missing(&format!("{e}: pelagic.exe won't start without WebView2Loader.dll next to it"));
    }
}

fn missing(what: &str) {
    if std::env::var("PELAGIC_REQUIRE_RESOURCES").is_ok_and(|v| !v.is_empty() && v != "0") {
        panic!("{what}");
    }
    println!("cargo:warning={what}");
}

/// Icon, manifest (common controls 6, per-monitor DPI) and version info, compiled with llvm-mingw's windres.
fn resources(manifest: &Path, out: &Path, arch: &str) -> Result<(), String> {
    println!("cargo:rerun-if-changed=res");
    let res = manifest.join("res");
    // the version resource is written by hand: it must say what Cargo.toml says
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let rc = std::fs::read_to_string(res.join("pelagic.rc")).map_err(|e| format!("res/pelagic.rc: {e}"))?;
    if !rc.contains(&format!("VALUE \"ProductVersion\", \"{version}\"")) {
        return Err(format!("res/pelagic.rc doesn't say version {version}"));
    }
    let obj = out.join("pelagic-res.o");
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| format!("{}-w64-mingw32-windres",
        if arch == "arm64" { "aarch64" } else if arch == "x86" { "i686" } else { "x86_64" }));
    match std::process::Command::new(&windres).current_dir(&res)
        .args(["pelagic.rc", "-O", "coff", "-o"]).arg(&obj).status() {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", obj.display());
            Ok(())
        }
        Ok(s) => Err(format!("{windres} failed ({s})")),
        Err(e) => Err(format!("{windres} could not run ({e})")),
    }
}

fn loader(manifest: &Path, out: &Path, arch: &str) -> Result<(), String> {
    // OUT_DIR is target/<profile>/build/<crate...>/out: the profile folder is the parent of "build"
    let profile_dir = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(|b| b.parent())
        .ok_or("the build folder has an unexpected layout")?;
    let lock = std::fs::read_to_string(manifest.join("Cargo.lock")).map_err(|e| format!("Cargo.lock: {e}"))?;
    let version = locked_version(&lock, "webview2-com-sys").ok_or("Cargo.lock doesn't list webview2-com-sys")?;
    let home = std::env::var("CARGO_HOME").map(PathBuf::from).unwrap_or_else(|_| {
        let user = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
        PathBuf::from(user).join(".cargo")
    });
    let wanted = format!("webview2-com-sys-{version}");
    let dll = std::fs::read_dir(home.join("registry").join("src")).into_iter().flatten().flatten()
        .map(|registry| registry.path().join(&wanted).join(arch).join("WebView2Loader.dll"))
        .find(|dll| dll.exists())
        .ok_or_else(|| format!("{wanted} has no {arch} loader under {}", home.display()))?;
    let target = profile_dir.join("WebView2Loader.dll");
    // (so a deleted copy is put back at the next build)
    println!("cargo:rerun-if-changed={}", target.display());
    std::fs::copy(&dll, &target).map(|_| ()).map_err(|e| format!("copying {}: {e}", dll.display()))
}

fn locked_version<'a>(lock: &'a str, name: &str) -> Option<&'a str> {
    let wanted = format!("name = \"{name}\"");
    let mut lines = lock.lines();
    lines.find(|l| l.trim() == wanted)?;
    lines.next()?.trim().strip_prefix("version = \"")?.strip_suffix('"')
}
