//! The part of YAML that winget manifests use: mappings, lists, plain and quoted text, and text blocks.
//! Anchors, tags and `{a: b}` do not occur in them and are an error. Every value stays text, so that a
//! version such as 1.10 keeps its zero.

use serde_json::{Map, Value};

const MAX_DEPTH: usize = 20;

struct Reader<'a> {
    /// Indentation and text of every line.
    lines: Vec<(usize, std::borrow::Cow<'a, str>)>,
    at: usize,
}

pub(super) fn parse(text: &str) -> Result<Value, String> {
    let lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|line| {
            let body = line.trim_start_matches(' ');
            (line.len() - body.len(), body.trim_end().into())
        })
        .collect();
    let mut reader = Reader { lines, at: 0 };
    let value = match reader.next() {
        Some(indent) => reader.block(indent, 0)?,
        None => Value::Null,
    };
    match reader.next() {
        None => Ok(value),
        Some(_) => Err(reader.error("does not fit the lines above it")),
    }
}

/// Where the value begins in `key: value`, outside quotes.
fn colon(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in text.char_indices() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if at == 0 && matches!(c, '"' | '\'') => quote = Some(c),
            None if c == ':' && matches!(text[at + 1..].chars().next(), None | Some(' ')) => return Some(at),
            None if c == '#' && text[..at].ends_with(' ') => return None,
            None => {}
        }
    }
    None
}

impl Reader<'_> {
    fn error(&self, what: &str) -> String {
        format!("line {} {what}", self.at + 1)
    }

    /// Skip empty lines and comments. The indentation of the line that comes then.
    fn next(&mut self) -> Option<usize> {
        while let Some((indent, text)) = self.lines.get(self.at) {
            if !(text.is_empty() || text.starts_with('#') || (*indent == 0 && matches!(text.as_ref(), "---" | "..."))) {
                return Some(*indent);
            }
            self.at += 1;
        }
        None
    }

    fn is_item(&self) -> bool {
        let text = &self.lines[self.at].1;
        text == "-" || text.starts_with("- ")
    }

    fn block(&mut self, indent: usize, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("is nested too deep"));
        }
        if self.is_item() {
            self.list(indent, depth)
        } else {
            self.map(indent, depth)
        }
    }

    fn list(&mut self, indent: usize, depth: usize) -> Result<Value, String> {
        let mut out = Vec::new();
        while self.next() == Some(indent) && self.is_item() {
            let text = self.lines[self.at].1.clone();
            let rest = text[1..].trim_start();
            if rest.is_empty() {
                self.at += 1;
                out.push(self.below(indent, depth, false)?);
            } else if colon(rest).is_some() || rest.starts_with("- ") {
                // The mapping begins on the line of the dash: read that line again without it.
                let inner = indent + text.len() - rest.len();
                self.lines[self.at] = (inner, rest.to_string().into());
                out.push(self.block(inner, depth + 1)?);
            } else {
                self.at += 1;
                out.push(self.scalar(rest, indent)?);
            }
        }
        Ok(Value::Array(out))
    }

    fn map(&mut self, indent: usize, depth: usize) -> Result<Value, String> {
        let mut out = Map::new();
        while self.next() == Some(indent) && !self.is_item() {
            let text = self.lines[self.at].1.clone();
            let at = colon(&text).ok_or_else(|| self.error("has no 'name: value'"))?;
            let key = text[..at].trim().trim_matches(['"', '\'']).to_string();
            let rest = text[at + 1..].trim();
            self.at += 1;
            let value = match rest {
                "" => self.below(indent, depth, true)?,
                rest if rest.starts_with('#') => self.below(indent, depth, true)?,
                rest if rest.starts_with(['|', '>']) => self.text_block(rest, indent),
                rest => self.scalar(rest, indent)?,
            };
            out.insert(key, value);
        }
        Ok(Value::Object(out))
    }

    /// What stands below a name or dash without a value. A list may begin at the same indentation as its name.
    fn below(&mut self, indent: usize, depth: usize, list_beside: bool) -> Result<Value, String> {
        match self.next() {
            Some(inner) if inner > indent || (list_beside && inner == indent && self.is_item()) => {
                self.block(inner, depth + 1)
            }
            _ => Ok(Value::Null),
        }
    }

    fn text_block(&mut self, style: &str, indent: usize) -> Value {
        let mut lines = Vec::new();
        while let Some((inner, text)) = self.lines.get(self.at) {
            if *inner <= indent && !text.is_empty() {
                break;
            }
            lines.push(text.to_string());
            self.at += 1;
        }
        let separator = if style.starts_with('>') { " " } else { "\n" };
        Value::String(lines.join(separator).trim_end().to_string())
    }

    fn scalar(&mut self, text: &str, indent: usize) -> Result<Value, String> {
        let mut text = text.to_string();
        // A long text goes on in the lines below, further in.
        while let Some((inner, more)) = self.lines.get(self.at) {
            if *inner <= indent || more.is_empty() || more.starts_with('#') {
                break;
            }
            text = format!("{text} {more}");
            self.at += 1;
        }
        let bad = |what: &str| Err(format!("line {} {what}", self.at));
        if let Some(rest) = text.strip_prefix('\'') {
            let mut out = String::new();
            let mut chars = rest.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '\'' if chars.peek() == Some(&'\'') => {
                        chars.next();
                        out.push('\'');
                    }
                    '\'' => return Ok(Value::String(out)),
                    c => out.push(c),
                }
            }
            return bad("has a quote that does not end");
        }
        if text.starts_with('"') {
            let mut escaped = false;
            let end = text.char_indices().skip(1).find(|(_, c)| {
                let ends = *c == '"' && !escaped;
                escaped = *c == '\\' && !escaped;
                ends
            });
            let Some((end, _)) = end else {
                return bad("has a quote that does not end");
            };
            return match serde_json::from_str(&text[..=end]) {
                Ok(value) => Ok(value),
                Err(_) => bad("has an escape that is not known"),
            };
        }
        let plain = text.split(" #").next().unwrap_or_default().trim_end();
        match plain {
            "[]" => Ok(Value::Array(Vec::new())),
            "{}" => Ok(Value::Object(Map::new())),
            "~" | "null" => Ok(Value::Null),
            plain if plain.starts_with(['[', '{', '&', '*', '!', '`', '@', '%']) => {
                bad("is a form of YAML that is not read")
            }
            plain => Ok(Value::String(plain.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn manifests_are_read() {
        let text = "# comment\r\nPackageVersion: 1.10 # not a number\nTags:\n- a\n- 'b''c'\nEmpty:\nText: |-\n  one\n  # two\nSwitches:\n  Silent: /S /D=\"C:\\x\"\n  Custom: \"a\\\"b\\\\\"\nInstallers:\n- Architecture: x64\n  InstallerUrl: https://example.com/a?b=1#c\n  Codes:\n  - Code: 1\n    What: long text\n      goes on\n  - Code: 2\n-\n  Architecture: x86\n";
        assert_eq!(
            parse(text).unwrap(),
            json!({
                "PackageVersion": "1.10",
                "Tags": ["a", "b'c"],
                "Empty": null,
                "Text": "one\n# two",
                "Switches": { "Silent": "/S /D=\"C:\\x\"", "Custom": "a\"b\\" },
                "Installers": [
                    { "Architecture": "x64", "InstallerUrl": "https://example.com/a?b=1#c",
                      "Codes": [{ "Code": "1", "What": "long text goes on" }, { "Code": "2" }] },
                    { "Architecture": "x86" },
                ],
            })
        );
        assert_eq!(parse("").unwrap(), Value::Null);
    }

    #[test]
    fn what_is_not_read_is_an_error() {
        for bad in [
            "a: &x 1",
            "a: {b: c}",
            "a: 'x",
            "a: \"x",
            "just text",
            "a: 1\n b: 2\nc",
            "a:\n    b: 1\n  c: 2",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let deep: String = (0..60).map(|i| format!("{}a:\n", " ".repeat(i))).collect();
        assert!(parse(&deep).unwrap_err().contains("too deep"));
    }
}
