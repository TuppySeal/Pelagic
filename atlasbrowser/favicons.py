"""Site logos (favicons) for bookmarks, the bookmarks bar and homepage shortcuts, fetched from the sites themselves.

Pelagic already keeps the icon of every page you open (store.favicon_path). This fills the gaps: a bookmarked site or
homepage shortcut you haven't visited in Pelagic yet. Order tried: the <link rel=icon|apple-touch-icon> tags on the
site's home page (largest first), /favicon.ico, then the parent domain's /favicon.ico (classroom.google.com ->
google.com). Never through a third-party favicon service. A site with no logo is remembered for a day.
"""
from __future__ import annotations

import re
import ssl
import threading
import time
import urllib.request
from html.parser import HTMLParser
from urllib.parse import urljoin, urlsplit

from PySide6.QtCore import QObject, Qt, Signal
from PySide6.QtGui import QImage

MAX_PAGE = 600 * 1024
MAX_ICON = 512 * 1024
MISS_TTL = 24 * 3600
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Pelagic"

_lock = threading.Lock()
_in_flight: set[str] = set()


class _Notifier(QObject):
    saved = Signal()


_notifier: _Notifier | None = None


def notifier() -> _Notifier:
    """Emits `saved` on the GUI thread whenever a new logo was stored."""
    global _notifier
    if _notifier is None:
        _notifier = _Notifier()
    return _notifier


class _IconLinks(HTMLParser):
    def __init__(self):
        super().__init__()
        self.found: list[tuple[int, str]] = []

    def handle_starttag(self, tag, attrs):
        if tag != "link":
            return
        a = {k.lower(): (v or "") for k, v in attrs}
        rels = a.get("rel", "").lower().split()
        href = a.get("href", "").strip()
        if not href or href.startswith("data:") or not any(r in ("icon", "apple-touch-icon",
                                                                  "apple-touch-icon-precomposed") for r in rels):
            return
        m = re.match(r"(\d+)", a.get("sizes", ""))
        size = int(m.group(1)) if m else 16
        score = 180 if any(r.startswith("apple-touch") for r in rels) else size
        self.found.append((min(score, 400), href))


def icon_links(html: str, base: str) -> list[str]:
    """Icon addresses a page declares, best (biggest) first, made absolute."""
    p = _IconLinks()
    try:
        p.feed(html)
    except Exception:
        pass
    p.found.sort(key=lambda x: -x[0])
    return [urljoin(base, h) for _, h in p.found if urljoin(base, h).startswith(("http://", "https://"))]


def _get(url: str, limit: int) -> bytes | None:
    try:
        req = urllib.request.Request(url, headers={"User-Agent": UA})
        with urllib.request.urlopen(req, timeout=10, context=ssl.create_default_context()) as r:
            if r.status != 200:
                return None
            return r.read(limit + 1)[:limit]
    except Exception:
        return None


def _miss_path(store, url):
    return store.favicon_path(url).with_suffix(".none")


def known_missing(store, url: str) -> bool:
    p = _miss_path(store, url)
    try:
        return time.time() - p.stat().st_mtime < MISS_TTL
    except OSError:
        return False


def candidates(host: str) -> list[str]:
    home = f"https://{host}/"
    out: list[str] = []
    page = _get(home, MAX_PAGE)
    if page:
        out += icon_links(page.decode("utf-8", "replace"), home)
    out.append(home + "favicon.ico")
    labels = host.split(".")
    if len(labels) >= 3 and not all(lbl.isdigit() for lbl in labels):
        out.append(f"https://{'.'.join(labels[-2:])}/favicon.ico")
    return out


def fetch_now(store, url: str) -> bool:
    """Blocking: finds the site's logo and saves it as a 32 px PNG. True when one was saved."""
    host = (urlsplit(url).hostname or "").lower()
    if not host:
        return False
    for c in candidates(host)[:6]:
        data = _get(c, MAX_ICON)
        if not data:
            continue
        img = QImage()
        if not img.loadFromData(data) or img.isNull():
            continue
        img = img.scaled(32, 32, Qt.KeepAspectRatio, Qt.SmoothTransformation)
        path = store.favicon_path(url)
        path.parent.mkdir(parents=True, exist_ok=True)
        if img.save(str(path), "PNG"):
            return True
    try:
        p = _miss_path(store, url)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(b"")
    except OSError:
        pass
    return False


def fetch_missing(store, urls) -> None:
    """Fetches, in the background, the logos of these sites that have none cached yet (one request per host)."""
    todo, seen = [], set()
    for u in urls:
        if not isinstance(u, str) or not u.startswith(("http://", "https://")):
            continue
        host = (urlsplit(u).hostname or "").lower()
        if not host or host in seen or store.favicon_path(u).exists() or known_missing(store, u):
            continue
        seen.add(host)
        todo.append((host, u))
    with _lock:
        todo = [(h, u) for h, u in todo if h not in _in_flight]
        _in_flight.update(h for h, _ in todo)
    if not todo:
        return
    n = notifier()

    def work():
        saved = False
        for host, u in todo:
            try:
                saved = fetch_now(store, u) or saved
            finally:
                with _lock:
                    _in_flight.discard(host)
        if saved:
            n.saved.emit()
    threading.Thread(target=work, daemon=True, name="pelagic-favicons").start()
