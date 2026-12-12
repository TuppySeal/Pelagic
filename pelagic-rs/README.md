# Pelagic: Project Manta

Pelagic rebuilt in Rust (the preview was called "Pelagic Rust Preview" before). It runs on the system's web engine,
WebView2 (Chromium) on Windows, through [wry](https://github.com/tauri-apps/wry) and
[tao](https://github.com/tauri-apps/tao). The Python app in `../atlasbrowser` is still the one that ships until this one
catches up. Changes are listed in [CHANGELOG.md](CHANGELOG.md).

## Supported systems

| System | State |
| --- | --- |
| Windows 10 and 11, 64-bit (x86_64) | Preview. Needs the Microsoft Edge WebView2 Runtime (built into Windows 11). |
| Windows on Arm | Not built or tested. |
| Linux | **Not supported; don't offer a download.** It hasn't been built or started there. The internal pages use the Windows address form (`http://pelagic.localhost/`) and the window is assembled with calls that WebKitGTK handles differently. Ad blocking, download controls and the proxy setting need WebView2. A Linux build has to pass a start-up smoke test before it is advertised. |
| macOS | Not supported. |

## Status

| Stage | What | State |
| --- | --- | --- |
| 1 | Window, tabs, address bar, start page, history, bookmarks (folders), downloads, settings | Working |
| 2 | Ad blocker (EasyList/EasyPrivacy), blocked domains (Pi-hole style), proxy/VPN | Working on Windows |
| 3 | AI panel (26 providers, saved keys, instruction sets, No context), browsing agent, automations | Working |
| 4 | Passwords and autofill, extensions/userscripts, gallery, dark mode, unsafe-site warnings, folder sync, profiles, site permissions, tab groups | Working (see Not yet) |
| 5 | What the Python Pelagic had on top: find in page, reading list, reader mode, summarize and translate with AI, screenshots, save as PDF or page, view source, picture-in-picture, pinned/muted/draggable tabs, restoring your tabs, workspaces, split view, private windows, Delete browsing data, token usage, Markdown and text files shown readably | Working on Windows |

Not yet: custom group colours and dragging groups, the puzzle menu's "Block domain…" and gallery shortcuts, vertical
tabs and tab previews, a second window on the same profile (Ctrl+N), Pelagic AI items in a page's right-click menu,
downloading video or audio with yt-dlp, the spell-check language picker and the screen-share picker, a split view that
comes back after a restart, Linux.

## Keyboard

- Tab strip: arrow keys, Home and End move along it; Enter selects a tab; Ctrl+Space (or Ctrl+Enter) marks it and
  Shift+Enter marks a run; Delete closes it, or all marked ones; Shift+F10 or the menu key opens its menu.
- Menus: arrow keys, Home, End, Tab, Enter and Escape. Escape puts the focus back where the menu was opened from.
- F6: from the page to a question or notice in the toolbar if there is one (its text, not a button), else to the
  address bar; again to the address bar and back to the page. A page can't trigger it.
- The Python Pelagic's shortcuts: Ctrl+F, Ctrl+G or F3 and Ctrl+Shift+G or Shift+F3 (find in page), Ctrl+U (view source),
  Ctrl+S (save page), Ctrl+O (open a file), Ctrl+Shift+S (screenshot), F9 (reader view), Alt+Shift+R (add to the reading
  list), Ctrl+Shift+E (split view), Ctrl+Shift+N (private window), Ctrl+Shift+Delete (delete browsing data),
  Ctrl+Shift+B (bookmarks bar), Ctrl+Shift+T (reopen a closed tab), Ctrl+1 to Ctrl+9, Ctrl+Tab and Ctrl+PageUp/PageDown
  (move between tabs; with Shift, Ctrl+PageUp/PageDown move the tab), Alt+Home (home page) and Ctrl+, (settings). A web page's own
  Ctrl+F, Ctrl+S and the like still win: the browser only takes a key the page left alone.

Not checked yet: the AI panel, the resource limiter and the downloads bubble with a keyboard or a screen reader, and
any screen reader by ear.

## Your data, and coming from the Python Pelagic

Data lives in `%LOCALAPPDATA%\Pelagic` (or `PELAGIC_HOME`). The earlier "Pelagic Rust Preview" used the same folder, so
installing this over it keeps everything.

The first start reads the Python Pelagic's profile (`%LOCALAPPDATA%\AtlasBrowser`) and never writes to it:

| | What |
| --- | --- |
| Copied | Bookmarks and bookmark folders; homepage, search engine, bookmarks bar, ad blocker and blocked-domain settings; the reading list and reader look; the tabs that were open (with pins and groups); which AI service and model, your own AI services, always-on instruction sets and the token-saving switches; saved passwords, addresses and cards; extensions; automations |
| Used, not copied | API keys saved there (read at each start, as are keys in environment variables); the homepage background picture (shown from the Python folder until you choose another) |
| Not brought over | History, cookies and website sign-ins, named profiles, workspaces |

Passwords, addresses, cards and extensions are copied only if this profile has none; saved passwords never go into a
profile chosen with `PELAGIC_HOME`.

## What Pelagic connects to

Besides the sites you visit:

- ad-block, blocked-domain and unsafe-site lists;
- site logos for bookmarks, homepage shortcuts and history, fetched from those sites themselves (bookmarks and
  shortcuts also in advance, before you open them);
- the AI provider you picked, when you use AI: your message, the recent conversation, your always-on instructions and,
  unless No context is on or the page box is unticked, the page's address, title, selected text and text. The agent
  sends what it sees on the pages it works through, including your tabs, and screenshots if they are turned on;
- the password breach check (only the first 5 characters of a password's hash), when you run it;
- OpenRouter, when you sign in with it; and extension download addresses, when you install or update one.

Settings → Proxy and VPN covers both the web pages and these requests (`src/netproxy.rs`); its text says what the
"computer's settings" choice does and doesn't cover.

## Layout

- `src/main.rs`: window, tabs and the event loop. `src/chrome.html` is the tab strip, toolbar and bookmarks bar.
- `src/store.rs`: settings, bookmarks, history (JSON files).
- `src/pages_glue.rs`: serves `pelagic://` pages and handles their commands.
- `src/intercept.rs`: request blocking (WebView2 `WebResourceRequested`).
- `src/downloads.rs`: downloads, on the engine's own controls.
- `src/netproxy.rs`: the proxy setting, for the engine and for Pelagic's own requests.
- `src/session.rs` (restoring tabs, pins, window place), `src/workspaces.rs`, `src/split.rs`, `src/private.rs` (private
  window: a separate process with a throw-away profile), `src/translate.rs`, `src/pagetools.rs` (find, screenshots,
  PDF, reader, picture-in-picture), `src/features/reading.rs` and `src/features/privacy.rs` (Delete browsing data,
  token usage and `usage.log`): what came over from the Python Pelagic.
- `src/features/`: one file per feature (see `features/mod.rs`); `tools/HELPER_RULES.md` describes how to work on them
  in parallel and how to test off screen (`PELAGIC_TEST_OFFSCREEN=1`), or on one monitor to watch
  (`PELAGIC_TEST_SCREEN=x,y,width,height`).
- `crates/netfilter`: ad-block filter engine and domain blocklists.
- `crates/ai`: AI providers, usage and cost, always-on instruction sets. `crates/agent`: the browsing agent.
- `crates/pages`: HTML for the start page, history, bookmarks, downloads, warnings and reader view.

## Build on Windows

Needs [rustup](https://rustup.rs), [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) 20261202 (the
`ucrt-x86_64` zip, unpacked into `%USERPROFILE%\.cargo\` or named by `LLVM_MINGW`) and, for the installer,
[Inno Setup 6](https://jrsoftware.org/isinfo.php). The versions that go into a build are pinned: the compiler in
`rust-toolchain.toml`, the crates in `Cargo.lock`, which stays in the repository. The plain rustup GNU toolchain builds
exes that crash at start (its dlltool has no assembler for the `windows` crates' raw-dylib imports), so builds target
`x86_64-pc-windows-gnullvm`.

```powershell
powershell -ExecutionPolicy Bypass -File packaging\build.ps1
```

This fetches the pinned crates, builds the release, writes the third-party notices and makes
`dist\PelagicProjectMantaSetup-<version>.exe` with its SHA-256. It stops if the icon, manifest, version information,
WebView2 loader or any output is missing. `-SkipInstaller` stops after the exe; `-Offline` uses only what Cargo already
has.

```powershell
powershell -ExecutionPolicy Bypass -File packaging\smoke.ps1 -Exe target-me\x86_64-pc-windows-gnullvm\release\pelagic.exe
```

starts a built exe off screen with a throwaway profile and checks that it comes up.

For development: `. tools/env.sh` (Git Bash; puts llvm-mingw first and selects the target), then
`cargo test --workspace --locked`. To inspect a running build, start it with
`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` and use `tools/cdp.ps1` (screenshots and
JavaScript in any of its webviews).

`.github/workflows/rust-windows.yml` does all of this on a clean Windows machine, then installs, starts and uninstalls
the result. It publishes nothing.

## The installer

Installs for the current user as "Pelagic Project Manta" (folder and shortcut names can't hold the colon), beside the
Python Pelagic, and never touches browser data. It keeps the earlier preview's AppId, so it upgrades "Pelagic Rust
Preview" and replaces its shortcuts. It writes nothing for "Open with" itself; Settings → "Add Pelagic to Open with"
does, and uninstalling removes it. It isn't code-signed, so Windows SmartScreen warns about it.

## Releasing

1. Set the version in `Cargo.toml` and `res/pelagic.rc` (the build stops if they differ) and finish `CHANGELOG.md`.
2. Run `packaging\build.ps1`, then let the workflow pass: it is the clean-machine check.
3. Install over the previous version on a test machine and check "Open with", Default apps and the shortcuts, and that
   bookmarks and passwords are still there. Also try a machine without the WebView2 Runtime, installing beside the
   Python Pelagic, and uninstalling; and go through the toolbar and a permission question with a screen reader.
4. Run `packaging\release-info.ps1` to put that installer's name, size, link and SHA-256 on the website.
5. Create the GitHub release `rust-v<version>` with exactly that file, then publish the website.
