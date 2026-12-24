//! Language files of the console. The English texts are in the scripts; `assets/lang/<language>.json`
//! translates them. A text without a translation appears in English, so a missing one breaks nothing.
//!
//! List what a language lacks: `cargo test -p rdt-ui --test language -- --ignored --nocapture`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Part of the texts that must be translated for a normal test run to pass. New texts may come first
/// and their translation after them, but a language must not wither.
const ENOUGH: f64 = 0.95;

fn assets() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

/// A string in a script. `\u{1}` stands for a `${...}` in it.
struct Literal {
    text: String,
    /// The code before it, to tell a text from a name.
    before: String,
}

/// Just enough of JavaScript to find its strings: comments, regular expressions and nested templates.
struct Scripts<'a> {
    source: &'a [char],
    at: usize,
    out: Vec<Literal>,
}

impl Scripts<'_> {
    fn after_return(&self) -> bool {
        self.source[..self.at].ends_with(&['r', 'e', 't', 'u', 'r', 'n', ' '])
    }

    fn code(&mut self, nested: bool) {
        let mut depth = 0;
        let mut last = ' '; // The last character that is no white space: before a `/` it tells what that is.
        while let Some(&c) = self.source.get(self.at) {
            let next = self.source.get(self.at + 1).copied().unwrap_or(' ');
            match c {
                '}' if nested && depth == 0 => return,
                '{' => depth += 1,
                '}' => depth -= 1,
                '/' if next == '/' => {
                    while self.source.get(self.at).is_some_and(|c| *c != '\n') {
                        self.at += 1;
                    }
                    continue;
                }
                '/' if next == '*' => {
                    self.at += 2;
                    while self.at < self.source.len()
                        && !(self.source[self.at] == '*' && self.source[self.at + 1] == '/')
                    {
                        self.at += 1;
                    }
                    self.at += 2;
                    continue;
                }
                '/' if "(,=:[!&|?{};>".contains(last) || self.after_return() => {
                    self.at += 1;
                    let mut class = false;
                    while let Some(&c) = self.source.get(self.at) {
                        match c {
                            '\\' => self.at += 1,
                            '[' => class = true,
                            ']' => class = false,
                            '/' if !class => break,
                            _ => {}
                        }
                        self.at += 1;
                    }
                    last = '/';
                }
                '\'' | '"' | '`' => {
                    self.string(c);
                    last = c;
                    continue;
                }
                _ => {}
            }
            if !c.is_whitespace() && c != '/' {
                last = c;
            }
            self.at += 1;
        }
    }

    fn string(&mut self, quote: char) {
        let before: String = self.source[self.at.saturating_sub(60)..self.at].iter().collect();
        let mut text = String::new();
        self.at += 1;
        while let Some(&c) = self.source.get(self.at) {
            self.at += 1;
            match c {
                '\\' => {
                    let c = self.source[self.at];
                    self.at += 1;
                    text.push(if c == 'n' { '\n' } else { c });
                }
                '$' if quote == '`' && self.source.get(self.at) == Some(&'{') => {
                    self.at += 1;
                    self.code(true);
                    self.at += 1;
                    text.push('\u{1}');
                }
                c if c == quote => break,
                c => text.push(c),
            }
        }
        self.out.push(Literal { text, before });
    }
}

fn literals(source: &str) -> Vec<Literal> {
    let source: Vec<char> = source.chars().collect();
    let mut scripts = Scripts {
        source: &source,
        at: 0,
        out: Vec::new(),
    };
    scripts.code(false);
    scripts.out
}

/// The texts between the tags of a piece of HTML, and in the attributes people see or hear.
fn html_texts(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        out.push(rest[..open].to_string());
        let tag = &rest[open..];
        // A `>` in an attribute does not end the tag.
        let mut quoted = false;
        let end = tag
            .char_indices()
            .find(|(_, c)| {
                quoted ^= *c == '"';
                *c == '>' && !quoted
            })
            .map_or(tag.len() - 1, |(at, _)| at);
        for name in ["title", "placeholder", "aria-label", "alt"] {
            for (at, start) in tag[..end].match_indices(&format!(" {name}=\"")) {
                let value = &tag[at + start.len()..end];
                out.push(value.split('"').next().unwrap_or_default().to_string());
            }
        }
        rest = &tag[end + 1..];
    }
    // After the last tag; a piece that starts inside a tag has its `>` first.
    out.push(rest.to_string());
    let entity = |text: String| text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    out.into_iter().map(entity).collect()
}

/// `{0}`, `{1}` for the values, and single blanks, as `language.js` compares them.
fn key(text: &str) -> String {
    let mut number = 0;
    let mut out = String::new();
    for c in text.split_whitespace().collect::<Vec<_>>().join(" ").chars() {
        if c == '\u{1}' {
            out.push_str(&format!("{{{number}}}"));
            number += 1;
        } else {
            out.push(c);
        }
    }
    out
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphabetic()).count()
}

/// Whether a plain string is something people read.
fn is_text(literal: &Literal) -> bool {
    let text = literal.text.trim();
    if letters(text) < 2 || text.contains("=>") || text.contains("/api/") {
        return false;
    }
    let before = literal.before.trim_end();
    let named = [
        "label:", "title:", "text:", "heading:", "hint:", "note:", "message:", "group:",
    ]
    .iter()
    .any(|name| before.ends_with(name));
    let called = [
        "t(",
        "toast(",
        "setPage(",
        "pane(",
        "banner('error',",
        "emptyState(",
        "openModal(",
        "badge(",
        "plural(",
        "tellSteps(",
        "showCommand(",
        "Error(",
        "confirm(",
    ]
    .iter()
    .any(|call| before.ends_with(call));
    let first = text.chars().next().unwrap_or(' ');
    if text.starts_with(['#', '.', '/', '[', '-']) || text.contains(['{', ';']) || text.contains("\\") {
        return false;
    }
    let words = text.contains(' ');
    // Lists of CSS classes and the like have no capital letter and stand in other places.
    (named || called) && (words || first.is_uppercase() || called) || (words && first.is_uppercase())
}

fn texts() -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut add = |text: &str, file: &str| {
        let text = key(text);
        let plain: String = text.split(['{', '}']).step_by(2).collect();
        // Drawings of icons are strings as well: they have no word in them.
        let word = plain
            .split(|c: char| !c.is_alphabetic())
            .any(|word| word.chars().count() > 2 || word == "ID" || word == "No" || word == "On");
        if letters(&plain) >= 2 && word && !is_code(&text) && !IGNORED.contains(&text.as_str()) {
            found.entry(text).or_insert_with(|| file.to_string());
        }
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(assets().join("js"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    for path in files {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        for literal in literals(&std::fs::read_to_string(&path).unwrap()) {
            if literal.text.contains('<') && literal.text.contains('>') {
                for text in html_texts(&literal.text) {
                    add(&text, &file);
                }
            } else if is_text(&literal) {
                add(&literal.text, &file);
            }
        }
    }
    let page = std::fs::read_to_string(assets().join("index.html")).unwrap();
    for text in html_texts(page.split("<body>").nth(1).unwrap()) {
        add(&text, "index.html");
    }
    found
}

/// Found by the rules above, but no text of their own: examples that are the same everywhere, code, and
/// sentences put together from pieces, whose full forms are in the language file.
#[rustfmt::skip]
const IGNORED: &[&str] = &[
    "(unset)", "2026-01 Cumulative Update", "7-Zip", "Alt N", "Applications\\Fonts", "AssetTag=LT-0042", "Bearer {0}",
    "ComputerName,SerialNumber,MacAddresses,TaskSequenceID", "Contoso office", "Ctrl ,", "Ctrl K", "CustomSettings.ini", "Debian 13",
    "Dell", "Dell Latitude 7440", "Deployment Toolkit", "DriverPacks\\Lenovo\\21AB", "IsVM", "Lenovo", "Machines.xml", "Models.txt",
    "Operating Systems\\Windows 11", "Operating Systems\\Windows 11\\install.wim", "Out-of-Box Drivers\\Dell\\Latitude 7440",
    "POST /events", "Packages\\2026-01 CU x64", "RDT", "RDT {0}", "Ubuntu Server 24.04", "W. Europe Standard Time",
    "Windows 11 Enterprise", "Windows 11 Enterprise x64", "Windows 11 Standard",
    "A sequence", "Install {0}", "Folder name under Control\\.{0}", "Leave blank to generate.", "No sequence installs {0}.",
    "Start the server with RDT_ENV_FILE=", "to change these values here.", "{0} installed last, in the order of the catalog. Change the order in the sequence.",
    "{0} still install{1} {2}:", "{0} the catalog. The Applications folder is kept.", "{0} the value", "{0} {1} deploying it right now.",
    "{0} {1} it and will ask for a sequence in the wizard.", "{0} {1} the other members.", "{0} {1} {2} Models.txt", "{0} {1} {2} directly.",
    "{0}: position {1} of {2}{3}", "{0}Save XML",
];

/// Commands, file names, selectors and identifiers.
fn is_code(text: &str) -> bool {
    let word = !text.contains(' ');
    let name = |c: char| c.is_ascii_lowercase() || matches!(c, '-' | '.' | ':' | '_' | '{' | '}' | '0');
    let element = [
        "button",
        "code",
        "condition",
        "div",
        "expression",
        "fieldset",
        "operator",
        "variable",
        "dismiss",
        "contentPaths",
    ];
    text.starts_with("rdt ") && text.chars().all(|c| name(c) || c == ' ')
        || word && text.contains(['-', '.', ':']) && text.chars().all(name)
        || word && text.starts_with("RDT_")
        || element.contains(&text)
        || text.contains("[data-")
        || text.contains("[href")
        || text.contains("input,")
        || text.contains("input, ")
        || text.ends_with(", a")
}

fn languages() -> Vec<(String, BTreeMap<String, String>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(assets().join("lang")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let map = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        out.push((path.file_stem().unwrap().to_string_lossy().into_owned(), map));
    }
    assert!(!out.is_empty());
    out
}

/// `{n0}` is a number and `{t0}` a text of the console in a translation file, and any value in a script.
fn as_in_script(key: &str) -> String {
    key.replace("{n", "{").replace("{t", "{")
}

fn missing(map: &BTreeMap<String, String>) -> Vec<(String, String)> {
    let known: BTreeSet<String> = map.keys().map(|key| as_in_script(key)).collect();
    texts().into_iter().filter(|(text, _)| !known.contains(text)).collect()
}

#[test]
fn a_translation_keeps_the_values_of_its_text() {
    for (language, map) in languages() {
        for (text, translation) in &map {
            assert!(!translation.trim().is_empty(), "{language}: '{text}' is empty");
            let values = |text: &str| -> BTreeSet<String> {
                let parts = text.split('{').skip(1).filter_map(|part| part.split_once('}'));
                parts.map(|(name, _)| name.to_string()).collect()
            };
            assert_eq!(values(text), values(translation), "{language}: '{text}'");
            assert_eq!(
                *text,
                text.split_whitespace().collect::<Vec<_>>().join(" "),
                "{language}: blanks in '{text}'"
            );
        }
    }
}

#[test]
fn every_language_covers_most_of_the_console() {
    let all = texts().len();
    assert!(all > 300, "the search finds the texts: {all}");
    for (language, map) in languages() {
        let missing = missing(&map).len();
        let share = 1.0 - missing as f64 / all as f64;
        println!("{language}: {missing} of {all} texts have no translation");
        assert!(
            share >= ENOUGH,
            "{language}: {missing} of {all} texts have no translation"
        );
    }
}

#[test]
#[ignore = "lists the missing texts; run it when a language file is brought up to date"]
fn every_text_has_a_translation() {
    let mut lacking = false;
    for (language, map) in languages() {
        for (text, file) in missing(&map) {
            lacking = true;
            println!("{language} {file}: {}", serde_json::to_string(&text).unwrap());
        }
    }
    assert!(!lacking, "add the texts above to the language files");
}

#[test]
fn the_search_tells_texts_from_code() {
    let source = r#"
        // 'No text in a comment'
        const a = /['"`]/.test(x) ? 'Save changes' : 'btn btn-primary';
        toast(`${n} files saved`); const b = { label: 'Name', key: 'Escape' };
        view(`<p title="Tip here">Hello <b>${escapeHtml(`<i>Deep ${x}</i>`)}</b> world</p>`);
    "#;
    let mut found = BTreeSet::new();
    for literal in literals(source) {
        if literal.text.contains('<') {
            found.extend(
                html_texts(&literal.text)
                    .iter()
                    .map(|t| key(t))
                    .filter(|t| letters(t) > 1),
            );
        } else if is_text(&literal) {
            found.insert(key(&literal.text));
        }
    }
    let wanted = [
        "Deep {0}",
        "Hello",
        "Name",
        "Save changes",
        "Tip here",
        "world",
        "{0} files saved",
    ];
    assert_eq!(found.iter().map(String::as_str).collect::<Vec<_>>(), wanted);
}
