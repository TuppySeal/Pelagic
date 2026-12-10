//! The page for a Markdown or text file opened from the computer (`fileview.py` in the Python Pelagic): Markdown shown
//! formatted (with a link to see its source), any other text as it is, in the reader's colours.
//!
//! [`file_page`] builds the whole page. It has no script, and its Content-Security-Policy forbids any, so whatever a
//! Markdown file holds can't run. The links in its bar are `?pelagic=file-...` links on the page's own address (see
//! [`action_of`]): the app sees them as navigations and answers by building the page again.
//!
//! The Markdown renderer is a small one written for this: headings, paragraphs, emphasis, code, links and pictures
//! (also by reference), lists (nested, numbered, task lists), block quotes and GitHub's alerts, tables, rules, and
//! harmless HTML. It never goes deeper than [`MAX_DEPTH`] and stops looking for the ends of links and emphasis after
//! a fixed amount of looking, so no file can make it hang or run out of stack.

use std::cell::Cell;
use std::collections::HashMap;

use crate::escape;

/// Only this much of a file is shown.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Markdown longer than this is shown as text.
pub const MAX_FORMATTED: usize = 2 * 1024 * 1024;
/// Block quotes and lists inside each other go this deep; below that they are shown as plain text.
pub const MAX_DEPTH: usize = 12;
/// How far ahead a code span or an emphasis looks for its end.
const SPAN: usize = 2000;
/// How much looking ahead one file may cause; after that, the rest is shown without links and emphasis.
const WORK: usize = 100_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Markdown,
    Text,
}

const MARKDOWN: &[&str] = &[".md", ".markdown", ".mdown", ".mkd", ".mkdn"];
const TEXT: &[&str] = &[
    ".txt", ".text", ".log", ".csv", ".tsv", ".json", ".ini", ".cfg", ".conf", ".yaml", ".yml", ".toml", ".py", ".js", ".ts",
    ".css", ".ps1", ".bat", ".cmd", ".sh", ".c", ".h", ".cpp", ".java", ".cs", ".rs", ".go", ".rb", ".php", ".sql", ".srt",
    ".nfo", ".env", ".gitignore",
];
/// What Windows' "Open with" is offered for, besides the types a browser shows itself.
pub const OPEN_WITH: &[&str] = &[".md", ".markdown", ".mdown", ".mkd", ".mkdn", ".txt", ".log"];

/// The kind of a file Pelagic shows itself, from its name.
pub fn kind_of(file_name: &str) -> Option<Kind> {
    let name = file_name.to_lowercase();
    let suffix = match name.rfind('.') {
        Some(0) => name.as_str(), // ".gitignore": the whole name
        Some(i) => &name[i..],
        None => "",
    };
    if MARKDOWN.contains(&suffix) {
        Some(Kind::Markdown)
    } else if TEXT.contains(&suffix) || matches!(name.as_str(), "readme" | "license" | "changelog" | "notes") {
        Some(Kind::Text)
    } else {
        None
    }
}

/// The action a link of the page's bar stands for (`...fileview-x.html?pelagic=file-source` and the like): "file-source",
/// "file-rendered", "file-reload" or "file-theme-<name>".
pub fn action_of(url: &str) -> Option<String> {
    let query = url.split('#').next()?.split_once('?')?.1;
    let act = query.split('&').find_map(|kv| kv.strip_prefix("pelagic="))?;
    (act.starts_with("file-") && act.len() < 40 && act.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then(|| act.to_string())
}

// ------------------------------------------------------------------ reading the file

/// The text of a file's bytes: UTF-8 (with or without a byte order mark), UTF-16 with one, else Windows-1252; line
/// endings made plain `\n`. Only the first [`MAX_BYTES`] are used.
pub fn decode(data: &[u8]) -> String {
    let cut = data.len() > MAX_BYTES;
    let data = &data[..data.len().min(MAX_BYTES)];
    let text = if data.starts_with(&[0xFF, 0xFE]) || data.starts_with(&[0xFE, 0xFF]) {
        let le = data[0] == 0xFF;
        let units: Vec<u16> = data[2..].chunks_exact(2)
            .map(|p| if le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) }).collect();
        String::from_utf16_lossy(&units)
    } else {
        let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
        match std::str::from_utf8(data) {
            Ok(s) => s.to_string(),
            // (a character cut in two by the size limit isn't a reason to read the whole file as something else)
            Err(e) if cut && e.error_len().is_none() => String::from_utf8_lossy(&data[..e.valid_up_to()]).into_owned(),
            Err(_) => data.iter().map(|&b| cp1252(b)).collect(),
        }
    };
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn cp1252(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20AC, 0xFFFD, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0xFFFD, 0x017D, 0xFFFD,
        0xFFFD, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0xFFFD, 0x017E, 0x0178,
    ];
    match b {
        0x80..=0x9F => char::from_u32(u32::from(HIGH[usize::from(b - 0x80)])).unwrap_or('\u{FFFD}'),
        _ => char::from(b),
    }
}

/// JSON text laid out with two-space indents, keys in the order they came; None if it isn't JSON.
pub fn pretty_json(text: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    let chars: Vec<char> = text.trim().chars().collect();
    let (mut out, mut depth, mut in_str, mut slash, mut i) = (String::with_capacity(text.len() * 2), 0usize, false, false, 0usize);
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', depth * 2));
    };
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        if in_str {
            out.push(c);
            if slash {
                slash = false;
            } else if c == '\\' {
                slash = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                let close = if c == '{' { '}' } else { ']' };
                match chars[i..].iter().position(|c| !c.is_whitespace()).map(|p| i + p) {
                    Some(n) if chars[n] == close => {
                        out.push(c);
                        out.push(close);
                        i = n + 1;
                    }
                    _ => {
                        depth += 1;
                        out.push(c);
                        line(&mut out, depth);
                    }
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(',');
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    Some(out)
}

// ------------------------------------------------------------------ the page

const THEMES: &[(&str, [&str; 5])] = &[
    ("dark", ["#16181d", "#e6e8ee", "#8fd8cf", "#20232b", "#2c3039"]),
    ("light", ["#ffffff", "#1d1f24", "#1B8C9A", "#f3f4f6", "#dde0e6"]),
    ("sepia", ["#f4ecd8", "#3b3024", "#8a5a2b", "#ebe0c6", "#d8c9a6"]),
];

/// The theme names, in the order the bar shows them.
pub fn themes() -> Vec<&'static str> {
    THEMES.iter().map(|t| t.0).collect()
}

/// What [`file_page`] shows.
pub struct FilePage<'a> {
    pub name: &'a str,
    /// The folder the file is in, as text for the bar.
    pub folder: &'a str,
    /// The folder as an address (`file:///C:/notes/`): relative links and pictures in the file are taken from there.
    pub base: &'a str,
    /// This page's own address; the links of its bar and in-page `#links` are made from it.
    pub me: &'a str,
    pub kind: Kind,
    /// Markdown shown formatted (else as it is).
    pub formatted: bool,
    pub theme: &'a str,
    pub text: &'a str,
    /// Something to say above the text: the file couldn't be read, or only the start of it is shown.
    pub note: &'a str,
}

/// An address that can't run script or open an app: web, file, mail and relative addresses stay, the rest is dropped.
fn safe_url(url: &str, image: bool) -> String {
    let t: String = url.chars().filter(|c| !c.is_control() && !c.is_whitespace()).collect::<String>().to_lowercase();
    let scheme = t.split([':', '/', '?', '#']).next().filter(|_| t.contains(':')).unwrap_or("");
    let bad = match scheme {
        "javascript" | "vbscript" | "blob" | "ms-msdt" | "search-ms" => true,
        "data" => !(image && t.starts_with("data:image/") && !t.starts_with("data:image/svg")),
        _ => false,
    };
    if bad { "#".to_string() } else { url.to_string() }
}

/// The whole page for a file. No script runs on it.
pub fn file_page(p: &FilePage) -> String {
    let theme = THEMES.iter().find(|t| t.0 == p.theme).unwrap_or(&THEMES[0]);
    let [bg, fg, link, code_bg, line] = theme.1;
    let me = format!("{}?pelagic=", escape(p.me.split(['?', '#']).next().unwrap_or("")));
    let markdown = p.kind == Kind::Markdown && p.text.len() <= MAX_FORMATTED;
    let mut notes: Vec<&str> = vec![];
    if !p.note.is_empty() {
        notes.push(p.note);
    }
    if p.kind == Kind::Markdown && !markdown && p.formatted {
        notes.push("This file is long, so it is shown as text.");
    }
    let body = if markdown && p.formatted {
        format!("<article class=\"md\">{}</article>", markdown_to_html(p.text, p.me))
    } else {
        let laid_out = if p.name.to_lowercase().ends_with(".json") { pretty_json(p.text) } else { None };
        format!("<pre class=\"text\">{}</pre>", escape(laid_out.as_deref().unwrap_or(p.text)))
    };
    let notes: String = notes.iter().map(|n| format!("<p class=\"note\">{}</p>", escape(n))).collect();
    let toggle = match (markdown, p.formatted) {
        (true, true) => format!("<a href=\"{me}file-source\">Show source</a>"),
        (true, false) => format!("<a href=\"{me}file-rendered\">Show formatted</a>"),
        _ => String::new(),
    };
    let themes: String = THEMES.iter().map(|t| {
        let title = format!("{}{}", t.0[..1].to_uppercase(), &t.0[1..]);
        format!("<a href=\"{me}file-theme-{n}\"{on}>{title}</a>", n = t.0, on = if t.0 == theme.0 { " class=\"on\"" } else { "" })
    }).collect();
    let scheme = if theme.0 == "dark" { "dark" } else { "light" };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src * data: blob: file:; media-src * file:; style-src 'unsafe-inline'; form-action 'none'\">\n\
<meta name=\"color-scheme\" content=\"{scheme}\">\n\
<style>\n\
html,body{{background:{bg};color:{fg};margin:0}}\n\
body{{font:16px/1.65 \"Segoe UI\",system-ui,sans-serif}}\n\
.bar{{position:sticky;top:0;background:{bg};border-bottom:1px solid {line};padding:8px 20px;display:flex;gap:14px;align-items:center;font-size:13px;z-index:2}}\n\
.bar .name{{font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}}\n\
.bar .path{{opacity:.6;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1}}\n\
.bar a{{color:{link};text-decoration:none;white-space:nowrap}} .bar a.on{{font-weight:700;text-decoration:underline}}\n\
main{{max-width:900px;margin:0 auto;padding:24px 28px 80px}}\n\
a{{color:{link}}}\n\
pre,code,kbd{{font-family:Consolas,\"Cascadia Mono\",monospace;font-size:14px}}\n\
pre.text{{white-space:pre-wrap;word-wrap:break-word;margin:0;line-height:1.5}}\n\
.md code{{background:{code_bg};padding:1px 5px;border-radius:4px}}\n\
.md pre{{background:{code_bg};padding:12px 14px;border-radius:8px;overflow:auto;line-height:1.45}}\n\
.md pre code{{background:none;padding:0}}\n\
.md kbd{{background:{code_bg};border:1px solid {line};border-bottom-width:2px;border-radius:4px;padding:0 5px;font-size:13px}}\n\
.md h1,.md h2{{border-bottom:1px solid {line};padding-bottom:.25em}}\n\
.md h1,.md h2,.md h3,.md h4{{line-height:1.25;margin:1.4em 0 .5em}}\n\
.md blockquote{{margin:0;padding:0 1em;border-left:4px solid {line};opacity:.85}}\n\
.md blockquote.alert{{opacity:1;border-left-color:var(--a)}} .md .alert-title{{font-weight:600;color:var(--a);margin:.6em 0 .2em}}\n\
.md .note{{--a:#4493f8}} .md .tip{{--a:#3fb950}} .md .important{{--a:#ab7df8}} .md .warning{{--a:#d29922}} .md .caution{{--a:#f85149}}\n\
.md table{{border-collapse:collapse;margin:1em 0}} .md th,.md td{{border:1px solid {line};padding:6px 12px}}\n\
.md th{{background:{code_bg}}}\n\
.md img{{max-width:100%}} .md hr{{border:0;border-top:1px solid {line};margin:2em 0}}\n\
.md li.task{{list-style:none;margin-left:-1.3em}} .md details{{margin:1em 0}} .md summary{{cursor:pointer}}\n\
p.note{{background:{code_bg};padding:10px 14px;border-radius:8px}}\n\
</style><base href=\"{base}\"></head><body>\n\
<div class=\"bar\"><span class=\"name\">{title}</span><span class=\"path\">{folder}</span>\n\
{toggle}<a href=\"{me}file-reload\">Reload</a>{themes}</div>\n\
<main>{notes}{body}</main></body></html>",
        title = escape(p.name), folder = escape(p.folder), base = escape(p.base),
    )
}

// ------------------------------------------------------------------ Markdown

/// Tags that start a block of HTML in a Markdown file.
const BLOCK_TAGS: &[&str] = &[
    "address", "article", "aside", "blockquote", "caption", "center", "col", "colgroup", "dd", "details", "div", "dl", "dt",
    "figcaption", "figure", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "li", "main", "nav", "ol", "p",
    "picture", "section", "summary", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "ul",
];
/// Tags that may stand in a line of text.
const INLINE_TAGS: &[&str] = &[
    "a", "abbr", "audio", "b", "bdi", "bdo", "br", "cite", "code", "del", "dfn", "em", "i", "img", "ins", "kbd", "mark", "q",
    "s", "samp", "small", "source", "span", "strong", "sub", "sup", "time", "u", "var", "video", "wbr",
];
const VOID_TAGS: &[&str] = &["br", "col", "hr", "img", "source", "wbr"];
/// Tags left out together with everything in them.
const HIDDEN_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "iframe", "object", "textarea", "title", "xmp", "svg", "math", "select",
    "noembed", "noframes", "applet", "head",
];
/// The attributes kept on HTML tags; everything else (event handlers, styles, forms…) is dropped.
const ATTRS: &[&str] = &[
    "href", "src", "poster", "alt", "title", "width", "height", "align", "valign", "colspan", "rowspan", "open", "start",
    "reversed", "type", "id", "name", "media", "controls", "loop", "muted", "datetime",
];
const URL_ATTRS: &[&str] = &["href", "src", "poster"];
const BOOL_ATTRS: &[&str] = &["open", "controls", "loop", "muted", "reversed"];
/// GitHub's alerts: `> [!NOTE]` and so on.
const ALERTS: &[&str] = &["NOTE", "TIP", "IMPORTANT", "WARNING", "CAUTION"];

/// Markdown as HTML. `me` is the address of the page the HTML goes on (so that `#links` stay on it).
pub fn markdown_to_html(text: &str, me: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ").replace('\0', "");
    // link definitions ("[name]: address") serve links elsewhere and aren't shown
    let mut refs = HashMap::new();
    let mut lines: Vec<&str> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in text.split('\n') {
        match fence {
            Some((c, n)) => {
                if fence_close(line, c, n) {
                    fence = None;
                }
            }
            None => {
                if let Some((c, n, _)) = fence_open(line) {
                    fence = Some((c, n));
                } else if let Some((label, url)) = ref_def(line) {
                    refs.entry(label).or_insert(url);
                    continue;
                }
            }
        }
        lines.push(line);
    }
    let md = Md { me: me.split('#').next().unwrap_or(""), refs, work: Cell::new(0) };
    md.blocks(&lines, 0)
}

/// A list item's line: (its indent, numbered, where its text starts, the text).
fn list_marker(line: &str) -> Option<(usize, bool, usize, &str)> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    let b = rest.as_bytes();
    let (ordered, width) = match b.first()? {
        b'-' | b'*' | b'+' => (false, 1),
        _ => {
            let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
            if digits == 0 || digits > 9 || !matches!(b.get(digits), Some(b'.' | b')')) {
                return None;
            }
            (true, digits + 1)
        }
    };
    let after = &rest[width..];
    let text = after.trim_start_matches(' ');
    let spaces = after.len() - text.len();
    if spaces == 0 && !text.is_empty() {
        return None;
    }
    let pad = if spaces > 4 || text.is_empty() { 1 } else { spaces };
    Some((indent, ordered, indent + width + pad, text))
}

fn is_rule(s: &str) -> bool {
    let kept: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    kept.len() >= 3 && ['*', '-', '_'].iter().any(|m| kept.chars().all(|c| c == *m))
}

fn table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let (mut cells, mut cur, mut prev) = (vec![], String::new(), ' ');
    for c in t.chars() {
        if c == '|' && prev != '\\' {
            cells.push(std::mem::take(&mut cur).trim().to_string());
        } else {
            cur.push(c);
        }
        prev = c;
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_table_rule(line: &str) -> bool {
    !line.trim().is_empty() && table_cells(line).iter().all(|c| {
        let c = c.strip_prefix(':').unwrap_or(c);
        let c = c.strip_suffix(':').unwrap_or(c);
        !c.is_empty() && c.chars().all(|c| c == '-')
    })
}

fn slug(text: &str) -> String {
    let kept: String = text.to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ')).collect();
    kept.trim().replace(' ', "-")
}

/// A line opening a fenced code block: (its character, how many, the language named after it).
fn fence_open(line: &str) -> Option<(u8, usize, String)> {
    let t = line.trim_start();
    let c = *t.as_bytes().first().filter(|c| **c == b'`' || **c == b'~')?;
    let n = t.bytes().take_while(|b| *b == c).count();
    if n < 3 || (c == b'`' && t[n..].contains('`')) {
        return None;
    }
    let lang = t[n..].trim_start().chars().take_while(|c| c.is_alphanumeric() || "_+#.-".contains(*c)).collect();
    Some((c, n, lang))
}

fn fence_close(line: &str, c: u8, n: usize) -> bool {
    let t = line.trim();
    t.len() >= n && t.bytes().all(|b| b == c)
}

/// `[name]: address "title"` -> (the name as looked up, the address).
fn ref_def(line: &str) -> Option<(String, String)> {
    let t = line.trim_end();
    let body = t.trim_start_matches(' ');
    if t.len() - body.len() > 3 {
        return None;
    }
    let rest = body.strip_prefix('[')?;
    let close = rest.find("]:")?;
    let label = &rest[..close];
    if label.trim().is_empty() || label.contains(['[', ']']) || label.starts_with('^') {
        return None;
    }
    let after = rest[close + 2..].trim_start();
    let (url, tail) = match after.strip_prefix('<') {
        Some(r) => {
            let e = r.find('>')?;
            (&r[..e], &r[e + 1..])
        }
        None => {
            let e = after.find(char::is_whitespace).unwrap_or(after.len());
            (&after[..e], &after[e..])
        }
    };
    let tail = tail.trim();
    let titled = tail.is_empty()
        || (tail.len() >= 2 && matches!((tail.chars().next(), tail.chars().last()), (Some('"'), Some('"')) | (Some('\''), Some('\'')) | (Some('('), Some(')'))));
    (!url.is_empty() && titled).then(|| (norm_label(label), url.to_string()))
}

fn norm_label(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// An HTML tag at the start of some text.
struct Tag {
    /// Its length, `<` to `>`.
    len: usize,
    name: String,
    closing: bool,
}

/// The HTML tag at the start of `s` (`<name ...>` or `</name>`), if there is one.
fn tag_at(s: &str) -> Option<Tag> {
    let b = s.as_bytes();
    if b.first() != Some(&b'<') {
        return None;
    }
    let closing = b.get(1) == Some(&b'/');
    let from = if closing { 2 } else { 1 };
    let mut j = from;
    while j < b.len() && b[j].is_ascii_alphanumeric() {
        j += 1;
    }
    if j == from || !b[from].is_ascii_alphabetic() || !matches!(b.get(j), Some(b' ' | b'\n' | b'/' | b'>')) {
        return None;
    }
    let end = j + b[j..(j + 1000).min(b.len())].iter().position(|c| *c == b'>')?;
    if b[j..end].contains(&b'<') {
        return None;
    }
    Some(Tag { len: end + 1, name: s[from..j].to_ascii_lowercase(), closing })
}

fn allowed(name: &str) -> bool {
    BLOCK_TAGS.contains(&name) || INLINE_TAGS.contains(&name)
}

/// A line that is HTML: one starting with a block tag, or made of tags.
fn html_line(s: &str, in_paragraph: bool) -> bool {
    match tag_at(s) {
        Some(t) if BLOCK_TAGS.contains(&t.name.as_str()) => true,
        // (a tag that could be part of a sentence doesn't break one off)
        Some(t) => !in_paragraph && INLINE_TAGS.contains(&t.name.as_str()) && s.ends_with('>'),
        None => false,
    }
}

/// For a line opening a comment, a script, a style and the like: what ends it.
fn hidden_until(s: &str) -> Option<String> {
    if s.starts_with("<!--") {
        return Some("-->".into());
    }
    let tag = tag_at(s)?;
    (!tag.closing && HIDDEN_TAGS.contains(&tag.name.as_str())).then(|| format!("</{}", tag.name))
}

/// The basic character references in an attribute value turned back into characters; None if the value has any
/// other (they could hide what an address really is).
fn unentity(v: &str) -> Option<String> {
    let v = v.replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&lt;", "<").replace("&gt;", ">")
        .replace("&amp;", "&");
    let hidden = v.match_indices('&').any(|(at, _)| {
        let rest = &v.as_bytes()[at + 1..];
        let n = rest.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'#').count();
        n > 0 && rest.get(n) == Some(&b';')
    });
    (!hidden).then_some(v)
}

/// `[` at `at` -> where its `]` is.
fn bracket_end(s: &str, at: usize) -> Option<usize> {
    let b = s.as_bytes();
    let limit = (at + 600).min(b.len());
    let (mut depth, mut j) = (0usize, at);
    while j < limit {
        match b[j] {
            b'\\' => j += 1,
            b'[' => depth += 1,
            b']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// `address "title")` from `start` (just after the `(`) -> (the address, where the link ends).
fn link_dest(s: &str, start: usize) -> Option<(String, usize)> {
    let b = s.as_bytes();
    let mut k = start;
    while k < b.len() && b[k] == b' ' {
        k += 1;
    }
    let url: &str;
    if b.get(k) == Some(&b'<') {
        let e = k + 1 + b[k + 1..(k + 1500).min(b.len())].iter().position(|c| *c == b'>' || *c == b'\n')?;
        if b[e] != b'>' {
            return None;
        }
        url = &s[k + 1..e];
        k = e + 1;
    } else {
        let from = k;
        let stop = (k + 1500).min(b.len());
        let mut parens = 0usize;
        while k < stop {
            match b[k] {
                b'(' => parens += 1,
                b')' if parens == 0 => break,
                b')' => parens -= 1,
                c if c.is_ascii_whitespace() => break,
                _ => {}
            }
            k += 1;
        }
        if !s.is_char_boundary(k) {
            return None;
        }
        url = &s[from..k];
    }
    while k < b.len() && b[k] == b' ' {
        k += 1;
    }
    if let Some(&q) = b.get(k).filter(|q| matches!(q, b'"' | b'\'' | b'(')) {
        let close = if q == b'(' { b')' } else { q };
        let n = b[k + 1..(k + 300).min(b.len())].iter().position(|c| *c == close)?;
        k += n + 2;
        while k < b.len() && b[k] == b' ' {
            k += 1;
        }
    }
    (b.get(k) == Some(&b')')).then(|| (url.to_string(), k + 1))
}

/// `<https://...>` at the start of `s` -> its length.
fn autolink_at(s: &str) -> Option<usize> {
    let rest = s.strip_prefix('<')?;
    if !(rest.starts_with("http://") || rest.starts_with("https://")) {
        return None;
    }
    let b = rest.as_bytes();
    let end = b[..b.len().min(1500)].iter().position(|c| *c == b'>' || *c == b'<' || c.is_ascii_whitespace())?;
    (b[end] == b'>').then_some(end + 2)
}

/// A bare address without the punctuation after it ("see https://x.org/a." -> "https://x.org/a").
fn trim_url(mut u: &str) -> &str {
    loop {
        let before = u.len();
        u = u.trim_end_matches(['.', ',', ';', ':', '!', '?', '*', '_', '~', '\'']);
        if u.ends_with(')') && u.matches(')').count() > u.matches('(').count() {
            u = &u[..u.len() - 1];
        }
        if u.len() == before {
            return u;
        }
    }
}

fn unwrap_first_p(html: &str) -> String {
    match html.strip_prefix("<p>").and_then(|r| r.split_once("</p>")) {
        Some((first, rest)) => format!("{first}{}", rest.strip_prefix('\n').unwrap_or(rest)),
        None => html.to_string(),
    }
}

fn token(toks: &mut Vec<String>, html: String) -> String {
    toks.push(html);
    format!("\0{}\0", toks.len() - 1)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[derive(Clone, Copy, PartialEq)]
enum Em {
    Strong,
    Star,
    Under,
    Strike,
}

/// One Markdown file being turned into HTML.
struct Md<'a> {
    /// The page's address (for `#links`).
    me: &'a str,
    /// Link definitions by name.
    refs: HashMap<String, String>,
    /// How much looking ahead has been done (see [`WORK`]).
    work: Cell<usize>,
}

impl Md<'_> {
    fn spent(&self, n: usize) {
        self.work.set(self.work.get().saturating_add(n));
    }

    fn tired(&self) -> bool {
        self.work.get() > WORK
    }

    fn href(&self, url: &str, image: bool) -> String {
        let url = safe_url(url, image);
        if url.starts_with('#') && url.len() > 1 && !self.me.is_empty() { escape(&format!("{}{url}", self.me)) } else { escape(&url) }
    }

    fn blocks(&self, lines: &[&str], depth: usize) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut para: Vec<String> = Vec::new();
        let flush = |out: &mut Vec<String>, para: &mut Vec<String>| {
            if !para.is_empty() {
                out.push(format!("<p>{}</p>", self.inline(&para.join("\n"), 0)));
                para.clear();
            }
        };
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            let s = line.trim();
            if let Some((c, n, lang)) = fence_open(line) {
                flush(&mut out, &mut para);
                i += 1;
                let mut code = vec![];
                while i < lines.len() && !fence_close(lines[i], c, n) {
                    code.push(lines[i]);
                    i += 1;
                }
                i += 1;
                let class = if lang.is_empty() { String::new() } else { format!(" class=\"language-{}\"", escape(&lang)) };
                out.push(format!("<pre><code{class}>{}</code></pre>", escape(&code.join("\n"))));
                continue;
            }
            if s.is_empty() {
                flush(&mut out, &mut para);
                i += 1;
                continue;
            }
            if let Some(end) = hidden_until(s) {
                // comments, scripts, styles and the like: not shown
                flush(&mut out, &mut para);
                while i < lines.len() && !lines[i].to_ascii_lowercase().contains(&end) {
                    i += 1;
                }
                i += 1;
                continue;
            }
            let hashes = s.bytes().take_while(|c| *c == b'#').count();
            if (1..=6).contains(&hashes) && s[hashes..].starts_with(char::is_whitespace) {
                flush(&mut out, &mut para);
                let mut title = s[hashes..].trim();
                // closing hashes ("## Title ##")
                let stripped = title.trim_end_matches('#');
                if stripped.len() != title.len() && (stripped.is_empty() || stripped.ends_with(char::is_whitespace)) {
                    title = stripped.trim_end();
                }
                out.push(format!("<h{hashes} id=\"{}\">{}</h{hashes}>", escape(&slug(title)), self.inline(title, 0)));
                i += 1;
                continue;
            }
            if !para.is_empty() && (s.bytes().all(|c| c == b'=') || s.bytes().all(|c| c == b'-')) {
                // the line before, underlined: a heading
                let n = if s.starts_with('=') { 1 } else { 2 };
                let title = para.iter().map(|l| l.trim_end()).collect::<Vec<_>>().join(" ");
                para.clear();
                out.push(format!("<h{n} id=\"{}\">{}</h{n}>", escape(&slug(&title)), self.inline(&title, 0)));
                i += 1;
                continue;
            }
            if is_rule(s) {
                flush(&mut out, &mut para);
                out.push("<hr>".into());
                i += 1;
                continue;
            }
            if s.starts_with('>') {
                flush(&mut out, &mut para);
                let mut quote: Vec<&str> = vec![];
                while i < lines.len() && lines[i].trim_start().starts_with('>') {
                    let t = &lines[i].trim_start()[1..];
                    quote.push(t.strip_prefix(' ').unwrap_or(t));
                    i += 1;
                }
                let alert = quote.first().map(|q| q.trim())
                    .and_then(|q| ALERTS.iter().find(|a| q.eq_ignore_ascii_case(&format!("[!{a}]"))));
                let body = if alert.is_some() { &quote[1..] } else { &quote[..] };
                let inner = if depth >= MAX_DEPTH { format!("<p>{}</p>", escape(&body.join("\n"))) } else { self.blocks(body, depth + 1) };
                out.push(match alert {
                    Some(a) => format!("<blockquote class=\"alert {}\"><p class=\"alert-title\">{}{}</p>\n{inner}</blockquote>",
                                       a.to_lowercase(), &a[..1], a[1..].to_lowercase()),
                    None => format!("<blockquote>{inner}</blockquote>"),
                });
                continue;
            }
            if s.contains('|') && i + 1 < lines.len() && is_table_rule(lines[i + 1]) && table_cells(lines[i + 1]).len() == table_cells(s).len() {
                flush(&mut out, &mut para);
                let head = table_cells(s);
                let aligns: Vec<&str> = table_cells(lines[i + 1]).iter().map(|c| match (c.starts_with(':'), c.ends_with(':')) {
                    (true, true) => "center",
                    (false, true) => "right",
                    (true, false) => "left",
                    _ => "",
                }).collect();
                i += 2;
                let cell = |tag: &str, text: &str, n: usize| {
                    let style = aligns.get(n).filter(|a| !a.is_empty()).map(|a| format!(" style=\"text-align:{a}\"")).unwrap_or_default();
                    format!("<{tag}{style}>{}</{tag}>", self.inline(text, 0))
                };
                let mut rows = vec![format!("<tr>{}</tr>", head.iter().enumerate().map(|(n, c)| cell("th", c, n)).collect::<String>())];
                while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                    rows.push(format!("<tr>{}</tr>", table_cells(lines[i]).iter().enumerate().map(|(n, c)| cell("td", c, n)).collect::<String>()));
                    i += 1;
                }
                out.push(format!("<table>{}</table>", rows.concat()));
                continue;
            }
            if let Some((indent0, ordered0, ..)) = list_marker(line) {
                flush(&mut out, &mut para);
                let mut block: Vec<&str> = vec![];
                while i < lines.len() {
                    let ln = lines[i];
                    let t = ln.trim();
                    if !block.is_empty() {
                        if list_marker(ln).is_some_and(|(ind, ord, ..)| ind <= indent0 + 1 && ord != ordered0) {
                            break; // a new list of the other kind at the same level
                        }
                        if !ln.starts_with(' ') && !t.is_empty() && (is_rule(t) || (list_marker(ln).is_none()
                            && (t.starts_with('#') || t.starts_with('>') || t.starts_with("```") || t.starts_with("~~~"))))
                        {
                            break;
                        }
                    }
                    if t.is_empty() {
                        // a blank line ends the list unless the list (or an item's text) carries on after it
                        let next = lines.get(i + 1).copied().unwrap_or("");
                        if list_marker(next).is_some() || (next.starts_with("  ") && !next.trim().is_empty()) {
                            block.push("");
                            i += 1;
                            continue;
                        }
                        break;
                    }
                    block.push(ln);
                    i += 1;
                }
                out.push(self.list(&block, depth));
                continue;
            }
            if line.starts_with("    ") && para.is_empty() {
                let mut code: Vec<&str> = vec![];
                while i < lines.len() && (lines[i].starts_with("    ") || lines[i].trim().is_empty()) {
                    code.push(lines[i].get(4..).unwrap_or(""));
                    i += 1;
                }
                while code.last().is_some_and(|l| l.trim().is_empty()) {
                    code.pop();
                }
                out.push(format!("<pre><code>{}</code></pre>", escape(&code.join("\n"))));
                continue;
            }
            if html_line(s, !para.is_empty()) {
                // HTML in Markdown (badges, <details>, centred pictures): kept up to the next blank line, without
                // scripts, styles, event handlers and the like
                flush(&mut out, &mut para);
                let mut html = vec![];
                while i < lines.len() && !lines[i].trim().is_empty() {
                    html.push(lines[i].trim());
                    i += 1;
                }
                out.push(self.clean_html(&html.join("\n")));
                continue;
            }
            para.push(if line.ends_with("  ") { format!("{s}  ") } else { s.to_string() });
            i += 1;
        }
        flush(&mut out, &mut para);
        out.join("\n")
    }

    fn list(&self, block: &[&str], depth: usize) -> String {
        let Some((indent, ordered, ..)) = block.first().and_then(|l| list_marker(l)) else { return String::new() };
        if depth >= MAX_DEPTH {
            return format!("<p>{}</p>", escape(&block.join("\n")));
        }
        let start = if ordered {
            block[0].trim_start().bytes().take_while(u8::is_ascii_digit).fold(0u64, |n, d| n * 10 + u64::from(d - b'0'))
        } else {
            1
        };
        let mut items: Vec<(usize, Vec<&str>)> = vec![];
        for ln in block {
            match list_marker(ln) {
                Some((ind, _, off, text)) if ind <= indent + 1 => items.push((off, vec![text])),
                _ => {
                    if let Some((off, lines)) = items.last_mut() {
                        let lead = ln.len() - ln.trim_start_matches(' ').len();
                        lines.push(&ln[lead.min(*off)..]);
                    }
                }
            }
        }
        let mut html = String::new();
        for (_, lines) in &items {
            let task = lines[0].strip_prefix('[').and_then(|r| {
                let mark = r.chars().next().filter(|c| matches!(c, ' ' | 'x' | 'X'))?;
                let rest = r[1..].strip_prefix(']')?;
                (rest.is_empty() || rest.starts_with(' ')).then(|| (mark, rest.trim_start()))
            });
            let (first, class) = match task {
                Some((mark, rest)) => (format!("{} {rest}", if mark == ' ' { '\u{2610}' } else { '\u{2611}' }), " class=\"task\""),
                None => (lines[0].to_string(), ""),
            };
            let mut own: Vec<&str> = vec![first.as_str()];
            own.extend(lines[1..].iter().copied());
            while own.len() > 1 && own.last().is_some_and(|l| l.trim().is_empty()) {
                own.pop();
            }
            let loose = own.iter().any(|l| l.trim().is_empty());
            let inner = self.blocks(&own, depth + 1);
            let inner = if loose { inner } else { unwrap_first_p(&inner) };
            html.push_str(&format!("<li{class}>{inner}</li>"));
        }
        let tag = if ordered { "ol" } else { "ul" };
        let start = if ordered && start != 1 { format!(" start=\"{start}\"") } else { String::new() };
        format!("<{tag}{start}>{html}</{tag}>")
    }

    /// Some HTML from a Markdown file without what could run, load a page or change Pelagic's page.
    fn clean_html(&self, raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut i = 0;
        while i < raw.len() {
            let Some(lt) = raw[i..].find('<') else {
                out.push_str(&raw[i..]);
                break;
            };
            out.push_str(&raw[i..i + lt]);
            let at = i + lt;
            if raw[at..].starts_with("<!--") {
                i = raw[at..].find("-->").map_or(raw.len(), |e| at + e + 3);
                continue;
            }
            match tag_at(&raw[at..]) {
                Some(tag) if !tag.closing && HIDDEN_TAGS.contains(&tag.name.as_str()) => {
                    // a script, a style and the like: left out with all that's in it
                    let rest = raw[at..].to_ascii_lowercase();
                    i = match rest.find(&format!("</{}", tag.name)) {
                        Some(c) => at + c + rest[c..].find('>').map_or(rest.len() - c, |g| g + 1),
                        None => raw.len(),
                    };
                }
                Some(tag) => {
                    if allowed(&tag.name) {
                        out.push_str(&self.clean_tag(&raw[at..at + tag.len], &tag));
                    }
                    i = at + tag.len;
                }
                None => {
                    out.push_str("&lt;");
                    i = at + 1;
                }
            }
        }
        out
    }

    /// A tag rebuilt from its name and the harmless attributes it has.
    fn clean_tag(&self, raw: &str, tag: &Tag) -> String {
        if tag.closing {
            return if VOID_TAGS.contains(&tag.name.as_str()) { String::new() } else { format!("</{}>", tag.name) };
        }
        let inner = raw.get(1 + tag.name.len()..raw.len() - 1).unwrap_or("");
        let b = inner.as_bytes();
        let mut out = format!("<{}", tag.name);
        let mut i = 0;
        while i < b.len() {
            while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
                i += 1;
            }
            let start = i;
            while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'/') {
                i += 1;
            }
            if i == start {
                i += 1;
                continue;
            }
            let name = inner[start..i].to_ascii_lowercase();
            let mut j = i;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let mut value: Option<&str> = None;
            if b.get(j) == Some(&b'=') {
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if let Some(&q) = b.get(j).filter(|q| matches!(q, b'"' | b'\'')) {
                    let from = j + 1;
                    let to = b[from..].iter().position(|c| *c == q).map_or(b.len(), |p| from + p);
                    value = Some(&inner[from..to]);
                    i = (to + 1).min(b.len());
                } else {
                    let mut to = j;
                    while to < b.len() && !b[to].is_ascii_whitespace() {
                        to += 1;
                    }
                    value = Some(&inner[j..to]);
                    i = to;
                }
            }
            if !ATTRS.contains(&name.as_str()) {
                continue;
            }
            match value {
                None if BOOL_ATTRS.contains(&name.as_str()) => {
                    out.push(' ');
                    out.push_str(&name);
                }
                None => {}
                Some(v) if URL_ATTRS.contains(&name.as_str()) => {
                    if let Some(v) = unentity(v) {
                        out.push_str(&format!(" {name}=\"{}\"", self.href(&v, name != "href")));
                    }
                }
                Some(v) => out.push_str(&format!(" {name}=\"{}\"", escape(&unentity(v).unwrap_or_else(|| v.to_string())))),
            }
        }
        out.push('>');
        out
    }

    /// `[text](address)`, `[text][name]` or `[name]` at `at` (a picture with `image`) -> its HTML and where it ends.
    fn link_at(&self, s: &str, at: usize, image: bool, depth: usize) -> Option<(String, usize)> {
        let b = s.as_bytes();
        let close = bracket_end(s, at);
        self.spent(close.map_or(600, |c| c - at));
        let close = close?;
        let text = &s[at + 1..close];
        let (url, end) = if b.get(close + 1) == Some(&b'(') {
            let dest = link_dest(s, close + 2);
            self.spent(dest.as_ref().map_or(1500, |(_, end)| end - close));
            dest?
        } else {
            if self.refs.is_empty() {
                return None;
            }
            let (label, end) = match b.get(close + 1) {
                Some(b'[') => {
                    let c2 = bracket_end(s, close + 1)?;
                    let l = &s[close + 2..c2];
                    (if l.trim().is_empty() { text } else { l }, c2 + 1)
                }
                _ => (text, close + 1),
            };
            (self.refs.get(&norm_label(label))?.clone(), end)
        };
        let html = if image {
            format!("<img src=\"{}\" alt=\"{}\">", self.href(&url, true), escape(text))
        } else {
            let inner = if depth < 4 { self.inline(text, depth + 1) } else { escape(text) };
            format!("<a href=\"{}\">{inner}</a>", self.href(&url, false))
        };
        Some((html, end))
    }

    /// Code, links, pictures, inline HTML and bare addresses become tokens (finished HTML); what is left is plain text.
    fn protect(&self, s: &str, toks: &mut Vec<String>, depth: usize) -> String {
        let b = s.as_bytes();
        let (mut out, mut i) = (String::with_capacity(s.len()), 0);
        while i < b.len() {
            if self.tired() {
                out.push_str(&s[i..]);
                break;
            }
            match b[i] {
                b'`' => {
                    let n = b[i..].iter().take_while(|c| **c == b'`').count();
                    let stop = (i + n + SPAN).min(b.len());
                    let (mut j, mut end) = (i + n, None);
                    while j < stop {
                        if b[j] == b'`' {
                            let m = b[j..].iter().take_while(|c| **c == b'`').count();
                            if m == n {
                                end = Some(j);
                                break;
                            }
                            j += m;
                        } else {
                            j += 1;
                        }
                    }
                    self.spent(j - i);
                    match end {
                        Some(e) => {
                            let code = &s[i + n..e];
                            // one space at each end is padding ("`` `x` ``")
                            let code = if code.len() > 2 && code.starts_with(' ') && code.ends_with(' ') { &code[1..code.len() - 1] } else { code };
                            out.push_str(&token(toks, format!("<code>{}</code>", escape(&code.replace('\n', " ")))));
                            i = e + n;
                        }
                        None => {
                            out.push_str(&s[i..i + n]);
                            i += n;
                        }
                    }
                }
                b'!' if b.get(i + 1) == Some(&b'[') => match self.link_at(s, i + 1, true, depth) {
                    Some((html, end)) => {
                        out.push_str(&token(toks, html));
                        i = end;
                    }
                    None => {
                        out.push('!');
                        i += 1;
                    }
                },
                b'[' => match self.link_at(s, i, false, depth) {
                    Some((html, end)) => {
                        out.push_str(&token(toks, html));
                        i = end;
                    }
                    None => {
                        out.push('[');
                        i += 1;
                    }
                },
                b'<' => {
                    if let Some(len) = autolink_at(&s[i..]) {
                        let url = &s[i + 1..i + len - 1];
                        out.push_str(&token(toks, format!("<a href=\"{u}\">{u}</a>", u = escape(url))));
                        i += len;
                    } else if let Some(tag) = tag_at(&s[i..]).filter(|t| INLINE_TAGS.contains(&t.name.as_str())) {
                        out.push_str(&token(toks, self.clean_tag(&s[i..i + tag.len], &tag)));
                        i += tag.len;
                    } else {
                        out.push('<');
                        i += 1;
                    }
                }
                b'h' if (s[i..].starts_with("http://") || s[i..].starts_with("https://"))
                    && !s[..i].chars().next_back().is_some_and(|p| is_word(p) || matches!(p, '"' | '=' | '>' | '/' | '<')) =>
                {
                    let stop = s[i..].find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).unwrap_or(s.len() - i);
                    let url = trim_url(&s[i..i + stop]);
                    let bare = if url.starts_with("https") { 8 } else { 7 };
                    if url.len() > bare {
                        out.push_str(&token(toks, format!("<a href=\"{u}\">{u}</a>", u = escape(url))));
                        i += url.len();
                    } else {
                        out.push('h');
                        i += 1;
                    }
                }
                b'\\' if b.get(i + 1).is_some_and(u8::is_ascii_punctuation) => {
                    // a backslash before punctuation: the punctuation as it is
                    out.push_str(&token(toks, escape(&char::from(b[i + 1]).to_string())));
                    i += 2;
                }
                _ => {
                    let c = s[i..].chars().next().unwrap_or(' ');
                    out.push(c);
                    i += c.len_utf8();
                }
            }
        }
        out
    }

    /// `delim x delim` -> `open x close`, where the first delimiter has text right after it and the second has text
    /// right before it (and, for `*` and `_`, neither is inside a word).
    fn wrap(&self, s: &str, delim: &str, open: &str, close: &str, kind: Em) -> String {
        if !s.contains(delim) {
            return s.to_string();
        }
        let (b, d) = (s.as_bytes(), delim.as_bytes());
        let dc = char::from(d[0]);
        let (mut out, mut i) = (String::with_capacity(s.len() + 16), 0);
        while i < s.len() {
            if b[i..].starts_with(d) && !self.tired() {
                let after = s[i + d.len()..].chars().next();
                let before = s[..i].chars().next_back();
                let opens = after.is_some_and(|c| !c.is_whitespace() && c != dc)
                    && match kind {
                        Em::Star | Em::Under => before.is_none_or(|c| !is_word(c) && c != dc),
                        Em::Strong | Em::Strike => true,
                    };
                if opens {
                    let from = i + d.len();
                    let end = (from + SPAN).min(s.len());
                    let (mut j, mut found) = (from + 1, None);
                    while j + d.len() <= end {
                        if b[j..].starts_with(d) {
                            let prev = s[..j].chars().next_back();
                            let next = s[j + d.len()..].chars().next();
                            let closes = prev.is_some_and(|c| !c.is_whitespace() && c != dc)
                                && match kind {
                                    Em::Under => next.is_none_or(|c| !is_word(c) && c != dc),
                                    _ => next != Some(dc),
                                };
                            if closes {
                                found = Some(j);
                                break;
                            }
                        }
                        j += 1;
                    }
                    self.spent(j - from);
                    if let Some(j) = found {
                        out.push_str(open);
                        out.push_str(&s[from..j]);
                        out.push_str(close);
                        i = j + d.len();
                        continue;
                    }
                }
            }
            let c = s[i..].chars().next().unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
        }
        out
    }

    /// Markdown text within a block, as HTML.
    fn inline(&self, s: &str, depth: usize) -> String {
        let mut toks: Vec<String> = Vec::new();
        let kept = self.protect(s, &mut toks, depth);
        let text = escape(&kept);
        let text = self.wrap(&text, "***", "<strong><em>", "</em></strong>", Em::Star);
        let text = self.wrap(&text, "**", "<strong>", "</strong>", Em::Strong);
        let text = self.wrap(&text, "__", "<strong>", "</strong>", Em::Under);
        let text = self.wrap(&text, "*", "<em>", "</em>", Em::Star);
        let text = self.wrap(&text, "_", "<em>", "</em>", Em::Under);
        let text = self.wrap(&text, "~~", "<del>", "</del>", Em::Strike);
        // two spaces or a backslash at the end of a line: a line break
        let lines: Vec<&str> = text.split('\n').collect();
        let last = lines.len() - 1;
        let text = lines.iter().enumerate().map(|(n, l)| {
            let t = l.trim_end_matches(' ');
            if n < last && l.len() - t.len() >= 2 {
                format!("{t}<br>")
            } else if n < last && t.ends_with('\\') {
                format!("{}<br>", &t[..t.len() - 1])
            } else {
                l.to_string()
            }
        }).collect::<Vec<_>>().join("\n");
        // the tokens back (a token only ever holds finished HTML)
        let mut out = String::with_capacity(text.len());
        for (n, part) in text.split('\0').enumerate() {
            if n % 2 == 1 {
                out.push_str(part.parse::<usize>().ok().and_then(|k| toks.get(k)).map_or("", String::as_str));
            } else {
                out.push_str(part);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(text: &str) -> String {
        markdown_to_html(text, "file:///C:/v/fileview-1.html")
    }

    #[test]
    fn kinds_by_name() {
        assert_eq!(kind_of("Notes.MD"), Some(Kind::Markdown));
        assert_eq!(kind_of("a.b.markdown"), Some(Kind::Markdown));
        assert_eq!(kind_of("run.log"), Some(Kind::Text));
        assert_eq!(kind_of(".gitignore"), Some(Kind::Text));
        assert_eq!(kind_of("README"), Some(Kind::Text));
        assert_eq!(kind_of("pic.png"), None);
        assert_eq!(kind_of("page.html"), None);
        assert_eq!(kind_of("noext"), None);
        assert!([".md", ".markdown", ".txt"].iter().all(|t| OPEN_WITH.contains(t)));
    }

    #[test]
    fn the_bars_links_are_recognised() {
        assert_eq!(action_of("file:///C:/v/fileview-1.html?pelagic=file-source").as_deref(), Some("file-source"));
        assert_eq!(action_of("file:///C:/v/fileview-1.html?v=2&pelagic=file-theme-sepia#x").as_deref(), Some("file-theme-sepia"));
        assert_eq!(action_of("file:///C:/v/fileview-1.html"), None);
        assert_eq!(action_of("file:///C:/v/a.html?pelagic=other"), None);
        assert_eq!(action_of("file:///C:/v/a.html?pelagic=file-%3Cscript%3E"), None);
    }

    #[test]
    fn text_is_read_whatever_its_encoding() {
        assert_eq!(decode(b"\xEF\xBB\xBFa\r\nb\rc"), "a\nb\nc");
        assert_eq!(decode("\u{FEFF}hi \u{e9}".as_bytes()), "hi \u{e9}");
        let mut le = vec![0xFF, 0xFE];
        le.extend("h\u{e9}!".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode(&le), "h\u{e9}!");
        let mut be = vec![0xFE, 0xFF];
        be.extend("ok".encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode(&be), "ok");
        assert_eq!(decode(b"caf\xE9 \x93q\x94 \x80"), "caf\u{e9} \u{201c}q\u{201d} \u{20ac}", "Windows-1252");
        assert_eq!(decode(b"caf\xE9"), "caf\u{e9}", "even when the odd character is the last one");
        // a character cut in two by the size limit doesn't turn the file into 1252
        let mut big = "a".repeat(MAX_BYTES - 1);
        big.push('\u{e9}');
        assert_eq!(decode(big.as_bytes()), "a".repeat(MAX_BYTES - 1));
    }

    #[test]
    fn json_keeps_its_key_order() {
        assert_eq!(pretty_json("{\"b\":1,\"a\":[1,2,{}],\"c\":{\"d\":\"x, y: {z}\"}}").as_deref(),
                   Some("{\n  \"b\": 1,\n  \"a\": [\n    1,\n    2,\n    {}\n  ],\n  \"c\": {\n    \"d\": \"x, y: {z}\"\n  }\n}"));
        assert_eq!(pretty_json("[]").as_deref(), Some("[]"));
        assert_eq!(pretty_json("{\"s\":\"a\\\"b\"}").as_deref(), Some("{\n  \"s\": \"a\\\"b\"\n}"));
        assert_eq!(pretty_json("not json"), None);
    }

    #[test]
    fn headings_paragraphs_and_rules() {
        let h = md("# Title ##\n\nSome *words* and **more** and `code <b>`.\nNext line  \nbroken\\\nagain\n\n---\n\nSetext\n======\nOther\n---");
        assert!(h.contains("<h1 id=\"title\">Title</h1>"), "{h}");
        assert!(h.contains("<em>words</em>") && h.contains("<strong>more</strong>"), "{h}");
        assert!(h.contains("<code>code &lt;b&gt;</code>"), "{h}");
        assert!(h.contains("Next line<br>\nbroken<br>\nagain"), "{h}");
        assert!(h.contains("<hr>") && h.contains("<h1 id=\"setext\">Setext</h1>") && h.contains("<h2 id=\"other\">Other</h2>"), "{h}");
        assert!(md("C# is fine\n\n## C#").contains("<h2 id=\"c\">C#</h2>"));
    }

    #[test]
    fn emphasis_stays_out_of_words_and_code() {
        assert_eq!(md("snake_case_name and 2*3*4"), "<p>snake_case_name and 2*3*4</p>");
        assert!(md("an _italic_ word").contains("<em>italic</em>"));
        assert!(md("~~gone~~").contains("<del>gone</del>"));
        assert!(md("***both***").contains("<strong><em>both</em></strong>"));
        assert!(md("**bold *and* italic**").contains("<strong>bold <em>and</em> italic</strong>"));
        let code = md("`**not bold**`");
        assert!(code.contains("<code>**not bold**</code>") && !code.contains("<strong>"), "{code}");
        assert!(md("**unfinished").contains("**unfinished"));
        assert!(md("a * b * c").contains("a * b * c"));
        assert!(md("\\*not\\* \\_this\\_").contains("*not* _this_"));
    }

    #[test]
    fn links_and_pictures_are_made_safe() {
        let h = md("[site](https://example.com/a_b_c \"Title\") ![pic](img/a.png) <https://x.org/y> and https://z.org/p, [bad](javascript:alert(1)) [mixed](JaVa\tScRiPt:1)");
        assert!(h.contains("<a href=\"https://example.com/a_b_c\">site</a>"), "{h}");
        assert!(h.contains("<img src=\"img/a.png\" alt=\"pic\">"), "{h}");
        assert!(h.contains("<a href=\"https://x.org/y\">https://x.org/y</a>"), "{h}");
        assert!(h.contains("<a href=\"https://z.org/p\">https://z.org/p</a>,"), "{h}");
        assert!(!h.to_lowercase().contains("javascript"), "{h}");
        assert!(h.contains("<a href=\"#\">bad</a> "), "{h}");
        // in-page links stay on the page
        assert!(md("[up](#top)").contains("href=\"file:///C:/v/fileview-1.html#top\""));
        // a data: picture is fine, a data: link is not
        assert!(md("![x](data:image/png;base64,AAAA)").contains("src=\"data:image/png;base64,AAAA\""));
        assert!(md("[x](data:text/html,<b>)").contains("href=\"#\""));
        assert!(md("![x](data:image/svg+xml,<svg>)").contains("src=\"#\""));
        // addresses with brackets in them, badges, links by name
        assert!(md("[w](https://en.wikipedia.org/wiki/Foo_(bar)) and (https://a.org/x_(y))")
            .contains("href=\"https://en.wikipedia.org/wiki/Foo_(bar)\">w</a> and (<a href=\"https://a.org/x_(y)\">"));
        assert!(md("[![b](https://img.example/b.svg)](https://site.example/)")
            .contains("<a href=\"https://site.example/\"><img src=\"https://img.example/b.svg\" alt=\"b\"></a>"));
        let r = md("See [the docs][Docs] and [Docs] and ![logo][].\n\n[docs]: https://docs.example/ \"Docs\"\n[logo]: <img/logo.png>");
        assert!(r.contains("<a href=\"https://docs.example/\">the docs</a> and <a href=\"https://docs.example/\">Docs</a>"), "{r}");
        assert!(r.contains("<img src=\"img/logo.png\" alt=\"logo\">") && !r.contains("[docs]:"), "{r}");
        assert!(md("[not defined] and [^1]").contains("[not defined] and [^1]"));
    }

    #[test]
    fn text_is_escaped_and_html_is_cleaned() {
        let h = md("Text <script>alert(1)</script> & <b>bold</b> <img src=x onerror=alert(1)> <foo> Press <kbd>Ctrl</kbd>");
        assert!(!h.contains("<script") && h.contains("&lt;script&gt;"), "{h}");
        assert!(h.contains("&amp;") && h.contains("<b>bold</b>") && h.contains("<img src=\"x\">") && !h.contains("onerror"), "{h}");
        assert!(h.contains("&lt;foo&gt;") && h.contains("<kbd>Ctrl</kbd>"), "{h}");
        let b = md("<div onclick=\"x()\" style=\"position:fixed\">hi <img src=\"a.png\" onerror=alert(1)/> <script>bad()</script><a href=\"javascript:x\">l</a><a href=\"&#106;avascript:y\">m</a></div>");
        assert!(b.contains("<div>hi <img src=\"a.png\"> <a href=\"#\">l</a><a>m</a></div>"), "{b}");
        let lower = b.to_lowercase();
        assert!(!lower.contains("onclick") && !lower.contains("onerror") && !lower.contains("script") && !lower.contains("bad()"), "{b}");
        assert!(md("<iframe src=\"https://evil.example/\"></iframe>").trim().is_empty());
        assert!(md("<script>\nalert(1)\n</script>\n\nafter").trim() == "<p>after</p>");
        assert_eq!(md("<!-- a note\nover lines -->\nvisible"), "<p>visible</p>");
        let centred = md("<p align=\"center\">\n    <img src=\"logo.png\" width=\"200\">\n</p>\n\n**after**");
        assert!(centred.contains("<p align=\"center\">\n<img src=\"logo.png\" width=\"200\">\n</p>") && centred.contains("<strong>after</strong>"), "{centred}");
        let details = md("<details open>\n<summary>More</summary>\n\nHidden *text*\n\n</details>");
        assert!(details.contains("<details open>\n<summary>More</summary>") && details.contains("<p>Hidden <em>text</em></p>"), "{details}");
    }

    #[test]
    fn code_blocks() {
        let h = md("```rust\nfn main() {}\n<b>\n```\n\n    indented\n    code\n\nafter");
        assert!(h.contains("<pre><code class=\"language-rust\">fn main() {}\n&lt;b&gt;</code></pre>"), "{h}");
        assert!(h.contains("<pre><code>indented\ncode</code></pre>") && h.contains("<p>after</p>"), "{h}");
        // an unfinished fence takes the rest of the file; a fence with a language doesn't end one
        assert!(md("```\nnever closed\n# not a heading").contains("# not a heading</code>"));
        assert!(md("````\n```js\n````").contains("<code>```js</code>"));
        // a link definition inside code is code
        assert!(md("```\n[a]: https://x.example/\n```").contains("[a]: https://x.example/"));
    }

    #[test]
    fn lists() {
        let h = md("- one\n- two\n  - inner a\n  - inner b\n- three\n\n1. first\n2. second\n\n3. numbered on\n\n- [x] done\n- [ ] todo");
        assert!(h.contains("<ul><li>one</li><li>two<ul><li>inner a</li><li>inner b</li></ul></li><li>three</li></ul>"), "{h}");
        assert!(h.contains("<ol><li>first</li><li>second</li><li>numbered on</li></ol>"), "{h}");
        assert!(h.contains("<li class=\"task\">\u{2611} done</li><li class=\"task\">\u{2610} todo</li>"), "{h}");
        assert!(md("3. start\n4. here").contains("<ol start=\"3\">"));
        // bullets after numbers are another list
        assert!(md("1. a\n- b").contains("</ol>\n<ul><li>b</li></ul>"));
        // code and more text inside an item
        let steps = md("1. Install:\n   ```\n   cargo build\n   ```\n2. Run it\n   on the command line");
        assert!(steps.contains("<ol><li>Install:<pre><code>cargo build</code></pre></li><li>Run it\non the command line</li></ol>"), "{steps}");
        // a rule ends a list
        assert!(md("- a\n---").contains("<ul><li>a</li></ul>\n<hr>"));
    }

    #[test]
    fn quotes_alerts_and_tables() {
        let h = md("> quoted *text*\n> more\n>\n> > deeper\n\n| A | B |\n|:--|--:|\n| 1 | `x|y` |\n| 2 | 3 |");
        assert!(h.contains("<blockquote><p>quoted <em>text</em>\nmore</p>\n<blockquote><p>deeper</p></blockquote></blockquote>"), "{h}");
        assert!(h.contains("<table><tr><th style=\"text-align:left\">A</th><th style=\"text-align:right\">B</th></tr>"), "{h}");
        assert!(h.contains("<td style=\"text-align:left\">2</td><td style=\"text-align:right\">3</td></tr></table>"), "{h}");
        let alert = md("> [!WARNING]\n> Mind the *gap*.");
        assert!(alert.contains("<blockquote class=\"alert warning\"><p class=\"alert-title\">Warning</p>\n<p>Mind the <em>gap</em>.</p></blockquote>"), "{alert}");
        // not a table: the rule doesn't fit the header
        assert!(!md("a | b\n---").contains("<table>"));
    }

    #[test]
    fn nothing_hangs_overflows_or_breaks_a_character() {
        let started = std::time::Instant::now();
        let deep_quote = format!("{} deep", ">".repeat(5000));
        assert!(md(&deep_quote).contains("deep"));
        let deep_list = (0..1000).map(|n| format!("{}- item", " ".repeat(n * 2))).collect::<Vec<_>>().join("\n");
        assert!(md(&deep_list).contains("item"));
        assert!(md(&"[".repeat(200_000)).len() > 100);
        assert!(md(&"*a ".repeat(100_000)).len() > 100);
        assert!(md(&"`a".repeat(100_000)).len() > 100);
        assert!(md(&"[x](".repeat(50_000)).len() > 100);
        assert!(md(&"![".repeat(100_000)).len() > 100);
        assert!(md(&"_a ".repeat(100_000)).len() > 100);
        assert!(md(&"<div>".repeat(50_000)).len() > 100);
        // every scanner over text that is mostly characters of more than one byte
        for piece in ["\u{e9}[<`*_~(", "\u{65e5}\u{672c}[x](\u{8a9e}", "<\u{e9}\u{e9}>", "\u{1f600}**\u{1f600}", "[\u{e9}](h\u{e9}", "https://\u{e9}.x/\u{e9}) "] {
            let text = piece.repeat(20_000);
            assert!(!md(&text).is_empty(), "{piece}");
            assert!(!md(&format!("- {text}\n> {text}\n| {text} |\n|---|")).is_empty(), "{piece}");
        }
        assert!(started.elapsed().as_secs() < 60, "took {:?}", started.elapsed());
    }

    #[test]
    fn the_page_has_the_bar_the_text_and_no_script() {
        let page = file_page(&FilePage {
            name: "notes <1>.md", folder: "C:\\n", base: "file:///C:/n/", me: "file:///C:/v/fileview-1.html?v=3#x", kind: Kind::Markdown,
            formatted: true, theme: "sepia", text: "# Hi\n\n[next](other.md)", note: "",
        });
        assert!(page.contains("<title>notes &lt;1&gt;.md</title>") && page.contains("<h1 id=\"hi\">Hi</h1>"), "{page}");
        assert!(page.contains("href=\"file:///C:/v/fileview-1.html?pelagic=file-source\">Show source</a>"), "{page}");
        assert!(page.contains("file-theme-dark") && page.contains("class=\"on\">Sepia</a>") && page.contains("#f4ecd8"), "{page}");
        assert!(page.contains("<base href=\"file:///C:/n/\">") && page.contains("href=\"other.md\""), "{page}");
        assert!(page.contains("Content-Security-Policy") && page.contains("default-src 'none'") && !page.contains("<script"), "{page}");
        let source = file_page(&FilePage { formatted: false, text: "# Hi <b>", name: "a.md", folder: "", base: "", me: "", kind: Kind::Markdown, theme: "dark", note: "Only the start." });
        assert!(source.contains("<pre class=\"text\"># Hi &lt;b&gt;</pre>") && source.contains("Show formatted") && source.contains("Only the start."), "{source}");
        let json = file_page(&FilePage { formatted: false, text: "{\"a\":1}", name: "d.JSON", folder: "", base: "", me: "", kind: Kind::Text, theme: "nonsense", note: "" });
        assert!(json.contains("{\n  &quot;a&quot;: 1\n}") && !json.contains("Show source") && json.contains("#16181d"), "{json}");
        let long = "x".repeat(MAX_FORMATTED + 1);
        let big = file_page(&FilePage { formatted: true, text: &long, name: "big.md", folder: "", base: "", me: "", kind: Kind::Markdown, theme: "dark", note: "" });
        assert!(big.contains("shown as text") && big.contains("<pre class=\"text\">") && !big.contains("Show source"), "a very long file isn't formatted");
    }
}
