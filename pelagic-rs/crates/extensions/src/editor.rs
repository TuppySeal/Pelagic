//! "New site script or style" / "Edit extension" (extensions_ui.py `ScriptEditor` and `ExtensionsDialog._edit`):
//! what the form shows for an extension, and the code it saves.

use crate::meta::{header_for, parse_meta, plain_site, sites_from_text};
use crate::store::{Extension, KIND_CUSTOM, KIND_STYLE};

/// The editor's fields.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorFields {
    /// The "Type" box: true = Style (CSS), false = Script (JavaScript).
    pub style: bool,
    pub name: String,
    /// "youtube.com, reddit.com" (empty: every site).
    pub sites: String,
    /// The CSS of a style, or the script's code without its header.
    pub body: String,
}

/// Fields for a new item (`ext` None, `code` "") or for editing `ext` whose code is `code`.
pub fn fields(ext: Option<&Extension>, code: &str) -> EditorFields {
    let meta = parse_meta(code);
    let mut shown: Vec<String> = vec![];
    for p in meta.sites() {
        let plain = plain_site(&p);
        if !shown.contains(&plain) {
            shown.push(plain);
        }
    }
    let mut body = code.to_string();
    let mut is_style = false;
    if ext.is_some_and(|e| e.kind == KIND_STYLE) {
        is_style = true;
        if let Some(css) = style_css(code) {
            body = css;
        }
    } else if !code.is_empty() {
        if let Some(i) = code.find("==/UserScript==") {
            body = code[i + "==/UserScript==".len()..].trim_start_matches('\n').to_string();
        }
    }
    EditorFields { style: is_style || ext.is_none(), name: ext.map(|e| e.name.clone()).unwrap_or_default(), sites: shown.join(", "), body }
}

/// The CSS inside a saved style's `GM_addStyle("…");`.
pub fn style_css(code: &str) -> Option<String> {
    let start = code.find("GM_addStyle(")? + "GM_addStyle(".len();
    let end = code.rfind(");")?;
    if end < start {
        return None;
    }
    serde_json::from_str::<String>(&code[start..end]).ok()
}

/// "Save": the code and kind to install. A style runs at document start, a script when the page is ready.
pub fn result_code(f: &EditorFields) -> (String, &'static str) {
    let sites = sites_from_text(&f.sites);
    let name = f.name.trim();
    if f.style {
        let css = serde_json::to_string(&f.body).unwrap();
        (header_for(name, &sites, "document-start", "") + &format!("GM_addStyle({css});\n"), KIND_STYLE)
    } else {
        (header_for(name, &sites, "document-end", "") + &f.body + "\n", KIND_CUSTOM)
    }
}

/// Saving an edit: your own styles and scripts are rebuilt from the form; a downloaded userscript keeps its own
/// header and kind and only its body changes. Returns `(code, kind)` for `Extensions::install(.., ext_id)`.
pub fn save_edit(ext: &Extension, old_code: &str, f: &EditorFields) -> (String, String) {
    if ext.kind == KIND_STYLE || ext.kind == KIND_CUSTOM {
        let (code, kind) = result_code(f);
        return (code, kind.to_string());
    }
    let head = old_code.split("==/UserScript==").next().unwrap_or("");
    (format!("{head}==/UserScript==\n{}", f.body), ext.kind.clone())
}
