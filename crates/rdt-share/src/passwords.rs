//! Passwords in the files of a share: find them, take them out, put them back.
//!
//! Site agents get copies without them. With "passwords on request" the share itself has none: they
//! are in a [`Store`] outside the share that only the server reads. The files keep their empty
//! places, and a PC asks the server for the values of its deployment.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::mutation::{ensure_plain, write_atomic};
use crate::settings::decode_text;

/// One value that was taken out of a file: section, name, value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secret {
    pub section: String,
    pub name: String,
    pub value: String,
}

/// Section of a password from an answer file: this, and the path of the file.
pub const ANSWER: &str = "answer:";
/// Section of a password from `Bootstrap.ini`: this, and the section there.
pub const BOOTSTRAP: &str = "bootstrap:";
/// Tells a PC to ask for the passwords, and the server which store belongs to the share.
pub const MARKER: &str = "Control/PasswordStore.json";

/// Names of rules whose value is a secret.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    if name.starts_with("skip") || name == "osdbitlockercreaterecoverypassword" {
        return false;
    }
    [
        "password",
        "secret",
        "token",
        "productkey",
        "userdatakey",
        "api_key",
        "private_key",
    ]
    .iter()
    .any(|part| name.contains(part))
        || name.ends_with("pin")
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Rules,
    Bootstrap,
    Machines,
    Unattend,
}

fn kind_of(path: &str) -> Option<Kind> {
    let key = path.to_lowercase();
    let rest = key
        .strip_prefix("control/")
        .or_else(|| key.strip_prefix("task sequences/"))?;
    let top = key.matches('/').count() == 1;
    match rest.rsplit('/').next()? {
        // Only the files the engine gets the passwords back into. Others stay as they are.
        "customsettings.ini" if top => Some(Kind::Rules),
        "bootstrap.ini" if top => Some(Kind::Bootstrap),
        "machines.xml" if top => Some(Kind::Machines),
        name if name.starts_with("unattend") && name.ends_with(".xml") => Some(Kind::Unattend),
        _ => None,
    }
}

/// Whether the passwords of this file are known by their place.
pub fn is_filtered(path: &str) -> bool {
    kind_of(path).is_some()
}

/// A place for a password in a file, with or without a value.
struct Place {
    /// Finds it again after other parts of the file changed.
    key: String,
    /// The key in stores from before accounts were told apart by their name.
    old_key: String,
    /// What the engine looks for.
    section: String,
    name: String,
    /// What an admin reads.
    label: String,
    value: String,
    /// `false` for a line somebody commented out: no PC needs it, but it is still a password.
    active: bool,
    at: Range<usize>,
    /// An element without an end tag needs one around the value.
    closing: Option<String>,
}

/// Number equal keys, so that each place has its own.
fn numbered(mut places: Vec<Place>) -> Vec<Place> {
    let number = |seen: &mut HashMap<String, usize>, key: &mut String| {
        let count = seen.entry(key.clone()).or_default();
        *count += 1;
        if *count > 1 {
            *key = format!("{key}#{count}");
        }
    };
    let (mut seen, mut seen_old) = (HashMap::new(), HashMap::new());
    for place in &mut places {
        number(&mut seen, &mut place.key);
        number(&mut seen_old, &mut place.old_key);
    }
    places
}

fn places(path: &str, text: &str) -> io::Result<Vec<Place>> {
    Ok(numbered(match kind_of(path) {
        Some(kind @ (Kind::Rules | Kind::Bootstrap)) => rule_places(text, kind == Kind::Bootstrap),
        Some(Kind::Machines) => machine_places(text)?,
        Some(Kind::Unattend) => answer_places(text, path)?,
        None => Vec::new(),
    }))
}

fn rule_places(text: &str, bootstrap: bool) -> Vec<Place> {
    let mut section = String::new();
    let mut found = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if let Some(name) = trimmed.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
        }
        // A password somebody commented out is still a password.
        let bare = trimmed.trim_start_matches([';', '#', ' ', '\t']);
        if let Some((name, value)) = bare.split_once('=').filter(|(name, _)| is_secret_name(name)) {
            let active = bare.len() == trimmed.len();
            let name = name.trim();
            let from = start + line.find('=').map_or(0, |at| at + 1);
            let key = format!("{}[{section}]{name}", if active { "" } else { ";" }).to_lowercase();
            found.push(Place {
                old_key: key.clone(),
                key,
                section: format!("{}{section}", if bootstrap { BOOTSTRAP } else { "" }),
                name: name.to_string(),
                label: format!("[{section}] {name}{}", if active { "" } else { " (commented out)" }),
                value: value.trim().to_string(),
                active,
                at: from..start + line.trim_end_matches(['\r', '\n']).len(),
                closing: None,
            });
        }
        start += line.len();
    }
    found
}

fn parse(text: &str) -> io::Result<roxmltree::Document<'_>> {
    // A document that cannot be checked for passwords is not handed on.
    roxmltree::Document::parse(text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

/// The text between the tags of `node`, or where it goes.
fn inside(text: &str, node: roxmltree::Node<'_, '_>) -> (Range<usize>, Option<String>) {
    if let (Some(first), Some(last)) = (node.first_child(), node.last_child()) {
        return (first.range().start..last.range().end, None);
    }
    let range = node.range();
    let element = &text[range.clone()];
    if element.ends_with("/>") {
        let name: String = element[1..]
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != '/')
            .collect();
        return (range.end - 2..range.end, Some(name));
    }
    let at = range.start + element.rfind("</").unwrap_or(element.len());
    (at..at, None)
}

fn text_of(node: roxmltree::Node<'_, '_>) -> String {
    node.descendants()
        .filter_map(|n| n.is_text().then(|| n.text()).flatten())
        .collect()
}

fn machine_places(text: &str) -> io::Result<Vec<Place>> {
    let document = parse(text)?;
    let mut found = Vec::new();
    for machine in document.descendants().filter(|n| n.has_tag_name("machine")) {
        let guid = machine.attribute("guid").unwrap_or_default();
        let variables = || machine.descendants().filter(|n| n.has_tag_name("variable"));
        let computer = variables()
            .find(|n| {
                n.attribute("name")
                    .is_some_and(|n| n.eq_ignore_ascii_case("OSDComputerName"))
            })
            .map(text_of)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| guid.to_string());
        for variable in variables() {
            let name = variable.attribute("name").unwrap_or_default();
            if !is_secret_name(name) {
                continue;
            }
            let (at, closing) = inside(text, variable);
            let key = format!("{guid}{name}").to_lowercase();
            found.push(Place {
                old_key: key.clone(),
                key,
                section: format!("machine:{guid}"),
                name: name.to_string(),
                label: format!("{} {name}", computer.trim()),
                value: text_of(variable),
                active: true,
                at,
                closing,
            });
        }
    }
    Ok(found)
}

/// The elements that lead to a place, with what tells equal ones apart. `accounts`: also the name of a
/// local or domain account, whose number changes when somebody deletes the one before it.
fn way_to(node: roxmltree::Node<'_, '_>, accounts: bool) -> Vec<String> {
    let mut way: Vec<String> = node
        .ancestors()
        .filter(|n| n.is_element())
        .map(|n| {
            let tag = n.tag_name().name();
            if accounts && matches!(tag, "LocalAccount" | "DomainAccount") {
                let name = n.children().find(|c| c.tag_name().name() == "Name").map(text_of);
                // Also without a name: this must never look like a key of an older store.
                return format!("{tag}[{}]", name.unwrap_or_default().trim());
            }
            let marks: Vec<&str> = ["pass", "name", "processorArchitecture"]
                .into_iter()
                .filter_map(|a| n.attribute(a))
                .collect();
            match marks.is_empty() {
                true => tag.to_string(),
                false => format!("{tag}[{}]", marks.join(",")),
            }
        })
        .collect();
    way.pop(); // <unattend> itself
    way.reverse();
    way
}

/// The engine finds these by their number among all places for a password, in the order of the
/// document, empty ones included: `2/5` is the third of five. Another count tells the engine that its
/// copy is of another version. The number changes with every edit, so the key is the way there.
fn answer_places(text: &str, path: &str) -> io::Result<Vec<Place>> {
    let document = parse(text)?;
    let password = |name: &str| name.to_ascii_lowercase().ends_with("password");
    let nodes: Vec<_> = document
        .descendants()
        .filter(|n| n.is_element())
        .filter(|n| {
            let name = n.tag_name().name();
            (name == "Value" && n.parent_element().is_some_and(|p| password(p.tag_name().name())))
                || (password(name) && !n.children().any(|c| c.is_element()))
        })
        .collect();
    let total = nodes.len();
    let mut found = Vec::new();
    for (number, node) in nodes.into_iter().enumerate() {
        let (way, old_way) = (way_to(node, true), way_to(node, false));
        let (at, closing) = inside(text, node);
        found.push(Place {
            key: way.join("/").to_lowercase(),
            old_key: old_way.join("/").to_lowercase(),
            section: format!("{ANSWER}{path}"),
            name: format!("{number}/{total}"),
            label: way.join(" / "),
            value: node
                .children()
                .filter_map(|n| n.is_text().then(|| n.text()).flatten())
                .collect(),
            active: true,
            at,
            closing,
        });
    }
    Ok(found)
}

fn escaped(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Write `value(place)` into every place it names. The rest of the text stays as it is.
fn rewrite(path: &str, text: &str, places: &[Place], value: impl Fn(&Place) -> Option<String>) -> String {
    let xml = !matches!(kind_of(path), Some(Kind::Rules | Kind::Bootstrap));
    let mut out = text.to_string();
    let mut order: Vec<&Place> = places.iter().collect();
    order.sort_by_key(|place| std::cmp::Reverse(place.at.start));
    for place in order {
        let Some(new) = value(place) else { continue };
        let new = if xml { escaped(&new) } else { new };
        let new = match &place.closing {
            Some(_) if new.is_empty() => continue,
            Some(name) => format!(">{new}</{name}>"),
            None => new,
        };
        out.replace_range(place.at.clone(), &new);
    }
    out
}

/// The last of two equal names in a section wins in the engine, also when it is empty.
fn forget(secrets: &mut Vec<Secret>, place: &Place) {
    secrets.retain(|s| !(s.section.eq_ignore_ascii_case(&place.section) && s.name.eq_ignore_ascii_case(&place.name)));
}

/// The file without its passwords, and what was taken out.
pub fn filter(path: &str, bytes: Vec<u8>) -> io::Result<(Vec<u8>, Vec<Secret>)> {
    if !is_filtered(path) {
        return Ok((bytes, Vec::new()));
    }
    let text = decode_text(bytes)?;
    let places = places(path, &text)?;
    let filled = |place: &Place| !place.value.trim().is_empty();
    let out = rewrite(path, &text, &places, |place| filled(place).then(String::new));
    let mut secrets = Vec::new();
    for place in places.iter().filter(|place| place.active) {
        forget(&mut secrets, place);
        if filled(place) {
            secrets.push(Secret {
                section: place.section.clone(),
                name: place.name.clone(),
                value: place.value.clone(),
            });
        }
    }
    for secret in &mut secrets {
        secret.section = secret.section.trim_start_matches(BOOTSTRAP).to_string();
    }
    Ok((out.into_bytes(), secrets))
}

/// The files of a share that can hold passwords.
pub fn files(share: &Path) -> io::Result<Vec<String>> {
    control_files(share, is_filtered)
}

/// The files of the rules and the task sequences that are `wanted`, by their path below the share.
pub fn control_files(share: &Path, wanted: impl Fn(&str) -> bool) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for top in ["Control", "Task Sequences"] {
        let mut folders = vec![top.to_string()];
        while let Some(folder) = folders.pop() {
            let entries = match std::fs::read_dir(share.join(&folder)) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let entry = entry?;
                let path = format!("{folder}/{}", entry.file_name().to_string_lossy());
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    folders.push(path);
                } else if kind.is_file() && wanted(&path) {
                    names.push(path);
                }
            }
        }
    }
    names.sort();
    Ok(names)
}

// ----- passwords on request ---------------------------------------------------

/// What must stay readable: the PC opens the share, and proves its deployment to the server, with these.
fn stays(path: &str, place: &Place) -> bool {
    place.name.eq_ignore_ascii_case("EventToken")
        || (kind_of(path) == Some(Kind::Bootstrap) && place.name.eq_ignore_ascii_case("UserPassword"))
}

/// Text in the encoding the file had: the Deployment Workbench writes UTF-16, and says so in the XML.
pub(crate) fn encoded(original: &[u8], text: &str) -> Vec<u8> {
    let units = || text.trim_start_matches('\u{feff}').encode_utf16();
    match original {
        [0xFF, 0xFE, ..] => [0xFF, 0xFE]
            .into_iter()
            .chain(units().flat_map(u16::to_le_bytes))
            .collect(),
        [0xFE, 0xFF, ..] => [0xFE, 0xFF]
            .into_iter()
            .chain(units().flat_map(u16::to_be_bytes))
            .collect(),
        _ => text.as_bytes().to_vec(),
    }
}

/// Make sure that only the owner and administrators can open a folder, and that the owner is nobody else.
pub fn private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    crate::folder_owner::ensure(path)?;
    #[cfg(windows)]
    {
        // SYSTEM, administrators and the owner. Folders below ProgramData are readable for everyone otherwise.
        let done = std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .args(["*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-3-4:(OI)(CI)F"])
            .output()?;
        if !done.status.success() {
            return Err(io::Error::other(format!("cannot protect {}", path.display())));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Refuse a folder of the server that PCs could read, or whose protection would lock them out of a share.
/// Nothing is created or changed: the part of the path that exists already tells where it is.
pub fn outside_shares(folder: &Path, shares: &[PathBuf]) -> io::Result<()> {
    let refuse = |text: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, text));
    let folder = std::path::absolute(folder)?;
    let Some((there, place)) = folder
        .ancestors()
        .find_map(|part| Some((part, std::fs::canonicalize(part).ok()?)))
    else {
        return Ok(());
    };
    let rest = folder.strip_prefix(there).unwrap_or(Path::new(""));
    if rest.components().any(|part| part == std::path::Component::ParentDir) {
        return refuse("must be a path without '..'");
    }
    // A share that is offline is not served either.
    for share in shares.iter().filter_map(|share| std::fs::canonicalize(share).ok()) {
        if place.starts_with(&share) {
            return refuse("must not be inside a share, where PCs could read it");
        }
        if rest.as_os_str().is_empty() && share.starts_with(&place) {
            return refuse("must not contain a share: PCs could no longer open it");
        }
    }
    Ok(())
}

/// [`private_dir`], once it is sure that no share is affected.
pub fn private_dir_outside(folder: &Path, shares: &[PathBuf]) -> io::Result<()> {
    outside_shares(folder, shares)?;
    private_dir(folder)
}

/// Where the stores are unless `RDT_PASSWORDS_DIR` says otherwise.
pub fn default_folder() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("RDT").join("passwords")
    } else {
        PathBuf::from("/var/lib/rdt/passwords")
    }
}

/// `RDT_PASSWORDS_DIR` for commands that do not read the settings of the server.
pub fn folder_from_env() -> PathBuf {
    std::env::var_os("RDT_PASSWORDS_DIR")
        .filter(|value| !value.is_empty())
        .map_or_else(default_folder, PathBuf::from)
}

#[derive(Serialize, Deserialize)]
struct Marker {
    version: u32,
    id: String,
    /// Files with a password in the store. A PC asks only when its deployment uses one of them.
    files: Vec<String>,
}

/// Lower-case path of a file, then the key of a place, then its value.
type Values = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Default, Serialize, Deserialize)]
struct Content {
    version: u32,
    /// For the administrator who finds the file.
    share: String,
    values: Values,
    /// Places whose value went with their file or line. Whoever brings one back must hear that it is empty.
    #[serde(default)]
    forgotten: BTreeMap<String, BTreeSet<String>>,
}

/// One place as the console shows it. The value itself never leaves the server this way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub file: String,
    pub key: String,
    pub section: String,
    pub name: String,
    pub label: String,
    /// The value is in the store.
    pub stored: bool,
    /// The value is in the file, for everyone who can read the share.
    pub readable: bool,
}

/// New content of files of the share. `None` deletes one.
pub type Changes = Vec<(PathBuf, Option<Vec<u8>>)>;

/// The passwords of one share, in a file outside of it.
pub struct Store {
    root: PathBuf,
    file: PathBuf,
    id: String,
    content: Content,
    /// The values as they were read.
    before: Values,
    /// Whether a value changed since.
    pub changed: bool,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let parts: Vec<_> = relative.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    Some(parts.join("/"))
}

fn add_missing(values: &mut Values, more: &Values) {
    for (file, places) in more {
        let kept = values.entry(file.clone()).or_default();
        for (key, value) in places {
            kept.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
}

impl Store {
    /// The store of a share, or `None` while its passwords are in its files.
    pub fn open(root: &Path, folder: &Path) -> io::Result<Option<Self>> {
        let bytes = match std::fs::read(root.join(MARKER)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let marker: Marker =
            serde_json::from_slice(&bytes).map_err(|e| invalid(format!("{MARKER} is damaged: {e}")))?;
        if marker.version != 1 {
            return Err(invalid(format!("{MARKER} was written by a newer version of RDT")));
        }
        if marker.id.len() != 32 || !marker.id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid(format!("{MARKER} is damaged")));
        }
        let file = folder.join(format!("{}.json", marker.id));
        let bytes = std::fs::read(&file).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "the passwords of this share are in {} on its server, which cannot be read: {e}",
                    file.display()
                ),
            )
        })?;
        let content: Content =
            serde_json::from_slice(&bytes).map_err(|e| invalid(format!("{} is damaged: {e}", file.display())))?;
        Ok(Some(Store {
            root: root.to_path_buf(),
            file,
            id: marker.id,
            before: content.values.clone(),
            content,
            changed: false,
        }))
    }

    /// A new, empty store. Nothing is written before [`Store::publish`].
    pub fn create(root: &Path, folder: &Path) -> io::Result<Self> {
        private_dir_outside(folder, &[root.to_path_buf()])
            .map_err(|e| io::Error::new(e.kind(), format!("the folder for the passwords {e}")))?;
        let mut id = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut id)
            .map_err(|_| io::Error::other("the system has no random numbers"))?;
        let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Store {
            root: root.to_path_buf(),
            file: folder.join(format!("{id}.json")),
            id,
            content: Content {
                version: 1,
                share: root.display().to_string(),
                values: Values::new(),
                forgotten: BTreeMap::new(),
            },
            before: Values::new(),
            changed: false,
        })
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    fn save(&self) -> io::Result<()> {
        write_atomic(&self.file, &serde_json::to_vec_pretty(&self.content)?)
    }

    /// Save the new values, run `write` for the files, then drop the values nobody needs any more. When
    /// `write` fails, the old values count again, unless its journal is there: then the files still change.
    /// No value goes before it is sure that no file needs it, also when this process ends in between.
    pub fn publish(&mut self, write: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let after = self.content.values.clone();
        add_missing(&mut self.content.values, &self.before);
        self.save()?;
        let done = write();
        if done.is_ok() {
            self.content.values = after;
        } else if crate::mutation::lock_state(&self.root).map_or(true, |state| state.journal_pending) {
            return done;
        } else {
            // The new ones stay beside the old: `write` can have replaced a part of the files.
            self.content.values = self.before.clone();
            add_missing(&mut self.content.values, &after);
        }
        let saved = self.save();
        done.and(saved)
    }

    fn stored(&self, path: &str, place: &Place) -> Option<&String> {
        let values = self.content.values.get(&path.to_lowercase())?;
        values.get(&place.key).or_else(|| values.get(&place.old_key))
    }

    /// Every value, to find them in a text that must not have them.
    pub fn values(&self) -> Vec<String> {
        self.content
            .values
            .values()
            .flat_map(|file| file.values().cloned())
            .collect()
    }

    fn marker(&self) -> io::Result<(PathBuf, Option<Vec<u8>>)> {
        let marker = Marker {
            version: 1,
            id: self.id.clone(),
            files: self.content.values.keys().cloned().collect(),
        };
        Ok((self.root.join(MARKER), Some(serde_json::to_vec_pretty(&marker)?)))
    }

    /// Move the passwords of files about to be written into the store. A place that is still there and
    /// empty keeps its stored value, a place that is gone loses it.
    pub fn keep(&mut self, changes: Changes) -> io::Result<Changes> {
        let names: Vec<String> = self.content.values.keys().cloned().collect();
        let mut out = Vec::with_capacity(changes.len() + 1);
        for (path, data) in changes {
            let name = relative(&self.root, &path);
            // Only the store itself writes its marker: another one names a store that may be gone.
            if name.as_deref().is_some_and(is_marker) {
                continue;
            }
            let name = name.filter(|name| is_filtered(name));
            let (Some(name), Some(bytes)) = (&name, &data) else {
                if let Some(name) = name {
                    self.changed |= self.forget_file(&name.to_lowercase());
                }
                out.push((path, data));
                continue;
            };
            let text = decode_text(bytes.clone())?;
            let found = places(name, &text)?;
            let movable = |place: &Place| !stays(name, place) && !place.value.trim().is_empty();
            let mut values = BTreeMap::new();
            for place in found.iter().filter(|place| !stays(name, place)) {
                if movable(place) {
                    values.insert(place.key.clone(), place.value.clone());
                } else if let Some(value) = self.stored(name, place) {
                    values.insert(place.key.clone(), value.clone());
                }
            }
            let moved = rewrite(name, &text, &found, |place| movable(place).then(String::new));
            let key = name.to_lowercase();
            for gone in self.lost(name, &text)? {
                self.content.forgotten.entry(key.clone()).or_default().insert(gone);
            }
            if self.content.values.get(&key) != Some(&values)
                && (!values.is_empty() || self.content.values.contains_key(&key))
            {
                self.changed = true;
                match values.is_empty() {
                    true => self.content.values.remove(&key),
                    false => self.content.values.insert(key, values),
                };
            }
            out.push((path, Some(encoded(bytes, &moved))));
        }
        if !self.content.values.keys().eq(names.iter()) {
            out.push(self.marker()?);
        }
        Ok(out)
    }

    fn forget_file(&mut self, name: &str) -> bool {
        let Some(values) = self.content.values.remove(name) else {
            return false;
        };
        let forgotten = self.content.forgotten.entry(name.to_string()).or_default();
        forgotten.extend(values.into_keys());
        true
    }

    /// Everything of the share that is readable now, moved. With [`Store::create`] this turns it on.
    pub fn collect(&mut self) -> io::Result<Changes> {
        let mut changes = Changes::new();
        for name in files(&self.root)? {
            ensure_plain(&self.root, Path::new(&name))?;
            let path = self.root.join(&name);
            let bytes = std::fs::read(&path).map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
            let kept = self
                .keep(vec![(path.clone(), Some(bytes.clone()))])
                .map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
            changes.extend(
                kept.into_iter()
                    .filter(|(at, data)| *at == path && data.as_deref() != Some(&bytes)),
            );
        }
        // Files that somebody deleted by hand.
        let present: Vec<String> = files(&self.root)?.iter().map(|name| name.to_lowercase()).collect();
        let gone: Vec<String> = self
            .content
            .values
            .keys()
            .filter(|name| !present.contains(name))
            .cloned()
            .collect();
        for name in gone {
            self.forget_file(&name);
        }
        changes.push(self.marker()?);
        Ok(changes)
    }

    /// The files with their passwords, and without the marker: the way back.
    pub fn give_back(&self) -> io::Result<Changes> {
        let mut changes = Changes::new();
        for name in files(&self.root)? {
            let path = self.root.join(&name);
            let bytes = std::fs::read(&path)?;
            let filled = self.fill(&name, bytes.clone())?;
            if filled != bytes {
                changes.push((path, Some(filled)));
            }
        }
        changes.push((self.root.join(MARKER), None));
        Ok(changes)
    }

    /// Take away the marker of a store that is lost. The files keep their empty places.
    pub fn abandon(root: &Path) -> Changes {
        vec![(root.join(MARKER), None)]
    }

    /// Forget the values. After [`Store::give_back`] was written.
    pub fn delete(self) -> io::Result<()> {
        std::fs::remove_file(&self.file)
    }

    /// The content of a file with its stored passwords, for a copy that must work without the server.
    pub fn fill(&self, name: &str, bytes: Vec<u8>) -> io::Result<Vec<u8>> {
        if !self.content.values.contains_key(&name.to_lowercase()) {
            return Ok(bytes);
        }
        let text = decode_text(bytes.clone())?;
        let found = places(name, &text)?;
        let filled = rewrite(name, &text, &found, |place| {
            place
                .value
                .trim()
                .is_empty()
                .then(|| self.stored(name, place).cloned())
                .flatten()
        });
        Ok(encoded(&bytes, &filled))
    }

    /// All places of the share, without their values.
    pub fn list(&self) -> io::Result<Vec<Listed>> {
        list(&self.root, Some(self))
    }

    /// Section and name of the stored values of one file.
    pub fn names(&self, name: &str) -> io::Result<Vec<(String, String)>> {
        if !self.content.values.contains_key(&name.to_lowercase()) {
            return Ok(Vec::new());
        }
        let places = list_file(&self.root, name, Some(self))?;
        Ok(places
            .into_iter()
            .filter(|place| place.stored)
            .map(|place| (place.section, place.name))
            .collect())
    }

    /// Stored values that a new text of `name` has no place for.
    pub fn lost(&self, name: &str, text: &str) -> io::Result<Vec<String>> {
        let Some(values) = self.content.values.get(&name.to_lowercase()) else {
            return Ok(Vec::new());
        };
        let found = places(name, text)?;
        Ok(values
            .keys()
            .filter(|key| found.iter().all(|place| place.key != **key && place.old_key != **key))
            .cloned()
            .collect())
    }

    /// Replace the value of one place. An empty value forgets it.
    pub fn set(&mut self, name: &str, key: &str, value: &str) -> io::Result<()> {
        let text = decode_text(std::fs::read(self.root.join(name))?)?;
        let missing = || {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the file has no such place for a password any more",
            )
        };
        let found = places(name, &text)?;
        let place = found
            .iter()
            .find(|place| place.key == key && !stays(name, place))
            .ok_or_else(missing)?;
        if !place.value.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the file has a readable value there: move it into the store first",
            ));
        }
        let values = self.content.values.entry(name.to_lowercase()).or_default();
        values.remove(&place.old_key);
        match value.is_empty() {
            true => values.remove(key),
            false => values.insert(key.to_string(), value.to_string()),
        };
        self.changed = true;
        if values.is_empty() {
            self.content.values.remove(&name.to_lowercase());
        }
        Ok(())
    }

    /// The marker as it must be after [`Store::set`].
    pub fn marker_change(&self) -> io::Result<Changes> {
        Ok(vec![self.marker()?])
    }

    /// What PCs get, as the engine expects it. `wanted` picks the files.
    pub fn secrets(&self, wanted: impl Fn(&str) -> bool) -> io::Result<Vec<Secret>> {
        let mut out: Vec<Secret> = Vec::new();
        for name in self.content.values.keys().filter(|name| wanted(name)) {
            // The spelling of the file on the share, which is part of the section of an answer file.
            let Some(name) = files(&self.root)?.into_iter().find(|f| f.eq_ignore_ascii_case(name)) else {
                continue;
            };
            let text = decode_text(std::fs::read(self.root.join(&name))?)?;
            for place in places(&name, &text)? {
                if !place.active {
                    continue;
                }
                forget(&mut out, &place);
                if !place.value.trim().is_empty() {
                    continue;
                }
                let Some(value) = self.stored(&name, &place) else {
                    continue;
                };
                out.push(Secret {
                    section: place.section,
                    name: place.name,
                    value: value.clone(),
                });
            }
        }
        Ok(out)
    }
}

fn is_marker(name: &str) -> bool {
    name.eq_ignore_ascii_case(MARKER)
}

/// Labels of the places that have no password once `after` replaced `before`, though they had one.
pub fn emptied(name: &str, before: Option<&[u8]>, after: &[u8], store: Option<&Store>) -> io::Result<Vec<String>> {
    if !is_filtered(name) {
        return Ok(Vec::new());
    }
    let read = |bytes: &[u8]| decode_text(bytes.to_vec()).and_then(|text| places(name, &text));
    let had: HashSet<String> = match before.map(read).transpose()? {
        Some(found) => found
            .into_iter()
            .filter(|p| !p.value.trim().is_empty())
            .map(|p| p.key)
            .collect(),
        None => HashSet::new(),
    };
    let forgotten = store.and_then(|store| store.content.forgotten.get(&name.to_lowercase()));
    let was_stored =
        |place: &Place| forgotten.is_some_and(|keys| keys.contains(&place.key) || keys.contains(&place.old_key));
    Ok(read(after)?
        .into_iter()
        .filter(|place| place.active && place.value.trim().is_empty())
        .filter(|place| store.is_none_or(|store| store.stored(name, place).is_none()))
        .filter(|place| had.contains(&place.key) || was_stored(place))
        .map(|place| place.label)
        .collect())
}

/// The places of a share that have a password, readable or in `store`.
pub fn list(root: &Path, store: Option<&Store>) -> io::Result<Vec<Listed>> {
    let mut out = Vec::new();
    for name in files(root)? {
        out.extend(list_file(root, &name, store)?);
    }
    Ok(out)
}

fn list_file(root: &Path, name: &str, store: Option<&Store>) -> io::Result<Vec<Listed>> {
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{name}: {e}"));
    let text = std::fs::read(root.join(name)).and_then(decode_text).map_err(named)?;
    let found = places(name, &text).map_err(named)?;
    let listed = found.into_iter().filter(|place| !stays(name, place)).map(|place| {
        let readable = !place.value.trim().is_empty();
        Listed {
            file: name.to_string(),
            stored: !readable && store.is_some_and(|store| store.stored(name, &place).is_some()),
            readable,
            key: place.key,
            section: place.section,
            name: place.name,
            label: place.label,
        }
    });
    Ok(listed.filter(|place| place.readable || place.stored).collect())
}

#[cfg(test)]
#[path = "passwords_tests.rs"]
mod tests;
