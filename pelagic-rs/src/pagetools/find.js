function (q, dir, cs) {
  // Find in page: every match is highlighted (CSS Custom Highlight API: nothing in the page is changed), the current
  // one in orange. dir: 'new' (search from the top of the screen), 'next', 'prev', 'stop' (leave the match selected).
  // Returns {n: matches, i: current match, -1 for none}.
  var S = window.__pelagicFind || (window.__pelagicFind = { q: '', cs: false, ranges: [], i: -1, sheet: null });
  var hasHL = !!(window.CSS && CSS.highlights && window.Highlight);
  function wipe() {
    if (hasHL) { CSS.highlights.delete('pelagic-find'); CSS.highlights.delete('pelagic-find-now'); }
    if (S.sheet) {
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter(function (s) { return s !== S.sheet; });
      S.sheet = null;
    }
    S.ranges = []; S.i = -1;
  }
  if (dir === 'stop') {
    var keep = S.ranges[S.i];
    wipe(); S.q = '';
    if (keep) { try { var sel = getSelection(); sel.removeAllRanges(); sel.addRange(keep); } catch (e) {} }
    return { n: 0, i: -1 };
  }
  if (!q) { wipe(); S.q = ''; return { n: 0, i: -1 }; }
  var fresh = dir === 'new' || q !== S.q || cs !== S.cs || !S.ranges.length;
  if (fresh) {
    wipe();
    S.q = q; S.cs = cs;
    var nodes = [], starts = [], text = '', pos = 0, seen = new Map();
    var visible = function (el) {
      var v = seen.get(el);
      if (v === undefined) {
        try { v = el.checkVisibility ? el.checkVisibility({ checkVisibilityCSS: true }) : true; } catch (e) { v = true; }
        seen.set(el, v);
      }
      return v;
    };
    var walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    var node;
    while ((node = walker.nextNode())) {
      var el = node.parentElement, data = node.nodeValue;
      if (!el || !data) continue;
      var tag = el.tagName;
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' || tag === 'TEMPLATE') continue;
      if (!visible(el)) continue;
      nodes.push(node); starts.push(pos); text += data; pos += data.length;
      if (pos > 8000000) break;
    }
    // spaces in the search match any run of white space, as on screen
    var pat = q.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/\s+/g, '\\s+');
    var re = new RegExp(pat, cs ? 'g' : 'gi');
    var locate = function (off) {
      var lo = 0, hi = starts.length - 1;
      while (lo < hi) { var mid = (lo + hi + 1) >> 1; if (starts[mid] <= off) lo = mid; else hi = mid - 1; }
      return lo;
    };
    var ranges = [], m;
    while ((m = re.exec(text)) && ranges.length < 10000) {
      if (!m[0].length) { re.lastIndex++; continue; }
      var s = m.index, e = s + m[0].length, a = locate(s), b = locate(e - 1);
      var r = document.createRange();
      r.setStart(nodes[a], s - starts[a]);
      r.setEnd(nodes[b], e - starts[b]);
      ranges.push(r);
    }
    S.ranges = ranges;
    S.i = ranges.length ? 0 : -1;
    for (var k = 0; k < ranges.length; k++) {   // begin with the first match on screen or below it
      var rc = ranges[k].getBoundingClientRect();
      if (rc.bottom > 0 && (rc.width || rc.height)) { S.i = k; break; }
    }
    if (hasHL && ranges.length) {
      var sheet = new CSSStyleSheet();
      sheet.replaceSync('::highlight(pelagic-find){background-color:#ffe066;color:#000}' +
                        '::highlight(pelagic-find-now){background-color:#ff9632;color:#000}');
      document.adoptedStyleSheets = document.adoptedStyleSheets.concat(sheet);
      S.sheet = sheet;
      CSS.highlights.set('pelagic-find', new Highlight(...ranges));
    }
  } else if (S.ranges.length) {
    S.i = (S.i + (dir === 'prev' ? -1 : 1) + S.ranges.length) % S.ranges.length;
  }
  var cur = S.ranges[S.i];
  if (cur) {
    if (hasHL) { var h = new Highlight(cur); h.priority = 1; CSS.highlights.set('pelagic-find-now', h); }
    else { var sl = getSelection(); sl.removeAllRanges(); sl.addRange(cur); }
    var box = cur.getBoundingClientRect();
    if (box.top < 0 || box.bottom > innerHeight || box.left < 0 || box.right > innerWidth) {
      var host = cur.startContainer.parentElement;
      if (host) host.scrollIntoView({ block: 'center', inline: 'nearest' });
    }
  }
  return { n: S.ranges.length, i: S.i };
}
