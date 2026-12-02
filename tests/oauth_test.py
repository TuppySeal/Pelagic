"""Sign in with OpenRouter (oauth.py): PKCE values, the callback caught in a tab, the key saved encrypted, and
sign-ins that didn't start here or were tampered with being ignored. OpenRouter's key exchange is a local mock.

Run:  python tests/oauth_test.py          (add --visible to show the window)
"""
import base64
import hashlib
import json
import os
import sys
import tempfile
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
if "--visible" not in sys.argv:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
os.environ["ATLASBROWSER_HOME"] = tempfile.mkdtemp(prefix="atlas_oauth_test_")
os.environ["PELAGIC_PASSWORD_STORE"] = "basic"   # a key file in that folder, never the real keyring

RESULTS = []


def check(name, cond, detail=""):
    RESULTS.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""), flush=True)


from PySide6.QtCore import QEventLoop, QTimer, QUrl  # noqa: E402
from PySide6.QtWidgets import QApplication  # noqa: E402

SEEN = {}


class Exchange(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        SEEN.update(body)
        ok = body.get("code") == "good-code" and body.get("code_challenge_method") == "S256"
        out = json.dumps({"key": "sk-or-v1-test-key"} if ok else {"error": "bad"}).encode()
        self.send_response(200 if ok else 403)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    def log_message(self, *a):
        pass


def pump(ms):
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def wait_until(cond, secs=10):
    for _ in range(int(secs * 20)):
        if cond():
            return True
        pump(50)
    return cond()


def main():
    srv = ThreadingHTTPServer(("127.0.0.1", 0), Exchange)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    from atlasbrowser import oauth
    oauth.EXCHANGE_URL = f"http://127.0.0.1:{srv.server_port}/api/v1/auth/keys"

    url = oauth.start()
    q = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))
    verifier = oauth._pending["verifier"]
    want = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
    check("the sign-in page gets an S256 challenge of the verifier", q.get("code_challenge") == want
          and q.get("code_challenge_method") == "S256" and q.get("callback_url") == oauth.CALLBACK)
    check("the verifier never appears in the address", verifier not in url)
    check("a state value guards the callback", len(q.get("state", "")) >= 16)

    app = QApplication.instance() or QApplication(sys.argv)
    from atlasbrowser.app import Browser
    from atlasbrowser.profiles import DEFAULT_ID, ProfileHub
    from atlasbrowser.store import Store
    store = Store()
    hub = ProfileHub(app, store, Browser)
    win = hub.open_profile(DEFAULT_ID, ["about:blank"])
    win.show()
    tab = win.current_tab()
    notes = []
    win.notify = lambda text: notes.append(text)

    # a callback whose state doesn't match: ignored, nothing saved
    tab.load(QUrl(oauth.CALLBACK + "?code=good-code&state=forged"))
    wait_until(lambda: notes, 5)
    pump(500)
    check("a forged callback is ignored", not store.get_key("openrouter") and "didn't come from this Pelagic" in " ".join(notes),
          notes)

    # a real sign-in: the tab reaches the callback, the key is exchanged and saved
    notes.clear()
    url = oauth.start()
    state = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))["state"]
    tab.load(QUrl(oauth.CALLBACK + f"?code=good-code&state={state}"))
    wait_until(lambda: store.get_key("openrouter"), 10)
    check("signing in saves the OpenRouter key", store.get_key("openrouter") == "sk-or-v1-test-key")
    check("the exchange sent the verifier with S256", SEEN.get("code_verifier") and SEEN.get("code_challenge_method") == "S256")
    check("the AI switches to OpenRouter", store.get("selected") == "openrouter")
    check("the user is told", any("Signed in with OpenRouter" in n for n in notes), notes)
    pump(500)
    check("the tab doesn't stay on the localhost callback", not tab.url().toString().startswith(oauth.CALLBACK), tab.url().toString())
    check("the key is stored encrypted, not in plain text",
          "sk-or-v1-test-key" not in (Path(store.root) / "keys.dat").read_text(errors="ignore")
          if (Path(store.root) / "keys.dat").exists() else True)

    # the same sign-in can't be replayed
    notes.clear()
    tab.load(QUrl(oauth.CALLBACK + f"?code=good-code&state={state}"))
    wait_until(lambda: notes, 5)
    check("a used sign-in can't be replayed", any("expired" in n for n in notes), notes)

    win.close()
    hub.stop_all()
    srv.shutdown()
    failed = [n for n, ok in RESULTS if not ok]
    print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
