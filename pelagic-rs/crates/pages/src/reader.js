(function () {
  var DROP = /comment|share|social|related|promo|advert|(^|[-_ ])ad([-_ ]|$)|newsletter|subscribe|footer|sidebar|nav|menu|cookie|banner|popup|modal/i;
  function textLen(el) { return (el.innerText || '').trim().length; }
  var best = null, bestScore = 0;
  var cands = document.querySelectorAll('article, main, [role=main], [itemprop=articleBody], .post, .entry-content, .article, .content, div, section');
  for (var i = 0; i < cands.length && i < 4000; i++) {
    var el = cands[i], ps = el.querySelectorAll('p'), score = 0;
    for (var j = 0; j < ps.length; j++) { var n = textLen(ps[j]); if (n > 40) score += n; }
    if (/^(ARTICLE|MAIN)$/.test(el.tagName)) score *= 1.3;
    score -= 0.25 * (textLen(el) - score > 0 ? Math.min(textLen(el) - score, score) : 0);
    if (score > bestScore) { bestScore = score; best = el; }
  }
  if (!best || bestScore < 400) return JSON.stringify({ ok: false });
  var KEEP = { P:1, H1:1, H2:1, H3:1, H4:1, H5:1, H6:1, UL:1, OL:1, LI:1, BLOCKQUOTE:1, PRE:1, CODE:1, EM:1, STRONG:1,
               B:1, I:1, A:1, IMG:1, FIGURE:1, FIGCAPTION:1, BR:1, HR:1, TABLE:1, THEAD:1, TBODY:1, TR:1, TD:1, TH:1, SUP:1, SUB:1 };
  var SKIP = { SCRIPT:1, STYLE:1, NOSCRIPT:1, NAV:1, ASIDE:1, FOOTER:1, FORM:1, BUTTON:1, IFRAME:1, SVG:1, INPUT:1,
               SELECT:1, TEXTAREA:1, HEADER:1, DIALOG:1 };
  function clean(node, out) {
    for (var c = node.firstChild; c; c = c.nextSibling) {
      if (c.nodeType === 3) { out.push(c.textContent.replace(/[&<>]/g, function (m) { return {'&':'&amp;','<':'&lt;','>':'&gt;'}[m]; })); continue; }
      if (c.nodeType !== 1 || SKIP[c.tagName]) continue;
      var tag = c.tagName, label = (c.className && c.className.baseVal === undefined ? c.className : '') + ' ' + (c.id || '');
      if (tag !== 'P' && DROP.test(label) && textLen(c) < 2000) continue;
      if (getComputedStyle(c).display === 'none') continue;
      if (!KEEP[tag]) { clean(c, out); if (/^(DIV|SECTION)$/.test(tag)) out.push('\n'); continue; }
      if (tag === 'IMG') {
        var src = c.currentSrc || c.src;
        if (src && (c.naturalWidth || c.width) > 80) out.push('<img src="' + src.replace(/"/g, '&quot;') + '" alt="">');
        continue;
      }
      if (tag === 'BR' || tag === 'HR') { out.push('<' + tag.toLowerCase() + '>'); continue; }
      var open = '<' + tag.toLowerCase();
      if (tag === 'A' && c.href && /^https?:/.test(c.href)) open += ' href="' + c.href.replace(/"/g, '&quot;') + '"';
      out.push(open + '>'); clean(c, out); out.push('</' + tag.toLowerCase() + '>');
    }
  }
  var out = []; clean(best, out);
  var h1 = document.querySelector('h1');
  var by = document.querySelector('[rel=author], .author, .byline, [itemprop=author]');
  var site = (document.querySelector('meta[property="og:site_name"]') || {}).content || location.hostname;
  return JSON.stringify({ ok: true, title: (h1 && h1.innerText.trim()) || document.title, byline: by ? by.innerText.trim().slice(0, 120) : '',
                          site: site, html: out.join(''), url: location.href, words: (best.innerText || '').split(/\s+/).length });
})()
