# Rules for parallel feature work in pelagic-rs

Several agents wire features into the Rust app at the same time. To avoid overwriting each other:

- Edit ONLY your feature file `src/features/<feature>.rs` (you may add a folder `src/features/<feature>/` with submodules and
  HTML/JS files you `include_str!`), plus the one crate named in your brief. Do not edit `src/main.rs`,
  `src/features/mod.rs`, `src/pages_glue.rs`, `src/chrome.html`, other features or other crates. If you need a change
  there, describe it in your final report instead.
- Keep your file compiling after every edit (write whole functions). If the build fails in someone else's file, wait a
  minute and retry rather than touching it.
- No git commands. No new crates.io dependencies (the network to crates.io is blocked here): build with `--offline`.
- Build env (Git Bash): `. tools/env.sh` then `export CARGO_TARGET_DIR=<pelagic-rs>/target-<feature>` and
  `cargo build --offline` / `cargo test --offline -p pelagic` from `pelagic-rs/`.
- NEVER open a visible window on the user's desktop: always launch test builds with `PELAGIC_TEST_OFFSCREEN=1` (the
  window renders off screen, out of the taskbar, without focus), and stop your instance as soon as a test is done.
  Only when the user asks to watch, add `PELAGIC_TEST_SCREEN=x,y,width,height` (screen pixels, e.g. the monitor they
  name): the test window is shown there instead, still disabled and without taking the focus.
- Test in the real app: run your build with a temporary profile and your own DevTools port, e.g.
  `PELAGIC_HOME=$(mktemp -d) WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<your port>
  target-<feature>/x86_64-pc-windows-gnullvm/debug/pelagic.exe <url> &` and drive it with
  `powershell -File tools/cdp.ps1 -Port <your port> -Match <url part> -Eval "<js>"` (match the toolbar with
  "about:blank"; only the visible tab can be screenshotted). Stop only your own exe (by its path under
  `target-<feature>`); never stop any other `pelagic.exe`/`Pelagic.exe` (the user's own browser may be running).
  Never use the user's real profile (%LOCALAPPDATA%\AtlasBrowser or %LOCALAPPDATA%\Pelagic) for writing.
- wry owns a non-configurable `window.ipc`: page scripts talk to the app with `window.ipc.postMessage(JSON.stringify({...}))`
  and must never declare a global named `ipc`. Page messages arrive in your `page_message(app, tab, origin, msg)`;
  treat every field as untrusted (any page can send anything).

## App API available to features (src/main.rs)

- `app.store: Arc<Mutex<Store>>` (settings via get/get_str/get_bool/set, `store.root` = profile folder).
- `app.ui()` -> `Ui`: `ui.run(|app| ...)` / `ui.later(ms, |app| ...)` run code on the UI thread from any callback/thread.
- `app.tab_webview(tab) -> Option<&WebView>` (evaluate_script / evaluate_script_with_callback; results come back
  JSON-encoded once more), `app.tab_url(tab)`, `app.active_tab_id()`, `app.push_to_tab(tab, js)`.
- `app.show_infobar(id, text, &[(cmd, label)])` / `app.hide_infobar(id)`: a bar under the toolbar; presses call your
  `infobar(app, id, cmd)`.
- `app.open(text_or_url, new_tab)`, `app.new_tab(Some(url), background)` (private fns are visible to submodules).
- `app.panel_js("say", &[json!(who), json!(text)])` posts into the AI panel (if open).
- `crate::devtools::{call, click, press_key, insert_text, screenshot}` for DevTools-protocol calls on a webview.
- Internal pages: your `serve(store, name, query)` returns HTML for `pelagic://<name>`; their IPC commands that the
  generic handler doesn't know reach your `internal_command(app, msg)`.
