//! Calls into a tab's DevTools protocol (WebView2 CallDevToolsProtocolMethod): trusted mouse clicks, key presses and
//! text input for the agent, which reach the page exactly like the user's own input, frames included.

use serde_json::Value;

#[cfg(windows)]
pub fn call(view: &wry::WebView, method: &str, params: &Value, done: impl FnOnce(Result<String, String>) + 'static) {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    use windows::core::HSTRING;
    use wry::WebViewExtWindows;
    let webview = view.webview();
    let done = std::cell::RefCell::new(Some(done));
    let result = unsafe {
        webview.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params.to_string()),
            &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |err, json| {
                if let Some(f) = done.borrow_mut().take() {
                    f(err.map(|_| json).map_err(|e| e.to_string()));
                }
                Ok(())
            })),
        )
    };
    if let Err(e) = result {
        eprintln!("devtools call {method} failed: {e}");
    }
}

#[cfg(not(windows))]
pub fn call(_view: &wry::WebView, _method: &str, _params: &Value, done: impl FnOnce(Result<String, String>) + 'static) {
    done(Err("not available on this system yet".into()));
}

/// A call on another DevTools session of the same web view: one the engine opened for a frame from another site
/// (which runs in a process of its own) after `Target.setAutoAttach` with `flatten`. False when the engine can't
/// (a WebView2 older than 1.0.1587); the answer is not waited for.
#[cfg(windows)]
pub fn call_session(view: &wry::WebView, session: &str, method: &str, params: &Value) -> bool {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_11;
    use windows::core::{HSTRING, Interface};
    use wry::WebViewExtWindows;
    let Ok(webview) = view.webview().cast::<ICoreWebView2_11>() else { return false };
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    // SAFETY: the engine's own web view, called on the thread that owns it
    unsafe {
        webview.CallDevToolsProtocolMethodForSession(&HSTRING::from(session), &HSTRING::from(method),
                                                     &HSTRING::from(params.to_string()), &handler)
    }
    .is_ok()
}

#[cfg(not(windows))]
pub fn call_session(_view: &wry::WebView, _session: &str, _method: &str, _params: &Value) -> bool {
    false
}

/// Calls `f` with the parameters (JSON) of each DevTools `event` of the web view: from its own session and from those
/// of the frames attached to it.
#[cfg(windows)]
pub fn on_event(view: &wry::WebView, event: &str, f: impl Fn(String) + 'static) -> Result<(), String> {
    use webview2_com::DevToolsProtocolEventReceivedEventHandler;
    use windows::core::{HSTRING, PWSTR};
    use wry::WebViewExtWindows;
    let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut json = PWSTR::null();
        // SAFETY: the engine's arguments, valid during the call; take_pwstr frees the string it hands over
        unsafe { args.ParameterObjectAsJson(&mut json)? };
        if !json.is_null() {
            f(webview2_com::take_pwstr(json));
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: the engine's own web view, on the thread that owns it, and a handler that lives as long as it needs to
    unsafe {
        let receiver = view.webview().GetDevToolsProtocolEventReceiver(&HSTRING::from(event)).map_err(|e| e.to_string())?;
        receiver.add_DevToolsProtocolEventReceived(&handler, &mut token).map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
pub fn on_event(_view: &wry::WebView, _event: &str, _f: impl Fn(String) + 'static) -> Result<(), String> {
    Err("not available on this system yet".into())
}

/// A left click at CSS pixel (x, y) of the viewport.
pub fn click(view: &wry::WebView, x: f64, y: f64, done: impl FnOnce(Result<(), String>) + 'static) {
    use serde_json::json;
    let press = json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1});
    let release = json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1});
    let moved = json!({"type": "mouseMoved", "x": x, "y": y});
    // DevTools commands are handled in order, so the release always follows the press
    call(view, "Input.dispatchMouseEvent", &moved, |_| {});
    call(view, "Input.dispatchMouseEvent", &press, |_| {});
    call(view, "Input.dispatchMouseEvent", &release, move |r| done(r.map(|_| ())));
}

/// Windows virtual-key codes and DOM key/code names for the keys the agent can press.
fn key_info(name: &str) -> Option<(&'static str, &'static str, i64, Option<&'static str>)> {
    // (key, code, windowsVirtualKeyCode, text)
    Some(match name.to_ascii_lowercase().as_str() {
        "enter" | "return" => ("Enter", "Enter", 13, Some("\r")),
        "tab" => ("Tab", "Tab", 9, None),
        "escape" | "esc" => ("Escape", "Escape", 27, None),
        "backspace" => ("Backspace", "Backspace", 8, None),
        "delete" => ("Delete", "Delete", 46, None),
        "space" => (" ", "Space", 32, Some(" ")),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40, None),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38, None),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37, None),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39, None),
        "pagedown" => ("PageDown", "PageDown", 34, None),
        "pageup" => ("PageUp", "PageUp", 33, None),
        "home" => ("Home", "Home", 36, None),
        "end" => ("End", "End", 35, None),
        _ => return None,
    })
}

/// Presses a key spec like "Enter", "Control+A" or "a". Returns false for keys it doesn't know.
pub fn press_key(view: &wry::WebView, spec: &str) -> bool {
    use serde_json::json;
    let parts: Vec<&str> = spec.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    let Some((last, mods)) = parts.split_last() else { return false };
    let mut modifiers = 0;
    for m in mods {
        modifiers |= match m.to_ascii_lowercase().as_str() {
            "alt" => 1,
            "control" | "ctrl" => 2,
            "meta" | "cmd" => 4,
            "shift" => 8,
            _ => return false,
        };
    }
    let (key, code, vk, text): (String, String, i64, Option<String>) = if let Some((k, c, v, t)) = key_info(last) {
        (k.into(), c.into(), v, t.map(String::from))
    } else if last.chars().count() == 1 {
        let ch = last.chars().next().unwrap();
        let up = ch.to_ascii_uppercase();
        let code = if ch.is_ascii_alphabetic() { format!("Key{up}") } else if ch.is_ascii_digit() { format!("Digit{ch}") } else { String::new() };
        (ch.to_string(), code, up as i64, (modifiers & 2 == 0).then(|| ch.to_string()))
    } else {
        return false;
    };
    let mut down = json!({"type": if text.is_some() { "keyDown" } else { "rawKeyDown" }, "key": key, "code": code,
                          "windowsVirtualKeyCode": vk, "modifiers": modifiers});
    if let Some(t) = &text {
        down["text"] = json!(t);
    }
    let up = json!({"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "modifiers": modifiers});
    call(view, "Input.dispatchKeyEvent", &down, |_| {});
    call(view, "Input.dispatchKeyEvent", &up, |_| {});
    true
}

/// Inserts text into whatever has the keyboard (any frame), like typing or an IME commit.
pub fn insert_text(view: &wry::WebView, text: &str, done: impl FnOnce(Result<(), String>) + 'static) {
    call(view, "Input.insertText", &serde_json::json!({"text": text}), move |r| done(r.map(|_| ())));
}

/// A screenshot of the visible page as base64 PNG. `clip` is an optional Page.captureScreenshot clip
/// (`{x, y, width, height, scale}`: page CSS pixels; the PNG is width x scale x devicePixelRatio wide).
pub fn screenshot(view: &wry::WebView, clip: Option<Value>, done: impl FnOnce(Option<String>) + 'static) {
    let mut params = serde_json::json!({"format": "png", "fromSurface": true, "captureBeyondViewport": false});
    if let Some(c) = clip {
        params["clip"] = c;
    }
    call(view, "Page.captureScreenshot", &params, move |r| {
        done(r.ok().and_then(|j| serde_json::from_str::<Value>(&j).ok())
            .and_then(|v| v["data"].as_str().map(String::from)));
    });
}
