"""Sign in with OpenRouter (OAuth PKCE): get an AI key by logging in instead of pasting one.

OpenRouter's documented flow for apps (https://openrouter.ai/docs/guides/overview/auth/oauth): open
https://openrouter.ai/auth with a SHA-256 code challenge and a localhost callback; after the user logs in and approves,
OpenRouter redirects to the callback with ?code=...; POSTing that code with the verifier to /api/v1/auth/keys returns an
API key for the user's own account. Pelagic catches the callback inside its own tab (nothing listens on the port), checks
the state value, exchanges the code off the UI thread and saves the key encrypted like any other API key.

One OpenRouter key reaches Claude, GPT, Gemini, Llama and the rest, billed to the user's OpenRouter account. Logins for
Claude.ai / Claude Code subscriptions are only for Anthropic's own apps, so Pelagic doesn't offer those.
"""
from __future__ import annotations

import base64
import hashlib
import json
import secrets
import time
import urllib.parse
import urllib.request

AUTH_URL = "https://openrouter.ai/auth"
EXCHANGE_URL = "https://openrouter.ai/api/v1/auth/keys"
CALLBACK = "http://localhost:47319/pelagic-openrouter"
LIFETIME = 15 * 60   # seconds a sign-in may take; OpenRouter's codes themselves expire after 10 minutes

_pending: dict | None = None


def start() -> str:
    """A fresh sign-in: returns the OpenRouter page to open."""
    global _pending
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
    state = secrets.token_urlsafe(16)
    _pending = {"verifier": verifier, "state": state, "time": time.time()}
    q = urllib.parse.urlencode({"callback_url": CALLBACK, "code_challenge": challenge, "code_challenge_method": "S256",
                                "key_label": "Pelagic", "state": state})
    return f"{AUTH_URL}?{q}"


def is_callback(url: str) -> bool:
    return url.startswith(CALLBACK)


def take_code(url: str) -> tuple[str, str] | tuple[None, str]:
    """(code, "") from the callback address, or (None, reason). The sign-in can only be used once."""
    global _pending
    pending, _pending = _pending, None
    q = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))
    if not pending or time.time() - pending["time"] > LIFETIME:
        return None, "That sign-in link has expired. Start again from Settings → AI providers."
    if q.get("state") != pending["state"]:
        return None, "That sign-in didn't come from this Pelagic, so it was ignored."
    if not q.get("code"):
        return None, "OpenRouter didn't sign you in (it may have been cancelled)."
    return q["code"], pending["verifier"]


def exchange(code: str, verifier: str, timeout: float = 30) -> str:
    """Runs off the UI thread: the code and verifier -> the user's OpenRouter API key. Raises RuntimeError."""
    body = json.dumps({"code": code, "code_verifier": verifier, "code_challenge_method": "S256"}).encode()
    req = urllib.request.Request(EXCHANGE_URL, data=body, method="POST",
                                 headers={"Content-Type": "application/json", "User-Agent": "Pelagic/1.0"})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            data = json.loads(resp.read().decode("utf-8") or "{}")
    except urllib.error.HTTPError as e:
        raise RuntimeError(f"OpenRouter refused the sign-in (HTTP {e.code}). Try again.") from None
    except (OSError, ValueError) as e:
        raise RuntimeError(f"Couldn't reach OpenRouter: {e}") from None
    key = data.get("key")
    if not isinstance(key, str) or not key:
        raise RuntimeError("OpenRouter's answer had no key in it. Try again.")
    return key


def finish(tab, url: str):
    """The tab reached the callback: exchange the code, save the key, switch the AI to OpenRouter."""
    from .agent import run_in_pool
    win = tab.window()
    code, verifier = take_code(url)
    tab.load(win.home_url())
    if code is None:
        win.notify(verifier)
        return

    def done(_t, out):
        if isinstance(out, Exception):
            win.notify(str(out))
            return
        try:
            win.store.set_key("openrouter", out)
        except Exception as e:   # Linux without a keyring
            win.notify(f"Signed in, but the key couldn't be saved: {e}")
            return
        win.store.set("selected", "openrouter")
        panel = getattr(win, "panel", None)
        if panel is not None:
            panel.refresh_providers()
        win.notify("Signed in with OpenRouter. Pelagic AI now uses your OpenRouter account "
                   "(pick any model in the AI panel).")
    win.notify("Finishing the OpenRouter sign-in…")
    run_in_pool(0, lambda: exchange(code, verifier), done)
