//! Values in CSV files that people open in a spreadsheet.

/// PCs choose some of the values: one that a spreadsheet would take for a formula gets a `'` in front.
fn guarded(text: &str) -> bool {
    text.trim_start_matches('\'')
        .starts_with(['=', '+', '-', '@', '\t', '\r'])
}

pub fn cell(text: &str) -> String {
    let text = format!("{}{text}", if guarded(text) { "'" } else { "" });
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// The value that [`cell`] was given, without the quotes of the file.
pub fn value(text: &str) -> &str {
    text.strip_prefix('\'').filter(|_| guarded(text)).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_formula_is_a_text_and_comes_back_as_it_was() {
        assert_eq!(cell("=cmd|' /C calc'!A0"), "'=cmd|' /C calc'!A0");
        assert_eq!(cell("-1, \"x\""), "\"'-1, \"\"x\"\"\"");
        for text in ["=1", "-5", "'=1", "''@x", "'quoted'", "PC-1", ""] {
            assert_eq!(value(&cell(text)), text);
        }
    }
}
