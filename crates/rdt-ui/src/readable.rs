//! A control file as lines for people: XML with one element per line, and no password in it.
//!
//! Every line exists twice, as it is and as it may be shown. The comparison of two versions uses the
//! first, so a changed password counts as a change; only the second leaves the server.

use rdt_agent::master::content::is_secret_name;

use crate::xml::{self, Element, Node};

pub(crate) const HIDDEN: &str = "••••••••";
const MAX_DEPTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub plain: String,
    pub shown: String,
}

/// Hides passwords by where they stand, and then the same values wherever else they appear.
#[derive(Default)]
pub(crate) struct Mask {
    known: Vec<String>,
}

impl Mask {
    /// Remember the passwords of a file. Call it for every version before the first `lines`.
    pub(crate) fn learn(&mut self, path: &str, bytes: &[u8]) {
        let mut found = Vec::new();
        Writer {
            known: &[],
            found: &mut found,
            out: Vec::new(),
        }
        .file(path, bytes);
        // A short or common word would blacken half the file.
        found.retain(|value| {
            value.chars().count() >= 4 && !matches!(value.to_ascii_lowercase().as_str(), "true" | "false" | "none")
        });
        self.known.append(&mut found);
        self.known.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        self.known.dedup();
    }

    /// `None` for a file that is no text.
    pub(crate) fn lines(&self, path: &str, bytes: &[u8]) -> Option<Vec<Line>> {
        let mut found = Vec::new();
        let writer = Writer {
            known: &self.known,
            found: &mut found,
            out: Vec::new(),
        };
        writer.file(path, bytes)
    }
}

struct Writer<'a> {
    known: &'a [String],
    found: &'a mut Vec<String>,
    out: Vec<Line>,
}

impl Writer<'_> {
    fn file(mut self, path: &str, bytes: &[u8]) -> Option<Vec<Line>> {
        let text = rdt_share::settings::decode_text(bytes.to_vec()).ok()?;
        if text.contains('\0') {
            return None;
        }
        let text = crate::share::normalize_xml_decl(&text);
        let ini = path.to_ascii_lowercase().ends_with(".ini");
        if text.trim_start().starts_with('<') {
            if let Some(root) = xml::parse(&text).ok().filter(|root| depth(root) < MAX_DEPTH) {
                self.element(&root, 0, false);
                return Some(self.out);
            }
        }
        for line in text.lines() {
            let shown = if ini { self.rule(line) } else { self.text(line) };
            self.out.push(Line {
                plain: line.to_string(),
                shown,
            });
        }
        Some(self.out)
    }

    fn element(&mut self, element: &Element, depth: usize, secret: bool) {
        let pad = "  ".repeat(depth);
        let secret = (secret && element.name != "PlainText") || is_secret_name(&element.name) || {
            element.name == "variable"
                && ["name", "property"]
                    .iter()
                    .any(|key| element.attr(key).is_some_and(is_secret_name))
        };
        let (mut plain, mut shown) = (format!("{pad}<{}", element.name), format!("{pad}<{}", element.name));
        for (name, value) in &element.attrs {
            let hidden = self.value(value, is_secret_name(name));
            plain.push_str(&format!(" {name}=\"{}\"", xml::escape_attr(value)));
            shown.push_str(&format!(" {name}=\"{}\"", xml::escape_attr(&hidden)));
        }
        let end = format!("</{}>", element.name);
        if element.children.is_empty() {
            self.push(plain + "/>", shown + "/>");
            return;
        }
        if element.children.iter().all(|node| matches!(node, Node::Text(_))) {
            let text = element.text();
            let hidden = self.value(&text, secret);
            if !text.contains('\n') {
                let line = |start: String, text: &str| format!("{start}>{}{end}", xml::escape_plain(text));
                let (plain, shown) = (line(plain, &text), line(shown, &hidden));
                self.push(plain, shown);
                return;
            }
        }
        self.push(plain + ">", shown + ">");
        // A step that sets a variable has its name and its value in two elements.
        let sets_secret = element.children_named("variable").any(|v| {
            v.attr("name").is_some_and(|n| n.eq_ignore_ascii_case("VariableName")) && is_secret_name(&v.text())
        });
        for node in &element.children {
            match node {
                Node::Element(child) => {
                    let value = sets_secret
                        && child
                            .attr("name")
                            .is_some_and(|n| n.eq_ignore_ascii_case("VariableValue"));
                    self.element(child, depth + 1, secret || value);
                }
                Node::Text(text) | Node::Markup(text) => {
                    let markup = matches!(node, Node::Markup(_));
                    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                        let hidden = self.value(line, secret);
                        let escape = |text: &str| {
                            if markup {
                                format!("{pad}  {text}")
                            } else {
                                format!("{pad}  {}", xml::escape_plain(text))
                            }
                        };
                        self.push(escape(line), escape(&hidden));
                    }
                }
            }
        }
        self.push(format!("{pad}{end}"), format!("{pad}{end}"));
    }

    fn push(&mut self, plain: String, shown: String) {
        self.out.push(Line { plain, shown });
    }

    fn value(&mut self, value: &str, secret: bool) -> String {
        // %AdminPassword% names a password and is none.
        if !secret || is_reference(value) {
            return self.text(value);
        }
        self.hide(value)
    }

    fn hide(&mut self, value: &str) -> String {
        if value.trim().is_empty() {
            return value.to_string();
        }
        self.found.push(value.trim().to_string());
        HIDDEN.to_string()
    }

    /// A line of a rule file. A password somebody commented out is still a password.
    fn rule(&mut self, line: &str) -> String {
        if let Some((name, value)) = line.split_once('=') {
            if is_secret_name(name.trim_start_matches([';', '#', ' ', '\t'])) && !is_reference(value) {
                return format!("{name}={}", self.hide(value));
            }
        }
        self.text(line)
    }

    /// Free text: `password=x`, `-Password x`, `https://user:x@host` and `net user name x`.
    fn text(&mut self, text: &str) -> String {
        let mut spans = named_values(text);
        spans.extend(url_password(text));
        spans.extend(net_user_password(text));
        spans.sort_by_key(|span| span.start);
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for span in spans {
            if span.start < at || is_reference(&text[span.clone()]) {
                continue;
            }
            out.push_str(&text[at..span.start]);
            let hidden = self.hide(&text[span.clone()]);
            out.push_str(&hidden);
            at = span.end;
        }
        out.push_str(&text[at..]);
        for secret in self.known {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), HIDDEN);
            }
        }
        out
    }
}

fn depth(element: &Element) -> usize {
    let below = element.children.iter().filter_map(|node| match node {
        Node::Element(child) => Some(depth(child)),
        _ => None,
    });
    1 + below.max().unwrap_or(0)
}

fn is_reference(value: &str) -> bool {
    let value = value.trim();
    value.len() > 2
        && value.starts_with('%')
        && value.ends_with('%')
        && value[1..value.len() - 1]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

type Span = std::ops::Range<usize>;

/// The value that begins at `at`: up to its closing quote, else up to the next blank or separator.
fn value_at(text: &str, at: usize) -> Span {
    let rest = &text[at..];
    if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let inside = &rest[1..];
        return at + 1..at + 1 + inside.find(quote).unwrap_or(inside.len());
    }
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ';' | ',' | '<' | '&' | '|'));
    at..at + end.unwrap_or(rest.len())
}

fn named_values(text: &str) -> Vec<Span> {
    const WORDS: [&str; 9] = [
        "password",
        "passwd",
        "passphrase",
        "pwd",
        "secret",
        "token",
        "apikey",
        "api_key",
        "productkey",
    ];
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let part = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut spans: Vec<Span> = Vec::new();
    for word in WORDS {
        for (found, _) in lower.match_indices(word) {
            let start = (0..found).rev().take_while(|&i| part(bytes[i])).last().unwrap_or(found);
            let end = (found + word.len()..bytes.len())
                .find(|&i| !part(bytes[i]))
                .unwrap_or(bytes.len());
            if lower[start..end].starts_with("skip") {
                continue;
            }
            // "Password": "x" has a quote between the name and the colon.
            let mut at = end + usize::from(matches!(bytes.get(end), Some(b'"' | b'\'')));
            let blank = |at: usize| bytes[at..].iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
            let gap = blank(at);
            let option = start > 0 && matches!(bytes[start - 1], b'-' | b'/');
            if matches!(bytes.get(at + gap), Some(b'=' | b':')) {
                at += gap + 1;
                at += blank(at);
            } else if option && gap > 0 && !matches!(bytes.get(at + gap), Some(b'-' | b'/')) {
                at += gap;
            } else {
                continue;
            }
            let span = value_at(text, at);
            if !span.is_empty() && !spans.contains(&span) {
                spans.push(span);
            }
        }
    }
    spans
}

fn url_password(text: &str) -> Option<Span> {
    let start = text.find("://")? + 3;
    let host = &text[start..];
    let end = host.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(host.len());
    let at = host[..end].rfind('@')?;
    let colon = host[..at].find(':')?;
    (colon + 1 < at).then_some(start + colon + 1..start + at)
}

fn net_user_password(text: &str) -> Option<Span> {
    let lower = text.to_ascii_lowercase();
    let after = ["net user ", "net.exe user ", "net1 user "]
        .iter()
        .find_map(|start| lower.find(start).map(|at| at + start.len()))?;
    let name = value_at(text, after + (text[after..].len() - text[after..].trim_start().len()));
    let rest = text[name.end..].trim_start_matches(['"', '\'']);
    let at = text.len() - rest.trim_start().len();
    let value = value_at(text, at);
    (!value.is_empty() && !text[value.clone()].starts_with(['/', '*'])).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(path: &str, text: &str) -> String {
        let mut mask = Mask::default();
        mask.learn(path, text.as_bytes());
        let lines = mask.lines(path, text.as_bytes()).unwrap();
        lines.into_iter().map(|l| l.shown).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn rules_hide_values_by_name_and_wherever_else_they_appear() {
        let text = "[Default]\nAdminPassword=example-1\n;UserPassword = example-2\nSkipAdminPassword=YES\n\
                    Note=example-1 again\nDomainAdminPassword=%AdminPassword%\nBdePin=\n";
        let out = shown("Control/CustomSettings.ini", text);
        assert!(!out.contains("example-1") && !out.contains("example-2"), "{out}");
        assert!(out.contains("SkipAdminPassword=YES") && out.contains("DomainAdminPassword=%AdminPassword%"));
        assert!(out.contains(&format!("Note={HIDDEN} again")) && out.contains("BdePin=\n") | out.ends_with("BdePin="));
    }

    #[test]
    fn xml_becomes_one_element_per_line_without_its_passwords() {
        let text = "<machines><machine guid=\"{1}\"><variables><variable name=\"AdminPassword\">example-1</variable>\
                    <variable name=\"Role\">a &amp; b</variable></variables></machine></machines>";
        let out = shown("Control/Machines.xml", text);
        assert_eq!(out.lines().count(), 8, "{out}");
        assert!(out.contains(&format!("      <variable name=\"AdminPassword\">{HIDDEN}</variable>")));
        assert!(out.contains("<variable name=\"Role\">a &amp; b</variable>"));

        let answer = "<unattend><Password><Value>example-1</Value><PlainText>true</PlainText></Password>\
                      <ProductKey>AAAAA-BBBBB</ProductKey></unattend>";
        let out = shown("Control/X/Unattend.xml", answer);
        assert!(!out.contains("example-1") && !out.contains("AAAAA"), "{out}");
        assert!(out.contains("<PlainText>true</PlainText>"));

        let step = "<step><defaultVarList><variable name=\"VariableName\">DomainAdminPassword</variable>\
                    <variable name=\"VariableValue\">example-3</variable></defaultVarList>\
                    <action>setup.exe /password:example-4 -Token \"example 5\"</action></step>";
        let out = shown("Control/X/TS.xml", step);
        for secret in ["example-3", "example-4", "example 5"] {
            assert!(!out.contains(secret), "{out}");
        }
        assert!(out.contains("DomainAdminPassword"));
    }

    #[test]
    fn free_text_hides_what_follows_a_password_word() {
        for (text, wanted) in [
            ("$password = 'example-1'", format!("$password = '{HIDDEN}'")),
            (
                "New-Thing -Password example-1 -Force",
                format!("New-Thing -Password {HIDDEN} -Force"),
            ),
            ("\"ApiKey\": \"example-1\",", format!("\"ApiKey\": \"{HIDDEN}\",")),
            ("net user admin example-1 /add", format!("net user admin {HIDDEN} /add")),
            (
                "curl https://me:example-1@example.com/x",
                format!("curl https://me:{HIDDEN}@example.com/x"),
            ),
            (
                "Enter the password in the wizard",
                "Enter the password in the wizard".into(),
            ),
            ("Thing -Password -Force", "Thing -Password -Force".into()),
            ("net user admin /delete", "net user admin /delete".into()),
            ("ü password=ü1ü2 ü", format!("ü password={HIDDEN} ü")),
        ] {
            assert_eq!(shown("Scripts/a.ps1", text), wanted);
        }
        assert!(Mask::default().lines("a", b"\0\x01").is_none());
    }
}
