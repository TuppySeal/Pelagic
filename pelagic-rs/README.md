# Pelagic (Rust)

A rebuild of Pelagic in Rust, in progress. It runs on the system's web engine: WebView2 (Chromium) on Windows and
WebKitGTK on Linux, through [wry](https://github.com/tauri-apps/wry) and [tao](https://github.com/tauri-apps/tao).
The Python app in `../atlasbrowser` is still the one that ships until this one catches up.

## Status

| Stage | What | State |
| --- | --- | --- |
| 1 | Window, tabs, address bar, start page, history, bookmarks (folders), downloads, settings | Working |
| 2 | Ad blocker (EasyList/EasyPrivacy), blocked domains (Pi-hole style), proxy/VPN | Working on Windows (ad blocking needs WebView2 request interception, so not yet on Linux) |
| 3 | AI panel (26 providers, saved keys, instruction sets, No context), browsing agent, automations | Working |
| 4 | Passwords and autofill, extensions/userscripts, gallery, dark mode, unsafe-site warnings, folder sync, profiles, site permissions, tab groups | Working (see Not yet) |

Not yet: Linux testing (the toolbar menus raise the chrome webview with a Windows-only call), custom group colours and
dragging groups, the puzzle menu's "Block domain…" and gallery shortcuts.

Features plug in through `src/features/` (one file per feature, see `features/mod.rs`); `tools/HELPER_RULES.md` describes how
to work on them in parallel and how to test off screen (`PELAGIC_TEST_OFFSCREEN=1`).

Data lives in `%LOCALAPPDATA%\Pelagic` (`$XDG_DATA_HOME/Pelagic` on Linux, or `PELAGIC_HOME`). On first start it
copies bookmarks, bookmark folders and homepage/search/blocking settings from the Python profile, read only.

## Layout

- `src/main.rs`: window, tabs and the event loop. `src/chrome.html` is the tab strip, toolbar and bookmarks bar.
- `src/store.rs`: settings, bookmarks, history (JSON files).
- `src/pages_glue.rs`: serves `pelagic://` pages and handles their commands.
- `src/intercept.rs`: request blocking (WebView2 `WebResourceRequested`).
- `crates/netfilter`: ad-block filter engine and domain blocklists.
- `crates/ai`: AI providers, usage and cost, always-on instruction sets.
- `crates/pages`: HTML for the start page, history, bookmarks, downloads, warnings and reader view.

## Build on Windows

Needs Rust (rustup) and [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) (the `ucrt-x86_64` zip, unpacked into
`%USERPROFILE%\.cargo\`). The plain rustup GNU toolchain builds exes that crash at start, because its dlltool has no
assembler for the `windows` crates' raw-dylib imports.

```sh
rustup target add x86_64-pc-windows-gnullvm
. tools/env.sh          # Git Bash: puts llvm-mingw first and selects the gnullvm target
cargo test --workspace
cargo build --release   # target/x86_64-pc-windows-gnullvm/release/pelagic.exe + WebView2Loader.dll
```

`build.rs` copies `WebView2Loader.dll` next to the exe and compiles `res/` (icon, manifest, version) with llvm-mingw's
windres; ship both files. `powershell -File packaging/build.ps1` builds the release and
`dist/PelagicRustPreviewSetup-<version>.exe` with Inno Setup 6. That installer uses its own AppId and folder ("Pelagic Rust
Preview"), so it installs beside the Python Pelagic, and it never touches browser data.

To inspect a running build, start it with `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` and
use `tools/cdp.ps1` (screenshots and JavaScript in any of its webviews).
