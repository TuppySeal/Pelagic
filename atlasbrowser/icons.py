"""Toolbar icons drawn with QPainter on a 20x20 grid, so every button shares one line weight and style."""
from __future__ import annotations

import math

from PySide6.QtCore import QPointF, QRectF, Qt
from PySide6.QtGui import QColor, QFont, QIcon, QPainter, QPainterPath, QPen, QPixmap

FG = "#c9cfdb"
DISABLED = "#575d6e"
ACCENT = "#5FE0CF"   # Pelagic surface teal
BADGE = "#1B8C9A"


def _path(points, close=False) -> QPainterPath:
    p = QPainterPath(QPointF(*points[0]))
    for pt in points[1:]:
        p.lineTo(QPointF(*pt))
    if close:
        p.closeSubpath()
    return p


def _star(cx=10, cy=10.4, r1=7.6, r2=3.4) -> QPainterPath:
    pts = []
    for i in range(10):
        a = -math.pi / 2 + i * math.pi / 5
        r = r1 if i % 2 == 0 else r2
        pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return _path(pts, close=True)


def _draw(name: str, p: QPainter, color: QColor):
    pen = QPen(color, 1.7, Qt.SolidLine, Qt.RoundCap, Qt.RoundJoin)
    p.setPen(pen)
    p.setBrush(Qt.NoBrush)
    if name == "back":
        p.drawPath(_path([(16, 10), (4.5, 10)]))
        p.drawPath(_path([(9.5, 5), (4.5, 10), (9.5, 15)]))
    elif name == "forward":
        p.drawPath(_path([(4, 10), (15.5, 10)]))
        p.drawPath(_path([(10.5, 5), (15.5, 10), (10.5, 15)]))
    elif name == "reload":
        p.drawArc(QRectF(4, 4, 12, 12), 60 * 16, 290 * 16)
        p.drawPath(_path([(12.6, 2.9), (13.4, 5.2), (11, 6.1)]))
    elif name in ("stop", "close"):
        k = 5 if name == "stop" else 6
        p.drawLine(QPointF(k, k), QPointF(20 - k, 20 - k))
        p.drawLine(QPointF(20 - k, k), QPointF(k, 20 - k))
    elif name == "home":
        p.drawPath(_path([(3, 10), (10, 3.6), (17, 10)]))
        p.drawPath(_path([(5.3, 8.4), (5.3, 16.5), (14.7, 16.5), (14.7, 8.4)]))
    elif name == "star":
        p.drawPath(_star())
    elif name == "star-filled":
        p.setPen(QPen(QColor(ACCENT), 1.7, Qt.SolidLine, Qt.RoundCap, Qt.RoundJoin))
        p.setBrush(QColor(ACCENT))
        p.drawPath(_star())
    elif name == "gear":
        p.setPen(QPen(color, 2.6, Qt.SolidLine, Qt.FlatCap))
        for i in range(8):
            a = i * math.pi / 4
            p.drawLine(QPointF(10 + 5.6 * math.cos(a), 10 + 5.6 * math.sin(a)),
                       QPointF(10 + 8.2 * math.cos(a), 10 + 8.2 * math.sin(a)))
        p.setPen(pen)
        p.drawEllipse(QPointF(10, 10), 5.4, 5.4)
        p.drawEllipse(QPointF(10, 10), 2.1, 2.1)
    elif name == "more":
        p.setPen(Qt.NoPen)
        p.setBrush(color)
        for y in (4.5, 10, 15.5):
            p.drawEllipse(QPointF(10, y), 1.55, 1.55)
    elif name == "up":
        p.drawPath(_path([(5, 12.5), (10, 7.5), (15, 12.5)]))
    elif name == "down":
        p.drawPath(_path([(5, 7.5), (10, 12.5), (15, 7.5)]))
    elif name == "search":
        p.drawEllipse(QPointF(8.6, 8.6), 4.6, 4.6)
        p.drawLine(QPointF(12.1, 12.1), QPointF(16, 16))
    elif name == "history":
        p.drawEllipse(QPointF(10, 10), 6.8, 6.8)
        p.drawPath(_path([(10, 6), (10, 10), (12.8, 11.8)]))
    elif name == "globe":
        p.drawEllipse(QPointF(10, 10), 6.8, 6.8)
        p.drawEllipse(QPointF(10, 10), 2.9, 6.8)
        p.drawLine(QPointF(3.2, 10), QPointF(16.8, 10))
    elif name in ("audible", "muted"):
        p.drawPath(_path([(3.5, 8), (6.5, 8), (10.5, 4.5), (10.5, 15.5), (6.5, 12), (3.5, 12)], close=True))
        if name == "audible":
            p.drawArc(QRectF(9, 6.5, 6, 7), -60 * 16, 120 * 16)
            p.drawArc(QRectF(9, 4, 9, 12), -60 * 16, 120 * 16)
        else:
            p.drawLine(QPointF(13, 8), QPointF(17, 12))
            p.drawLine(QPointF(17, 8), QPointF(13, 12))
    elif name == "minimize":
        p.setPen(QPen(color, 1.2))
        p.drawLine(QPointF(5, 10.5), QPointF(15, 10.5))
    elif name == "restore":   # two overlapping windows, like Windows' restore button
        p.setPen(QPen(color, 1.2))
        p.drawRect(QRectF(5, 7, 8, 8))
        p.drawPath(_path([(7, 7), (7, 5), (15, 5), (15, 13), (13, 13)]))
    elif name == "window-close":
        p.setPen(QPen(color, 1.2))
        p.drawLine(QPointF(5, 5), QPointF(15, 15))
        p.drawLine(QPointF(15, 5), QPointF(5, 15))
    elif name == "folder":
        p.drawPath(_path([(2.8, 5.2), (7.6, 5.2), (9.2, 6.9), (17.2, 6.9), (17.2, 15.4), (2.8, 15.4)], close=True))
    elif name == "plus":
        p.drawLine(QPointF(10, 4.5), QPointF(10, 15.5))
        p.drawLine(QPointF(4.5, 10), QPointF(15.5, 10))
    elif name == "ai":   # the round Pelagic logo as a monochrome glyph: a surface wave over a glowing orb
        p.setPen(QPen(color, 1.5))
        p.drawEllipse(QPointF(10, 10), 8.2, 8.2)
        p.setPen(QPen(color, 1.5, Qt.SolidLine, Qt.RoundCap, Qt.RoundJoin))
        p.drawPath(_wave(7.2))
        p.setPen(Qt.NoPen)
        glow = QColor(color)
        glow.setAlpha(60)
        p.setBrush(glow)
        p.drawEllipse(QPointF(11.4, 12.9), 3.7, 3.7)
        p.setBrush(color)
        p.drawEllipse(QPointF(11.4, 12.9), 2.0, 2.0)
        p.drawEllipse(QPointF(6.4, 13.8), 0.9, 0.9)


def _wave(y) -> QPainterPath:
    w = QPainterPath(QPointF(3, y + 1))
    w.cubicTo(QPointF(5.2, y - 1.2), QPointF(7.6, y - 1.2), QPointF(10, y + 0.6))
    w.cubicTo(QPointF(12.4, y + 2.2), QPointF(14.8, y + 2.2), QPointF(17, y))
    return w


def _pixmap(name: str, color: str, size: int) -> QPixmap:
    pix = QPixmap(size, size)
    pix.fill(Qt.transparent)
    p = QPainter(pix)
    p.setRenderHint(QPainter.Antialiasing)
    p.scale(size / 20, size / 20)
    _draw(name, p, QColor(color))
    p.end()
    return pix


def icon(name: str, color: str = FG) -> QIcon:
    ic = QIcon()
    for size in (20, 40):
        ic.addPixmap(_pixmap(name, color, size), QIcon.Normal)
        ic.addPixmap(_pixmap(name, DISABLED, size), QIcon.Disabled)
    return ic


def with_badge(base: QIcon, count: int) -> QIcon:
    """The icon with a small count bubble in its lower-right corner (like Chrome's extension badges)."""
    if not count:
        return base
    text = "99+" if count > 99 else str(count)
    ic = QIcon()
    for size in (20, 40):
        k = size / 20
        pix = base.pixmap(size, size)
        pix = pix.copy() if not pix.isNull() else QPixmap(size, size)
        p = QPainter(pix)
        p.setRenderHint(QPainter.Antialiasing)
        font = QFont("Segoe UI")
        font.setPixelSize(round(7.5 * k))
        font.setBold(True)
        p.setFont(font)
        w = max(9 * k, p.fontMetrics().horizontalAdvance(text) + 4 * k)
        r = QRectF(size - w, size - 9 * k, w, 9 * k)
        p.setPen(QPen(QColor("#14161c"), 1.2 * k))
        p.setBrush(QColor(BADGE))
        p.drawRoundedRect(r, 4.5 * k, 4.5 * k)
        p.setPen(QColor("#ffffff"))
        p.drawText(r, Qt.AlignCenter, text)
        p.end()
        ic.addPixmap(pix)
    return ic


# ------------------------------------------------------------------ menu / toolbar glyphs (20x20 SVG line icons)
# Same grid and line weight as the painted icons above; used by the ⋮ menu and the downloads button.
_SVG = {
    "download": '<path d="M10 3.5V13M6 9L10 13L14 9M4 16.5H16"/>',
    "tab": '<rect x="3" y="4.5" width="14" height="11" rx="1.5"/><path d="M3 8H17"/>',
    "window": '<rect x="2.5" y="4" width="15" height="12" rx="1.5"/><path d="M2.5 7.5H17.5"/>',
    "private": '<path d="M3 9.5H17M5.5 9.5L7 4.5H13L14.5 9.5"/><circle cx="6.5" cy="13.5" r="2.4"/>'
               '<circle cx="13.5" cy="13.5" r="2.4"/><path d="M8.9 13.2C9.6 12.8 10.4 12.8 11.1 13.2"/>',
    "profile": '<circle cx="10" cy="6.5" r="3.2"/><path d="M3.5 17C3.5 13 6.5 11.5 10 11.5S16.5 13 16.5 17"/>',
    "key": '<circle cx="6.5" cy="10" r="3.3"/><path d="M9.8 10H17M14.5 10V12.8M16.8 10V12"/>',
    "history": '<circle cx="10" cy="10" r="6.8"/><path d="M10 6V10L12.8 11.8"/>',
    "star": '<path d="M10 2.8L12 7.65L17.23 8.05L13.23 11.45L14.47 16.55L10 13.8L5.53 16.55L6.77 11.45L2.77 8.05'
            'L8 7.65Z"/>',
    "groups": '<rect x="3" y="3" width="6" height="6" rx="1"/><rect x="11" y="3" width="6" height="6" rx="1"/>'
              '<rect x="3" y="11" width="6" height="6" rx="1"/><rect x="11" y="11" width="6" height="6" rx="1"/>',
    "ext": '<path d="M3 6.2H6.6A2 2 0 1 1 10.4 6.2H14V9.8A2 2 0 1 1 14 13.6V16.6H3Z"/>',
    "auto": '<circle cx="10" cy="10" r="2.4"/><path d="M10 3V5M10 15V17M3 10H5M15 10H17M5 5L6.4 6.4M13.6 13.6L15'
            ' 15M5 15L6.4 13.6M13.6 6.4L15 5"/>',
    "trash": '<path d="M4 6H16M8 6V4H12V6M5.5 6L6.3 16.5H13.7L14.5 6"/>',
    "zoom": '<circle cx="8.6" cy="8.6" r="4.6"/><path d="M12.1 12.1L16 16M6.8 8.6H10.4M8.6 6.8V10.4"/>',
    "print": '<path d="M6 7V3.5H14V7M6 14H4V8.5C4 7.7 4.7 7 5.5 7H14.5C15.3 7 16 7.7 16 8.5V14H14M6 11.5H14V16.5'
             'H6Z"/>',
    "sparkle": '<path d="M10 2.5L11.6 8.4L17.5 10L11.6 11.6L10 17.5L8.4 11.6L2.5 10L8.4 8.4Z"/>',
    "sync": '<path d="M15.5 8A5.8 5.8 0 0 0 4.8 6.5M4.5 12A5.8 5.8 0 0 0 15.2 13.5M4.5 3.5V6.8H7.8M15.5 16.5V13.2'
            'H12.2"/>',
    "gear": '<circle cx="10" cy="10" r="2.4"/><path d="M10 2.8V4.6M10 15.4V17.2M2.8 10H4.6M15.4 10H17.2M4.9 4.9'
            'L6.2 6.2M13.8 13.8L15.1 15.1M4.9 15.1L6.2 13.8M13.8 6.2L15.1 4.9"/>',
    "tools": '<path d="M12.5 3.5A3.5 3.5 0 0 0 9 8L3.5 13.5L6.5 16.5L12 11A3.5 3.5 0 0 0 16.5 7.5L14 10L10 6Z"/>',
    "find": '<circle cx="8.6" cy="8.6" r="4.6"/><path d="M12.1 12.1L16 16"/>',
    "info": '<circle cx="10" cy="10" r="6.8"/><path d="M10 9V14M10 6.2V6.4"/>',
    "reading": '<path d="M3 4.5H8C9.1 4.5 10 5.4 10 6.5V16C10 15.2 9.3 14.5 8.5 14.5H3ZM17 4.5H12C10.9 4.5 10 5.4'
               ' 10 6.5V16C10 15.2 10.7 14.5 11.5 14.5H17Z"/>',
    "fullscreen": '<path d="M3.5 7.5V3.5H7.5M12.5 3.5H16.5V7.5M16.5 12.5V16.5H12.5M7.5 16.5H3.5V12.5"/>',
    "newchat": '<path d="M11 4H5.5C4.7 4 4 4.7 4 5.5V14.5C4 15.3 4.7 16 5.5 16H14.5C15.3 16 16 15.3 16 14.5V9"/>'
               '<path d="M14.6 3.2A1.4 1.4 0 0 1 16.6 5.2L10.5 11.3L8 12L8.7 9.5Z"/>',
    "file": '<path d="M5 2.8H11.5L15 6.3V17.2H5ZM11.5 2.8V6.3H15"/>',
}


def svg_icon(name: str, color: str = FG) -> QIcon:
    """A line icon from _SVG (falls back to the painted icon of that name)."""
    if name not in _SVG:
        return icon(name, color)
    from PySide6.QtCore import QByteArray
    from PySide6.QtSvg import QSvgRenderer
    ic = QIcon()
    for col, mode in ((color, QIcon.Normal), (DISABLED, QIcon.Disabled)):
        doc = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="{col}" '
               f'stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{_SVG[name]}</svg>')
        r = QSvgRenderer(QByteArray(doc.encode()))
        for size in (20, 40):
            pix = QPixmap(size, size)
            pix.fill(Qt.transparent)
            p = QPainter(pix)
            p.setRenderHint(QPainter.Antialiasing)
            r.render(p)
            p.end()
            ic.addPixmap(pix, mode)
    return ic
