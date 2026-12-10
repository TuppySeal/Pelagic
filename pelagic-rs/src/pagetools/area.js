function () {
  // Screenshot of an area: the page dims, the user drags a rectangle, Esc cancels. Resolves to {x, y, w, h} in page
  // pixels (scroll included), or null.
  return new Promise(function (resolve) {
    var d = document, root = d.createElement('div');
    root.style.cssText = 'position:fixed;left:0;top:0;right:0;bottom:0;z-index:2147483647;cursor:crosshair;' +
      'background:rgba(0,0,0,.35);user-select:none;-webkit-user-select:none';
    var box = d.createElement('div');
    box.style.cssText = 'position:fixed;border:2px solid #F0782A;background:rgba(240,120,42,.12);display:none;pointer-events:none';
    var tip = d.createElement('div');
    tip.textContent = 'Drag to choose the area to capture. Esc cancels.';
    tip.style.cssText = 'position:fixed;left:50%;top:14px;transform:translateX(-50%);background:#14161c;color:#e6e8ee;' +
      'font:13px "Segoe UI",sans-serif;padding:6px 12px;border-radius:8px;pointer-events:none';
    root.appendChild(box); root.appendChild(tip);
    d.documentElement.appendChild(root);
    var x0 = 0, y0 = 0, drag = false;
    function rect(e) {
      var x = Math.max(0, Math.min(x0, e.clientX)), y = Math.max(0, Math.min(y0, e.clientY));
      return { x: x, y: y, w: Math.min(innerWidth, Math.max(x0, e.clientX)) - x, h: Math.min(innerHeight, Math.max(y0, e.clientY)) - y };
    }
    function finish(v) {
      d.removeEventListener('keydown', key, true);
      root.remove();
      resolve(v);
    }
    function key(e) {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); finish(null); }
    }
    d.addEventListener('keydown', key, true);
    root.addEventListener('mousedown', function (e) {
      drag = true; x0 = e.clientX; y0 = e.clientY; box.style.display = 'block';
      var r = rect(e); box.style.left = r.x + 'px'; box.style.top = r.y + 'px'; box.style.width = '0'; box.style.height = '0';
      e.preventDefault();
    });
    root.addEventListener('mousemove', function (e) {
      if (!drag) return;
      var r = rect(e);
      box.style.left = r.x + 'px'; box.style.top = r.y + 'px'; box.style.width = r.w + 'px'; box.style.height = r.h + 'px';
    });
    root.addEventListener('mouseup', function (e) {
      if (!drag) return;
      drag = false;
      var r = rect(e);
      if (r.w < 4 || r.h < 4) { finish(null); return; }
      finish({ x: r.x + scrollX, y: r.y + scrollY, w: r.w, h: r.h });
    });
  });
}
