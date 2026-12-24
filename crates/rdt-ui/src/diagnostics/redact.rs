//! Take secrets out of what leaves the server: the support bundle and the excerpt for the AI summary.
//!
//! Three nets, because each alone has holes: the values this server knows (rules, machine records,
//! answer files, tokens), the places where files keep passwords, and what looks like a secret in
//! free text. It rather hides a harmless word than show a password.

use std::ops::Range;

use rdt_agent::master::content;
use serde_json::Value;

const MASK: &str = "********";
/// Shorter values would hide unrelated text all over a log. The engine does the same.
const MIN_VALUE: usize = 4;

/// One place that was hidden. It names what stood there, never the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Removed {
    /// Counted from 1, 0 for a whole file.
    pub line: usize,
    pub what: String,
}

pub(crate) struct Redactor {
    values: Vec<String>,
}

type Found = Vec<(Range<usize>, String)>;

/// Names of variables, attributes and settings whose value is a secret.
fn is_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("skip") || lower == "osdbitlockercreaterecoverypassword" {
        return false;
    }
    content::is_secret_name(name)
        || [
            "pwd",
            "passwd",
            "passphrase",
            "apikey",
            "api-key",
            "privatekey",
            "recoverykey",
            "authorization",
        ]
        .iter()
        .any(|part| lower.contains(part))
        || lower == "x-api-key"
}

fn is_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)
}

/// The end of a value that begins at `at`: its closing quote, or the next space.
fn value_end(line: &str, at: usize) -> usize {
    let bytes = line.as_bytes();
    match bytes.get(at) {
        Some(quote @ (b'"' | b'\'')) => {
            // `\"` inside JSON text does not end the value.
            let mut i = at + 1;
            while i < bytes.len() && bytes[i] != *quote {
                i += if bytes[i] == b'\\' && bytes.get(i + 1) == Some(quote) {
                    2
                } else {
                    1
                };
            }
            (i + 1).min(bytes.len())
        }
        _ => line[at..].find(char::is_whitespace).map_or(line.len(), |n| at + n),
    }
}

fn skip_spaces(line: &str, at: usize) -> usize {
    line.len() - line[at..].trim_start().len()
}

/// `name = value`, `name: value`, `"name":"value"`, also inside addresses.
fn assignments(line: &str, found: &mut Found) {
    let bytes = line.as_bytes();
    for (at, sign) in bytes.iter().enumerate().filter(|(_, b)| matches!(b, b'=' | b':')) {
        let mut end = at;
        while end > 0 && bytes[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        // JSON inside a string has its quotes escaped.
        while end > 0 && matches!(bytes[end - 1], b'"' | b'\'' | b'\\') {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && is_name(bytes[start - 1]) {
            start -= 1;
        }
        let name = &line[start..end];
        let query = start > 0 && matches!(bytes[start - 1], b'?' | b'&');
        if query && *sign == b'=' && ["k", "key", "sig", "signature", "code", "auth"].contains(&name) {
            let end = line[at + 1..]
                .find(|c: char| c == '&' || c == '"' || c.is_whitespace())
                .map_or(line.len(), |n| at + 1 + n);
            found.push((at + 1..end, format!("{name} in an address")));
            continue;
        }
        if name.is_empty() || !is_secret(name) || (*sign == b':' && name.to_ascii_lowercase().ends_with("pin")) {
            continue;
        }
        let mut from = skip_spaces(line, at + 1);
        let mut end = value_end(line, from);
        if line[from..].starts_with("\\\"") {
            from += 2;
            end = line[from..].find("\\\"").map_or(line.len(), |n| from + n);
        }
        found.push((from..end, name.to_string()));
    }
}

/// The words of a line with their places.
fn words(line: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    line.split_whitespace().map(|word| {
        let start = word.as_ptr() as usize - line.as_ptr() as usize;
        (start..start + word.len(), word)
    })
}

/// `-p secret`, `--password=secret`, `/p:secret`, `Bearer secret`, `net use ... secret /user:x`.
fn switches(line: &str, found: &mut Found) {
    let mut expect: Option<&str> = None;
    let lower = line.to_ascii_lowercase();
    let connects = lower.contains("net use") || lower.contains("net.exe use");
    let mut server = false;
    for (place, word) in words(line) {
        let bare = word.trim_start_matches(['"', '\'', '(', '[']);
        if let Some(what) = expect.take() {
            found.push((place.start..value_end(line, place.start), what.to_string()));
            continue;
        }
        if bare.eq_ignore_ascii_case("bearer") || bare.eq_ignore_ascii_case("basic") {
            // "Basic settings" is no sign-in.
            let next = words(&line[place.end..]).next().map_or("", |(_, next)| next);
            if next.len() >= 16 {
                expect = Some("authorization");
            }
            continue;
        }
        if connects {
            if server && !bare.starts_with('/') && !bare.starts_with('-') && bare != "*" {
                found.push((place.clone(), "password of net use".into()));
            }
            server = bare.starts_with(r"\\");
        }
        let (dash, name) = match (bare.strip_prefix("--"), bare.strip_prefix('-'), bare.strip_prefix('/')) {
            (Some(name), _, _) | (None, Some(name), _) => (true, name),
            (None, None, Some(name)) => (false, name),
            _ => continue,
        };
        let end = name.find(['=', ':']).unwrap_or(name.len());
        if !["p", "pw", "pwd", "pass", "passwd", "password"].contains(&name[..end].to_ascii_lowercase().as_str()) {
            continue;
        }
        if end < name.len() {
            let at = place.end - (name.len() - end) + 1;
            if at < place.end {
                found.push((at..value_end(line, at), "password switch".into()));
            } else {
                expect = Some("password switch");
            }
        } else if dash {
            expect = Some("password switch");
        }
    }
    if let Some(at) = lower.find("convertto-securestring") {
        let mut at = at;
        while let Some(quote) = line[at..].find(['"', '\'']) {
            let end = value_end(line, at + quote);
            found.push((at + quote..end, "text for ConvertTo-SecureString".into()));
            at = end;
        }
    }
}

/// `<Password>secret</Password>` and `<variable name="AdminPassword">secret</variable>` in a line.
fn tags(line: &str, found: &mut Found) {
    for (at, _) in line.match_indices('>') {
        let Some(open) = line[..at].rfind('<') else { continue };
        let tag = &line[open + 1..at];
        if tag.starts_with(['/', '?', '!']) || tag.ends_with('/') {
            continue;
        }
        let named = tag
            .split(['"', '\''])
            .zip(tag.split(['"', '\'']).skip(1))
            .find(|(before, _)| before.trim_end().ends_with("name=") || before.trim_end().ends_with("property="))
            .map(|(_, name)| name);
        let element = tag.split_whitespace().next().unwrap_or_default();
        let element = element.rsplit(':').next().unwrap_or_default();
        let name = [Some(element), named]
            .into_iter()
            .flatten()
            .find(|name| is_secret(name));
        let end = line[at + 1..].find('<').map_or(line.len(), |n| at + 1 + n);
        if let Some(name) = name {
            found.push((at + 1..end, name.to_string()));
        }
    }
}

/// Keys that look like nothing else.
fn shapes(line: &str, found: &mut Found) {
    let groups = |word: &str, count: usize, size: usize, fits: fn(u8) -> bool| {
        let parts: Vec<&str> = word.split('-').collect();
        parts.len() == count && parts.iter().all(|p| p.len() == size && p.bytes().all(fits))
    };
    let mut start = 0;
    for word in line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
        let place = start..start + word.len();
        start = place.end + line[place.end..].chars().next().map_or(0, char::len_utf8);
        let what = if groups(word, 8, 6, |b| b.is_ascii_digit()) {
            "BitLocker recovery key"
        } else if groups(word, 5, 5, |b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
            "product key"
        } else if word.len() > 20 && word.starts_with("sk-") {
            "API key"
        } else {
            continue;
        };
        found.push((place, what.into()));
    }
    for (at, _) in line.match_indices("://") {
        let from = at + 3;
        let end = line[from..]
            .find(|c: char| c == '/' || c.is_whitespace())
            .map_or(line.len(), |n| from + n);
        if let Some(sign) = line[from..end].rfind('@') {
            if let Some(colon) = line[from..from + sign].find(':') {
                found.push((from + colon + 1..from + sign, "password in an address".into()));
            }
        }
    }
}

impl Redactor {
    pub fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut all = Vec::new();
        for value in values {
            let value = value.trim();
            let word = ["yes", "no", "true", "false"]
                .iter()
                .any(|w| value.eq_ignore_ascii_case(w));
            if value.len() < MIN_VALUE || word {
                continue;
            }
            // The same value inside XML, JSON and an address.
            let xml = value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            all.push(xml.replace('"', "&quot;"));
            all.push(xml);
            all.push(value.replace('\\', "\\\\").replace('"', "\\\""));
            all.push(
                value
                    .bytes()
                    .map(|b| match b {
                        b if b.is_ascii_alphanumeric() || b"-._~".contains(&b) => char::from(b).to_string(),
                        b => format!("%{b:02X}"),
                    })
                    .collect(),
            );
            all.push(value.to_string());
        }
        // Longest first: a secret that contains a shorter one must not stay partly visible.
        all.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        all.dedup();
        Redactor { values: all }
    }

    fn line(&self, line: &str) -> (String, Vec<String>) {
        let mut found: Found = Vec::new();
        for value in &self.values {
            found.extend(
                line.match_indices(value.as_str())
                    .map(|(at, _)| (at..at + value.len(), "known secret".to_string())),
            );
        }
        assignments(line, &mut found);
        switches(line, &mut found);
        tags(line, &mut found);
        shapes(line, &mut found);
        found.retain(|(place, _)| {
            let text = line[place.clone()].trim_matches(['"', '\'', ',', ';', ' ', '\\']);
            !text.is_empty() && !text.starts_with(MASK)
        });
        if found.is_empty() {
            return (line.to_string(), Vec::new());
        }
        // A named place says more than "known secret".
        found.sort_by_key(|(place, what)| (place.start, what == "known secret"));
        let mut out = String::with_capacity(line.len());
        let mut names = Vec::new();
        let mut end = 0;
        for (place, what) in found {
            if place.start >= end {
                out.push_str(&line[end..place.start]);
                // Quotes stay: the file keeps its form.
                let quoted = line[place.clone()].starts_with(['"', '\'']) && place.len() > 1;
                let quote = if quoted { &line[place.start..=place.start] } else { "" };
                out.push_str(&format!("{quote}{MASK}{quote}"));
                names.push(what);
            }
            end = end.max(place.end);
        }
        out.push_str(&line[end..]);
        (out, names)
    }

    /// Free text, line by line.
    pub fn text(&self, text: &str) -> (String, Vec<Removed>) {
        let mut out = String::with_capacity(text.len());
        let mut removed = Vec::new();
        let mut key = false;
        for (number, whole) in text.split_inclusive('\n').enumerate() {
            let line = whole.trim_end_matches(['\r', '\n']);
            let begins = line.contains("-----BEGIN") && line.contains("PRIVATE KEY");
            if key || begins {
                key = !line.contains("-----END");
                if begins {
                    out.push_str(MASK);
                    removed.push(Removed {
                        line: number + 1,
                        what: "private key".into(),
                    });
                }
            } else {
                let (clean, names) = self.line(line);
                out.push_str(&clean);
                removed.extend(names.into_iter().map(|what| Removed { line: number + 1, what }));
            }
            out.push_str(&whole[line.len()..]);
        }
        (out, removed)
    }

    /// Every text in a JSON value. The line numbers mean nothing there, so they are 0.
    pub fn json(&self, value: &Value) -> (Value, Vec<Removed>) {
        let mut removed = Vec::new();
        let clean = self.walk(value, "", &mut removed);
        (clean, removed)
    }

    fn walk(&self, value: &Value, name: &str, removed: &mut Vec<Removed>) -> Value {
        match value {
            Value::String(text) if is_secret(name) && !text.is_empty() => {
                removed.push(Removed {
                    line: 0,
                    what: name.to_string(),
                });
                MASK.into()
            }
            Value::String(text) => {
                let (clean, names) = self.text(text);
                removed.extend(names.into_iter().map(|found| Removed { line: 0, ..found }));
                clean.into()
            }
            Value::Array(list) => list.iter().map(|item| self.walk(item, name, removed)).collect(),
            Value::Object(map) => {
                // `{ "name": "AdminPassword", "value": "..." }`, as machine records have them.
                let of = map.get("name").and_then(Value::as_str).filter(|name| is_secret(name));
                map.iter()
                    .map(|(key, item)| {
                        let name = of.filter(|_| key == "value").unwrap_or(key);
                        (key.clone(), self.walk(item, name, removed))
                    })
                    .collect()
            }
            other => other.clone(),
        }
    }
}

/// Rules without their passwords, also the ones in comments. The lines stay where they are.
pub(crate) fn rules(text: &str) -> (String, Vec<Removed>) {
    let mut out = String::with_capacity(text.len());
    let mut removed = Vec::new();
    for (number, line) in text.split_inclusive('\n').enumerate() {
        let bare = line.trim_start_matches([';', '#', ' ', '\t']);
        match bare.split_once('=') {
            Some((name, value)) if is_secret(name.trim()) && !value.trim().is_empty() => {
                removed.push(Removed {
                    line: number + 1,
                    what: name.trim().to_string(),
                });
                out.push_str(&line[..line.len() - value.len()]);
                out.push_str(MASK);
                out.push_str(&value[value.trim_end().len()..]);
            }
            _ => out.push_str(line),
        }
    }
    (out, removed)
}

/// The secrets of an XML file by their place: elements and attributes with the name of a secret,
/// `<variable name="AdminPassword">`, and the value beside a variable name that a step sets.
fn xml_places(text: &str) -> Result<Vec<(Range<usize>, String)>, String> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let document = roxmltree::Document::parse_with_options(text, options).map_err(|e| e.to_string())?;
    let mut found: Found = Vec::new();
    for node in document.descendants().filter(roxmltree::Node::is_element) {
        for attribute in node.attributes() {
            if is_secret(attribute.name()) && !attribute.value().is_empty() {
                found.push((attribute.range_value(), attribute.name().to_string()));
            }
        }
        let name = node.tag_name().name();
        let variable = node.attribute("name").or_else(|| node.attribute("property"));
        let parent = node.parent_element();
        let beside = |wanted: &str| {
            parent
                .into_iter()
                .flat_map(|p| p.children())
                .find(|n| n.attribute("name") == Some(wanted) || n.has_tag_name(wanted))
                .and_then(|n| n.text())
        };
        let what = if is_secret(name) {
            Some(name)
        } else if variable.is_some_and(is_secret) {
            variable
        } else if variable == Some("VariableValue") {
            beside("VariableName").filter(|name| is_secret(name.trim()))
        } else if name == "Value" || name == "Key" {
            parent.map(|p| p.tag_name().name()).filter(|name| is_secret(name))
        } else {
            None
        };
        // Only the innermost element: a group of passwords keeps its form.
        if let (Some(what), false) = (what, node.children().any(|c| c.is_element())) {
            if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
                found.push((first.range().start..last.range().end, what.trim().to_string()));
            }
        }
    }
    found.retain(|(place, _)| !text[place.clone()].trim().is_empty());
    found.sort_by_key(|(place, _)| place.start);
    Ok(found)
}

pub(crate) fn xml(text: &str) -> Result<(String, Vec<Removed>), String> {
    let mut out = String::with_capacity(text.len());
    let mut removed = Vec::new();
    let mut end = 0;
    for (place, what) in xml_places(text)? {
        if place.start < end {
            continue;
        }
        out.push_str(&text[end..place.start]);
        out.push_str(MASK);
        removed.push(Removed {
            line: text[..place.start].matches('\n').count() + 1,
            what,
        });
        end = place.end;
    }
    out.push_str(&text[end..]);
    Ok((out, removed))
}

/// The values behind the secret places of a file, to find them again elsewhere.
pub(crate) fn values_of_xml(text: &str) -> Result<Vec<String>, String> {
    let unescape = |text: &str| {
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
    };
    let places = xml_places(text)?.into_iter();
    Ok(places.map(|(place, _)| unescape(&text[place])).collect())
}

pub(crate) fn values_of_rules(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.trim_start_matches([';', '#', ' ', '\t']).split_once('='))
        .filter(|(name, _)| is_secret(name.trim()))
        .map(|(_, value)| value.trim().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_looks_like_a_secret_is_hidden_in_free_text() {
        let redactor = Redactor::new(["Known&1".to_string(), "abc".into(), "true".into()]);
        for (line, clean) in [
            ("set AdminPassword=hunter22 done", "set AdminPassword=******** done"),
            ("DomainPwd : 'a b c' end", "DomainPwd : '********' end"),
            (r#"{"password":"x\"y","n":1}"#, r#"{"password":"********","n":1}"#),
            (r#"\"EventToken\":\"abcdef\" x"#, r#"\"EventToken\":\"********\" x"#),
            ("BDEPin=1234", "BDEPin=********"),
            (
                "setup.exe -p s3cret -path C:\\x -passive",
                "setup.exe -p ******** -path C:\\x -passive",
            ),
            ("tool --password=\"two words\" /q", "tool --password=\"********\" /q"),
            ("tool /p:s3cret /p /passive", "tool /p:******** /p /passive"),
            (
                r"net use Z: \\srv\x s3cret /user:lab\a",
                r"net use Z: \\srv\x ******** /user:lab\a",
            ),
            (
                "Authorization: Bearer abcdefghijklmnop1234",
                "Authorization: ******** ********",
            ),
            (
                "the Known&1 and Known&amp;1 and Known%261",
                "the ******** and ******** and ********",
            ),
            (
                "https://user:pa55@srv.example.com/x",
                "https://user:********@srv.example.com/x",
            ),
            ("/finish/ab?k=0123abcd&x=1", "/finish/ab?k=********&x=1"),
            (
                "key 111111-222222-333333-444444-555555-666666-777777-888888.",
                "key ********.",
            ),
            ("/ipk ABCDE-12345-FGHIJ-67890-KLMNO", "/ipk ********"),
            (
                "<Password>s3cret</Password><x>keep</x>",
                "<Password>********</Password><x>keep</x>",
            ),
            (
                r#"<variable name="JoinPassword" property="x">s3</variable>"#,
                r#"<variable name="JoinPassword" property="x">********</variable>"#,
            ),
            (
                "ConvertTo-SecureString -String 's3cret' -AsPlainText",
                "ConvertTo-SecureString -String '********' -AsPlainText",
            ),
        ] {
            let (out, removed) = redactor.text(line);
            assert_eq!(out, clean);
            assert!(!removed.is_empty() && removed[0].line == 1);
        }
        for harmless in [
            "SkipAdminPassword=YES",
            "abc is too short to hide",
            "2026-12-18 10:00:00 [INFO] step: Apply",
            "mkdir -p",
            "Basic settings are used",
            "id {0f8fad5b-d9cb-469f-a165-70867728950e}",
            "AdminPassword=",
            "AdminPassword=********",
            "https://rdt.example.com/a@b",
            "shopping: 12",
        ] {
            assert_eq!(redactor.text(harmless), (harmless.to_string(), Vec::new()));
        }
        let key = "a\n-----BEGIN PRIVATE KEY-----\nAAAA\nBBBB\n-----END PRIVATE KEY-----\nb\n";
        let (out, removed) = redactor.text(key);
        assert_eq!(out, "a\n********\n\n\n\nb\n");
        assert_eq!((removed.len(), removed[0].line), (1, 2));
    }

    #[test]
    fn files_lose_what_stands_in_their_secret_places() {
        let ini = "[Default]\r\nAdminPassword=Example-1\r\n;OldPassword = x y\r\nTimeZoneName=x=y\r\nEventToken=\r\n";
        let (out, removed) = rules(ini);
        assert_eq!(
            out,
            "[Default]\r\nAdminPassword=********\r\n;OldPassword =********\r\nTimeZoneName=x=y\r\nEventToken=\r\n"
        );
        assert_eq!(removed.iter().map(|r| r.line).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(values_of_rules(ini), ["Example-1", "x y", ""]);

        let text = "<unattend xmlns=\"urn:x\">\n<AdministratorPassword><Value>one</Value><PlainText>true</PlainText></AdministratorPassword>\n<ProductKey><Key>two</Key></ProductKey><Credentials><Password>a&amp;b</Password><Domain>keep</Domain></Credentials>\
            <step><variable name=\"VariableName\">JoinPassword</variable><variable name=\"VariableValue\">three</variable></step>\
            <variable name=\"VariableValue\">keep</variable><x secret=\"four\" name=\"y\"/></unattend>";
        let (out, removed) = xml(text).unwrap();
        for gone in ["one", "two", "a&amp;b", "three", "four"] {
            assert!(
                !out.contains(&format!(">{gone}<")) && !out.contains("\"four\""),
                "{gone}: {out}"
            );
        }
        assert_eq!(out.matches("keep").count(), 2);
        assert!(out.contains("<PlainText>true") && roxmltree::Document::parse(&out).is_ok());
        assert_eq!((removed.len(), removed[0].line), (5, 2));
        assert_eq!(values_of_xml(text).unwrap(), ["one", "two", "a&b", "three", "four"]);
        assert!(xml("<broken").is_err() && values_of_xml("<broken").is_err());

        let value = json!({ "a": { "apiKey": "x" }, "list": ["-p s3cret"], "n": 1 });
        let (out, removed) = Redactor::new([]).json(&value);
        assert_eq!(out, json!({ "a": { "apiKey": MASK }, "list": ["-p ********"], "n": 1 }));
        assert_eq!(removed.len(), 2);
    }
}
