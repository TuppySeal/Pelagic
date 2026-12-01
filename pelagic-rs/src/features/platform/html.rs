//! Shared bits of the platform pages (same look as pelagic://settings).

/// HTML-escape text.
pub fn esc(s: &str) -> String {
    pages::escape(s)
}

/// A value as a JavaScript literal that is safe inside a <script> element.
pub fn js(v: &serde_json::Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into()).replace("</", "<\\/").replace("<!--", "<\\!--")
}

/// A whole page: `body` is trusted markup, `script` runs after it (with `send(cmd, extra)` defined).
pub fn page(title: &str, body: &str, script: &str) -> String {
    format!(r#"<!doctype html><html><head><meta charset=utf-8><title>{title}</title><style>
body{{margin:0;background:#0f1720;color:#e8eef4;font:14px/1.5 'Segoe UI',system-ui,sans-serif}}
main{{max-width:760px;margin:0 auto;padding:28px 24px}} h1{{font-weight:600}} h2{{font-size:16px;margin-top:28px;color:#9ccaf5}}
input,select,button{{background:#0b131b;color:#e8eef4;border:1px solid #2b3b4c;border-radius:6px;padding:5px 9px;font:inherit}}
button{{cursor:pointer}} button:hover{{border-color:#4a6782}} button.primary{{background:#1d5f8f;border-color:#1d5f8f}}
button:disabled{{opacity:.5;cursor:default}}
.muted{{color:#93a4b5;font-size:13px}} label{{display:block;margin:6px 0}} .row{{display:flex;gap:8px;align-items:center;margin:8px 0}}
.grow{{flex:1}} .status{{margin-left:8px}} .card{{border:1px solid #233243;border-radius:8px;padding:10px 12px;margin:8px 0}}
.dot{{display:inline-block;width:12px;height:12px;border-radius:50%;margin-right:8px;vertical-align:-1px}}
.site{{font-weight:600}} table{{width:100%;border-collapse:collapse}} td{{padding:4px 6px}}
</style></head><body><main>{body}</main><script>
const send=(cmd,x)=>window.ipc.postMessage(JSON.stringify(Object.assign({{cmd}},x||{{}})));
{script}
</script></body></html>"#, title = esc(title))
}

#[cfg(test)]
mod tests {
    #[test]
    fn js_literal_cannot_close_the_script() {
        let s = super::js(&serde_json::json!("</script><script>alert(1)</script>"));
        assert!(!s.contains("</script"));
    }
}
