//! Keeps passwords away from the MCP client. What it reads has `[hidden-1]` in their place, and what
//! it writes gets the value back: a rule file or a sequence can be read, edited and saved without
//! anybody seeing the passwords in it. The values stay in the memory of this process.

use std::sync::{Mutex, PoisonError};

use rdt_agent::master::content::is_secret_name;
use serde_json::Value;

const HIDDEN: &str = "[hidden-";
/// Of the server, for people who may not see passwords. A client of it, such as the MCP server, has marks of its own.
const LOCKED: &str = "[locked-";
/// Shorter values are hidden where they stand, but not looked for in other text.
const MIN_KNOWN: usize = 4;

pub struct Masks {
    values: Mutex<Vec<String>>,
    open: &'static str,
}

impl Default for Masks {
    fn default() -> Self {
        Masks {
            values: Mutex::default(),
            open: HIDDEN,
        }
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-')
}

/// Values such as YES are no secrets, whatever they are called.
fn is_plain(value: &str) -> bool {
    let value = value.trim();
    value.is_empty()
        || ["yes", "no", "true", "false"]
            .iter()
            .any(|word| value.eq_ignore_ascii_case(word))
}

/// Where the value of a command line argument stands: inside of its quotes, or up to the next space.
fn argument(text: &str) -> std::ops::Range<usize> {
    for quote in ["\"", "'", "&quot;", "&apos;"] {
        if let Some(inside) = text.strip_prefix(quote) {
            let end = inside.find(quote).or_else(|| inside.find('\n')).unwrap_or(inside.len());
            return quote.len()..quote.len() + end;
        }
    }
    let ends = |c: char| c.is_whitespace() || matches!(c, '<' | '"' | '\'' | '&');
    0..text.find(ends).unwrap_or(text.len())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Without what is the whole value of a field for passwords.
fn hide_fields(value: &Value, stand_in: &str) -> Value {
    match value {
        Value::Array(list) => list.iter().map(|v| hide_fields(v, stand_in)).collect(),
        Value::Object(fields) => {
            let named = fields.get("name").and_then(Value::as_str).is_some_and(is_secret_name);
            let hidden =
                |key: &str, value: &Value| value == stand_in && (is_secret_name(key) || named && key == "value");
            let left = fields.iter().filter(|(key, value)| !hidden(key, value));
            left.map(|(key, value)| (key.clone(), hide_fields(value, stand_in)))
                .collect::<serde_json::Map<_, _>>()
                .into()
        }
        other => other.clone(),
    }
}

/// Whether one of the values stands somewhere in it.
fn holds(value: &Value, wanted: &[String]) -> bool {
    match value {
        Value::String(text) => wanted.iter().any(|w| text.contains(w.as_str())),
        Value::Array(list) => list.iter().any(|v| holds(v, wanted)),
        Value::Object(fields) => fields.values().any(|v| holds(v, wanted)),
        _ => false,
    }
}

impl Masks {
    pub fn of_server() -> Self {
        Masks {
            open: LOCKED,
            ..Masks::default()
        }
    }

    pub fn has_mark(&self, value: &Value) -> bool {
        value.to_string().contains(self.open)
    }

    fn mark(&self, value: &str) -> String {
        let mut values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
        let at = values.iter().position(|v| v == value).unwrap_or_else(|| {
            values.push(value.to_string());
            values.len() - 1
        });
        format!("{}{}]", self.open, at + 1)
    }

    fn hidden(&self, value: &str) -> String {
        // Marked before, or nothing to hide.
        if is_plain(value) || self.is_mark(value.trim()) {
            return value.to_string();
        }
        let mark = self.mark(value);
        // The same password looks different inside and outside of XML.
        for other in [
            escape(value),
            value.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"),
        ] {
            self.mark(&other);
        }
        mark
    }

    fn is_mark(&self, text: &str) -> bool {
        text.strip_prefix(self.open)
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    }

    /// The same value without its passwords.
    pub fn hide(&self, value: &Value) -> Value {
        // Twice: a password is also hidden where it stands before the place that gives it away.
        let once = self.hide_named(value);
        self.hide_known(&once)
    }

    fn hide_named(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.hide_in_text(text)),
            Value::Array(list) => Value::Array(list.iter().map(|v| self.hide_named(v)).collect()),
            Value::Object(fields) => {
                // `{"name": "AdminPassword", "value": "..."}`, as variables and rules are listed.
                let named = ["name", "key", "variable"]
                    .iter()
                    .filter_map(|k| fields.get(*k).and_then(Value::as_str))
                    .any(is_secret_name);
                fields
                    .iter()
                    .map(|(key, value)| {
                        let shown = match value {
                            Value::String(text) if is_secret_name(key) || (named && key == "value") => {
                                Value::String(self.hidden(text))
                            }
                            other => self.hide_named(other),
                        };
                        (key.clone(), shown)
                    })
                    .collect()
            }
            other => other.clone(),
        }
    }

    fn hide_known(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.hide_known_text(text)),
            Value::Array(list) => Value::Array(list.iter().map(|v| self.hide_known(v)).collect()),
            Value::Object(fields) => fields
                .iter()
                .map(|(key, value)| (key.clone(), self.hide_known(value)))
                .collect(),
            other => other.clone(),
        }
    }

    /// Only what is known to be a password, for text that has a form of its own.
    pub fn hide_known_text(&self, text: &str) -> String {
        let mut known: Vec<(String, usize)> = {
            let values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
            let long = |v: &&String| v.trim().len() >= MIN_KNOWN;
            let numbered = values.iter().enumerate();
            numbered
                .filter(|(_, v)| long(v))
                .map(|(at, v)| (v.clone(), at + 1))
                .collect()
        };
        // The longest first: one password can be a part of another.
        known.sort_by_key(|(value, _)| std::cmp::Reverse(value.len()));
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        'text: while !rest.is_empty() {
            // Never inside of a mark: a password can be the word "hidden".
            if let Some(end) = rest.strip_prefix(self.open).and_then(|r| r.find(']')) {
                let (mark, after) = rest.split_at(self.open.len() + end + 1);
                out.push_str(mark);
                rest = after;
                continue;
            }
            for (value, number) in &known {
                if let Some(after) = rest.strip_prefix(value.as_str()) {
                    out.push_str(&format!("{}{number}]", self.open));
                    rest = after;
                    continue 'text;
                }
            }
            let next = rest.chars().next().map_or(0, char::len_utf8);
            out.push_str(&rest[..next]);
            rest = &rest[next..];
        }
        out
    }

    /// Text of any kind: a rule file, a sequence, a command line or a log.
    pub fn hide_in_text(&self, text: &str) -> String {
        let body = text.trim_start_matches('\u{feff}').trim_start();
        // A log can start with `<![LOG[`, which is no XML.
        let xml = body
            .strip_prefix('<')
            .is_some_and(|b| b.starts_with(|c: char| c.is_alphabetic() || c == '?') || b.starts_with("!--"));
        if xml {
            return match self.hide_in_xml(text) {
                Some(shown) => self.hide_switches(&self.hide_assignments(&shown)),
                // A name that a PC reported can begin like XML. Nothing in it gives a password away.
                None if !text.split(|c| !is_word(c)).any(is_secret_name) => text.to_string(),
                None => "[not shown: this XML is damaged, so passwords in it cannot be found]".to_string(),
            };
        }
        self.hide_switches(&self.hide_assignments(text))
    }

    /// `/password:value` and `-Password value` in a command line.
    fn hide_switches(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(['-', '/']) {
            let starts = rest[..at]
                .chars()
                .next_back()
                .or_else(|| out.chars().next_back())
                .is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '>' | ';'));
            let end = rest[at + 1..].find(|c| !is_word(c)).map_or(rest.len(), |n| at + 1 + n);
            let (before, after) = rest.split_at(end);
            out.push_str(before);
            rest = after;
            if !starts || !is_secret_name(&before[at..]) {
                continue;
            }
            let value = after.trim_start_matches([':', ' ', '\t']);
            // Another switch follows: this one had no value.
            if value.len() == after.len() || (after.starts_with(' ') && value.starts_with(['-', '/'])) {
                continue;
            }
            let inner = argument(value);
            out.push_str(&after[..after.len() - value.len() + inner.start]);
            out.push_str(&self.hidden(&value[inner.clone()]));
            rest = &value[inner.end..];
        }
        out.push_str(rest);
        out
    }

    /// `AdminPassword=value` in a rule file, and `setup.exe PASSWORD="value" /qn` in a command line.
    fn hide_assignments(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            let mut rest = line;
            while let Some(at) = rest.find('=') {
                let (before, after) = rest.split_at(at);
                let word = before.trim_end();
                let start = word
                    .char_indices()
                    .rev()
                    .take_while(|(_, c)| is_word(*c))
                    .last()
                    .map_or(word.len(), |(i, _)| i);
                let whole = out.len() + start;
                out.push_str(before);
                out.push('=');
                rest = &after[1..];
                if !is_secret_name(&word[start..]) || start == word.len() {
                    continue;
                }
                // The name starts the line: a rule, whose value goes to the end of it.
                let line_start = out[..whole].rfind('\n').map_or(0, |i| i + 1);
                let rule = out[line_start..whole]
                    .chars()
                    .all(|c| c.is_whitespace() || matches!(c, ';' | '#'));
                let lead = rest.len() - rest.trim_start_matches([' ', '\t']).len();
                let (space, value) = rest.split_at(lead);
                let inner = if rule {
                    0..value.trim_end().len()
                } else {
                    argument(value)
                };
                out.push_str(space);
                out.push_str(&value[..inner.start]);
                out.push_str(&self.hidden(&value[inner.clone()]));
                rest = &value[inner.end..];
            }
            out.push_str(rest);
        }
        out
    }

    /// `None` when the text is no XML.
    fn hide_in_xml(&self, text: &str) -> Option<String> {
        let document = roxmltree::Document::parse(text).ok()?;
        let mut ranges = Vec::new();
        for node in document.descendants().filter(|n| n.is_element()) {
            for attribute in node.attributes().filter(|a| is_secret_name(a.name())) {
                ranges.push(attribute.range_value());
            }
            let tag = node.tag_name().name();
            let parent = node.parent_element();
            let named = ["name", "property"]
                .iter()
                .filter_map(|a| node.attribute(*a))
                .any(is_secret_name);
            // The step that sets a variable names it in one element and has the value in another.
            let set = node.attribute("name") == Some("VariableValue")
                && parent.is_some_and(|p| {
                    p.children()
                        .filter(|n| n.attribute("name") == Some("VariableName"))
                        .any(|n| n.text().is_some_and(is_secret_name))
                });
            // `<Password><Value>...</Value></Password>` of an answer file.
            let value = tag == "Value" && parent.is_some_and(|p| is_secret_name(p.tag_name().name()));
            if (named || set || value || is_secret_name(tag)) && !node.children().any(|c| c.is_element()) {
                if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
                    ranges.push(first.range().start..last.range().end);
                }
            }
        }
        ranges.sort_by_key(|r| std::cmp::Reverse(r.start));
        let mut out = text.to_string();
        for range in ranges {
            let shown = self.hidden(&text[range.clone()]);
            out.replace_range(range, &shown);
        }
        Some(out)
    }

    /// Put the passwords back into what the client wants to save. Refused when that would show one:
    /// a mark belongs where a password belongs.
    pub fn restore(&self, value: &Value) -> Result<Value, String> {
        let restored = self.put_back(value)?;
        let marks = |value: &Value| value.to_string().matches(self.open).count();
        if marks(&self.hide(&restored)) < marks(value) {
            return Err(format!(
                "a {}...] mark may only stand where the password was",
                self.open
            ));
        }
        Ok(restored)
    }

    /// [`Self::restore`] for a server that forgets the marks with its next start: no password may end up where its
    /// name does not give it away, not even next to where it was. `whole`: only as the whole value of a field for
    /// passwords, for what is also shown outside of JSON.
    pub fn restore_safely(&self, value: &Value, whole: bool) -> Result<Value, String> {
        let restored = self.put_back(value)?;
        // Every mark by itself: what stands in its place now has to be hidden by where it is.
        let stand_in = format!("Xq{}", rdt_agent::util::random_hex(12));
        let replaced = self.with_stand_ins(value, &stand_in);
        let shown = if whole {
            hide_fields(&replaced, &stand_in)
        } else {
            Masks::default().hide_named(&replaced)
        };
        // And what was put back, too: a value with a blank or a quote can reach over the end of its place.
        let shown_again = Masks::default().hide_named(&restored);
        if holds(&shown, &[stand_in]) || holds(&shown_again, &self.used_in(value)) {
            return Err(format!(
                "a password of this entry would be readable in another place. Leave each {}...] mark where it is; \
                 otherwise only somebody who may see passwords can save this",
                self.open
            ));
        }
        Ok(restored)
    }

    fn with_stand_ins(&self, value: &Value, stand_in: &str) -> Value {
        match value {
            Value::String(text) => {
                let mut parts = text.split(self.open);
                let mut out = parts.next().unwrap_or_default().to_string();
                for part in parts {
                    out.push_str(stand_in);
                    out.push_str(part.split_once(']').map_or(part, |(_, rest)| rest));
                }
                Value::String(out)
            }
            Value::Array(list) => list.iter().map(|v| self.with_stand_ins(v, stand_in)).collect(),
            Value::Object(fields) => fields
                .iter()
                .map(|(key, value)| (key.clone(), self.with_stand_ins(value, stand_in)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            other => other.clone(),
        }
    }

    /// The passwords whose marks are in it. Short ones appear anywhere by chance.
    fn used_in(&self, value: &Value) -> Vec<String> {
        let text = value.to_string();
        let values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
        let marked = |at: usize| text.contains(&format!("{}{}]", self.open, at + 1));
        let numbered = values.iter().enumerate();
        numbered
            .filter(|(at, v)| marked(*at) && v.trim().len() >= MIN_KNOWN)
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn put_back(&self, value: &Value) -> Result<Value, String> {
        Ok(match value {
            Value::String(text) => Value::String(self.put_back_text(text)?),
            Value::Array(list) => Value::Array(list.iter().map(|v| self.put_back(v)).collect::<Result<_, _>>()?),
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), self.put_back(value)?)))
                    .collect::<Result<_, String>>()?,
            ),
            other => other.clone(),
        })
    }

    fn put_back_text(&self, text: &str) -> Result<String, String> {
        let values = self.values.lock().unwrap_or_else(PoisonError::into_inner);
        let mut parts = text.split(self.open);
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            let found = part.split_once(']').and_then(|(number, rest)| {
                let at = number.parse::<usize>().ok()?.checked_sub(1)?;
                Some((values.get(at)?, rest))
            });
            let Some((value, rest)) = found else {
                return Err(format!(
                    "a {}...] mark in the text is not known: read it again, the marks change with each start",
                    self.open
                ));
            };
            out.push_str(value);
            out.push_str(rest);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_broken_xml_that_may_hold_a_password_is_kept_back() {
        let masks = Masks::default();
        let name = "<img src=x onerror=alert(1)>";
        assert_eq!(masks.hide_in_text(name), name);
        for text in [
            "<a><AdminPassword>x</a>",
            "<a Password=x",
            "<variable name=\"UserPassword\">x",
        ] {
            assert!(masks.hide_in_text(text).starts_with("[not shown"), "{text}");
        }
    }

    fn round_trip(text: &str, secrets: &[&str]) -> String {
        let masks = Masks::default();
        let shown = masks.hide(&json!({ "content": text }));
        for secret in secrets {
            assert!(!shown.to_string().contains(secret), "{shown}");
        }
        assert_eq!(masks.restore(&shown).unwrap(), json!({ "content": text }));
        shown["content"].as_str().unwrap().to_string()
    }

    #[test]
    fn rule_files_come_back_as_they_were() {
        let text = "[Default]\r\nAdminPassword=Example 1 = x\r\nSkipAdminPassword=YES\r\n;DomainAdminPassword = Example-2\r\nBDEPin=12\r\nProductKey=\r\nNote=Example 1 = x\r\nTimeZoneName=W. Europe\r\n";
        let shown = round_trip(text, &["Example", "=12"]);
        assert_eq!(
            shown,
            "[Default]\r\nAdminPassword=[hidden-1]\r\nSkipAdminPassword=YES\r\n;DomainAdminPassword = [hidden-2]\r\nBDEPin=[hidden-3]\r\nProductKey=\r\nNote=[hidden-1]\r\nTimeZoneName=W. Europe\r\n"
        );
    }

    #[test]
    fn sequences_and_answer_files_lose_only_their_passwords() {
        let text = r#"<sequence><globalVarList><variable name="AdminPassword" property="AdminPassword">Ex&amp;ample-1</variable></globalVarList>
<step name="Set"><defaultVarList><variable name="VariableName">DomainAdminPassword</variable><variable name="VariableValue">Example-2</variable></defaultVarList>
<action>setup.exe PASSWORD="Example-3 x" TOKEN=Example-4 /qn LANG=de /Password:Example-7 -Token &quot;Example 8&quot; -Password -Force KEY_TOKEN=&quot;Example 9&quot;</action></step>
<AutoLogon><Password><Value>Example-5</Value><PlainText>true</PlainText></Password></AutoLogon></sequence>"#;
        let shown = round_trip(text, &["ample-1", "Example"]);
        assert!(shown.contains("LANG=de") && shown.contains("<PlainText>true") && shown.contains("/qn"));
        assert!(shown.contains(">DomainAdminPassword<"), "{shown}");
        assert!(shown.contains("-Password -Force"), "{shown}");
        let masks = Masks::default();
        let damaged = masks.hide_in_text("<sequence><x password='Example-6'");
        assert!(!damaged.contains("Example-6"), "{damaged}");
    }

    #[test]
    fn lists_of_variables_hide_by_name() {
        let masks = Masks::default();
        let machine = json!({
            "description": "uses Example-1",
            "variables": [{ "name": "AdminPassword", "value": "Example-1" }, { "name": "JoinDomain", "value": "example.com" }],
            "keepAdminPassword": true, "eventToken": "Example-2",
        });
        let shown = masks.hide(&machine);
        assert!(!shown.to_string().contains("Example-"), "{shown}");
        assert_eq!(shown["variables"][1]["value"], "example.com");
        assert_eq!(shown["keepAdminPassword"], true);
        assert_eq!(masks.restore(&shown).unwrap(), machine);
    }

    #[test]
    fn a_mark_does_not_carry_a_password_elsewhere() {
        let masks = Masks::default();
        masks.hide(&json!({ "BDEPin": "123", "AdminPassword": "Example-1" }));
        // A short value would be readable in a description.
        assert!(masks.restore(&json!({ "description": "[hidden-2]" })).is_err());
        assert!(masks.restore(&json!({ "BDEPin": "[hidden-2]" })).is_ok());
        assert!(masks.restore(&json!({ "BDEPin": "[hidden-99]" })).is_err());
        // A long one is hidden again wherever it is read.
        let moved = masks.restore(&json!({ "description": "x [hidden-1]" })).unwrap();
        assert_eq!(masks.hide(&moved)["description"], "x [hidden-1]");
    }
}
