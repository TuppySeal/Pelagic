//! Minimal RFC 4180 CSV, enough for password exports (Python's csv module semantics for these files):
//! quoted fields with "" escapes and embedded newlines, CRLF or LF line ends, blank lines skipped.

/// All rows of a CSV text (the header row included).
pub fn parse(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut field_started = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => {
                quoted = true;
                field_started = true;
            }
            ',' => {
                row.push(std::mem::take(&mut field));
                field_started = true;
            }
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if field_started || !field.is_empty() || !row.is_empty() {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                field_started = false;
            }
            _ => {
                field.push(c);
                field_started = true;
            }
        }
    }
    if field_started || !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn quote(f: &str) -> String {
    if f.contains([',', '"', '\r', '\n']) || f.starts_with(' ') || f.ends_with(' ') {
        format!("\"{}\"", f.replace('"', "\"\""))
    } else {
        f.to_string()
    }
}

/// One CSV line with CRLF, quoting where needed.
pub fn write_row(out: &mut String, fields: &[&str]) {
    let line: Vec<String> = fields.iter().map(|f| quote(f)).collect();
    out.push_str(&line.join(","));
    out.push_str("\r\n");
}

#[cfg(test)]
mod tests {
    #[test]
    fn round_trip() {
        let mut s = String::new();
        super::write_row(&mut s, &["a", "b,c", "say \"hi\"", "line\nbreak", ""]);
        super::write_row(&mut s, &["x", "", "", "", "z"]);
        let rows = super::parse(&format!("{s}\n\n"));
        assert_eq!(rows, vec![vec!["a", "b,c", "say \"hi\"", "line\nbreak", ""], vec!["x", "", "", "", "z"]]);
        assert_eq!(super::parse("a,b\nc"), vec![vec!["a", "b"], vec!["c"]]);
    }
}
