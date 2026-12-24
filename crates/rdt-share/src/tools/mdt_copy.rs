//! Brings chosen parts of an MDT share into this one.
//!
//! Files are copied, never moved, so that each gets the rights of its new folder. A file that is there
//! with the same size and time is not copied again: after an interruption the same command goes on.
//! The catalogs are written last, in one step, and never name content that is not there yet. A file of
//! the new share that differs is only replaced when the selection says so.

use super::catalog::{key, Catalog, Item, Kind};
use super::mdt::{
    self, content, driver_entry, driver_folders, own_scripts, Analysis, Entry, Shares, KINDS, RULE_FILES,
};
use super::mdt_rules::{convert, RuleChange};
use super::walk::is_below;
use super::{display, invalid, named, now, pump, shown, stamp, write_files, Watch};
use crate::media_catalog::{control_xml, field, named as element, parse, rewrite_ranges};
use crate::mutation::{ensure_plain, write_atomic, write_control, ShareLock};
use crate::passwords::{filter, folder_from_env, is_filtered, Changes, Store};
use crate::settings::decode_text;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Default, Clone)]
pub struct Selection {
    /// Kinds such as `applications`. Empty together with `items`: everything.
    pub kinds: Vec<String>,
    /// IDs of single entries.
    pub items: Vec<String>,
    /// Replace entries and rules the new share has already.
    pub replace: bool,
    /// Address of the new share. Empty: the one in its own rules.
    pub address: String,
    /// Folder of the password store. `None`: from `RDT_PASSWORDS_DIR`.
    pub passwords: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub source: String,
    /// Names of what came over, by kind.
    pub done: BTreeMap<String, Vec<String>>,
    /// Added because something chosen needs it.
    pub added: Vec<String>,
    /// What stayed behind, with the reason.
    pub skipped: Vec<String>,
    pub copied_files: u64,
    pub copied_bytes: u64,
    /// Files that were there from an earlier run.
    pub reused_files: u64,
    pub rules: BTreeMap<String, Vec<RuleChange>>,
    /// Where the report was written, relative to the share.
    pub report: String,
}

/// The chosen entries and everything they need, by ID.
fn choose(analysis: &Analysis, selection: &Selection, added: &mut Vec<String>) -> io::Result<BTreeSet<String>> {
    for kind in &selection.kinds {
        if !KINDS.contains(&kind.as_str()) {
            return Err(invalid(format!(
                "'{kind}' is no kind of content. There are: {}",
                KINDS.join(", ")
            )));
        }
    }
    let by_id: BTreeMap<&str, &Entry> = analysis
        .entries
        .iter()
        .filter(|e| !e.id.is_empty())
        .map(|e| (e.id.as_str(), e))
        .collect();
    if let Some(unknown) = selection.items.iter().find(|i| !by_id.contains_key(i.as_str())) {
        return Err(invalid(format!("the MDT share has nothing with the ID '{unknown}'")));
    }
    let everything = selection.kinds.is_empty() && selection.items.is_empty();
    let mut chosen: BTreeSet<String> = by_id
        .iter()
        .filter(|(id, entry)| {
            everything || selection.kinds.iter().any(|k| k == entry.kind) || selection.items.iter().any(|i| i == *id)
        })
        .map(|(id, _)| id.to_string())
        .collect();
    let mut open: Vec<String> = chosen.iter().cloned().collect();
    while let Some(id) = open.pop() {
        for need in &by_id[id.as_str()].needs {
            // What the MDT share lacks itself is reported by the check of the new share.
            let Some(entry) = by_id.get(need.as_str()).filter(|_| !chosen.contains(need)) else {
                continue;
            };
            if !entry.present {
                added.push(format!("{} (needed by {})", entry.name, by_id[id.as_str()].name));
            }
            chosen.insert(need.clone());
            open.push(need.clone());
        }
    }
    added.sort();
    added.dedup();
    Ok(chosen)
}

pub fn import(source: &Path, target: &Path, selection: &Selection, watch: &Watch) -> io::Result<Imported> {
    import_with(source, target, selection, watch, |root, changes| {
        let changes: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
        write_control(root, &changes)
    })
}

/// The same with a function that writes the control files, all at once.
pub fn import_with(
    source: &Path,
    target: &Path,
    selection: &Selection,
    watch: &Watch,
    write: impl FnOnce(&Path, &Changes) -> io::Result<()>,
) -> io::Result<Imported> {
    let mut shares = mdt::open(source, target, &selection.address, watch)?;
    let analysis = mdt::inspect(&shares);
    let mut result = Imported {
        source: analysis.source.clone(),
        ..Imported::default()
    };
    let chosen = choose(&analysis, selection, &mut result.added)?;
    let names: BTreeMap<&str, &Entry> = analysis.entries.iter().map(|e| (e.id.as_str(), e)).collect();
    let folders = driver_folders(&shares.old);
    // Which items of the old catalogs come over.
    let mut taken: BTreeMap<Kind, Vec<&Item>> = BTreeMap::new();
    // A share has thousands of drivers: one line for each reason is enough.
    let mut drivers: BTreeMap<String, usize> = BTreeMap::new();
    let mut leave = |kind: Kind, item: &Item, why: String, skipped: &mut Vec<String>| match kind {
        Kind::Driver => *drivers.entry(why).or_default() += 1,
        _ => skipped.push(format!("{} '{}': {why}", kind.word(), item.name)),
    };
    let mut differing = BTreeMap::new();
    for kind in Kind::ALL {
        for item in shares.old.items(kind) {
            let id = match kind {
                Kind::Application => format!("application:{}", item.guid),
                Kind::System => format!("system:{}", item.guid),
                Kind::Package => format!("package:{}", item.guid),
                Kind::Driver => driver_entry(&folders, &item.guid),
                Kind::Sequence => format!("sequence:{}", item.id),
            };
            if !chosen.contains(&id) {
                continue;
            }
            let why = match conflict(&shares, kind, item, selection.replace) {
                None if !selection.replace => other_files(&shares, kind, item, &mut differing)?,
                why => why,
            };
            if let Some(why) = why {
                leave(kind, item, why, &mut result.skipped);
                continue;
            }
            taken.entry(kind).or_default().push(item);
        }
    }
    copy_content(&shares, &taken, &chosen, selection, watch, &mut result)?;

    watch.begin("Writing the catalogs", 0);
    watch.check()?;
    let _lock = ShareLock::acquire(&shares.target)?;
    // The copy can take hours. What somebody made in that time stays, as if it had been there before.
    shares.new = Catalog::load(&shares.target)?;
    for (kind, items) in &mut taken {
        items.retain(|item| {
            let why = conflict(&shares, *kind, item, selection.replace);
            let stays = why.is_none();
            if let Some(why) = why {
                leave(*kind, item, why, &mut result.skipped);
            }
            stays
        });
    }
    result.skipped.extend(
        drivers
            .into_iter()
            .map(|(why, count)| format!("{count} driver(s): {why}")),
    );
    let passwords = selection.passwords.clone().unwrap_or_else(folder_from_env);
    let store = Store::open(&shares.target, &passwords)?;
    let mut writes: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
    for kind in Kind::ALL {
        let items = taken.get(&kind).map(Vec::as_slice).unwrap_or_default();
        if items.is_empty() {
            continue;
        }
        let elements: Vec<(String, String)> = items
            .iter()
            .map(|i| (i.guid.clone(), mdt::converted(&shares, kind, i)))
            .collect();
        let merged = merge_items(&shares, kind, &elements)?;
        writes.insert(control(&shares.target, kind.catalog())?, merged.into_bytes());
        if let Some(groups) = merge_groups(&shares, kind, &items.iter().map(|i| i.guid.as_str()).collect())? {
            writes.insert(control(&shares.target, kind.groups())?, groups.into_bytes());
        }
        let list = result.done.entry(kind_name(kind).into()).or_default();
        if kind == Kind::Driver {
            list.push(format!("{} driver(s)", items.len()));
        } else {
            list.extend(items.iter().map(|i| i.name.clone()));
        }
    }
    sequence_files(
        &shares,
        taken.get(&Kind::Sequence).map(Vec::as_slice).unwrap_or_default(),
        store.is_some(),
        &mut writes,
        &mut result,
    )?;
    profiles(&shares, &chosen, &mut writes, &mut result)?;
    rules(&shares, &chosen, selection.replace, &mut writes, &mut result)?;
    if !writes.is_empty() {
        let changes = writes.into_iter().map(|(path, bytes)| (path, Some(bytes))).collect();
        write_files(&shares.target, store, changes, |changes| write(&shares.target, changes))?;
    }
    if chosen.contains("scripts:own") {
        result
            .done
            .entry("scripts".into())
            .or_default()
            .push(names["scripts:own"].name.clone());
    }
    result.skipped.sort();
    let report = format!("Logs/mdt-import-{}.json", stamp(now()));
    ensure_plain(&shares.target, Path::new(&report))?;
    result.report = shown(&report);
    write_atomic(
        &shares.target.join(&report),
        &serde_json::to_vec_pretty(&result).map_err(io::Error::other)?,
    )?;
    Ok(result)
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Application => "applications",
        Kind::System => "systems",
        Kind::Driver => "drivers",
        Kind::Package => "packages",
        Kind::Sequence => "sequences",
    }
}

/// Why an item cannot come over, if so.
fn conflict(shares: &Shares, kind: Kind, item: &Item, replace: bool) -> Option<String> {
    if item.guid.is_empty() {
        return Some("it has no GUID".into());
    }
    if kind == Kind::Sequence && super::relative(&item.id).is_none_or(|id| id.contains('/')) {
        return Some(format!("its ID '{}' is no usable folder name", item.id));
    }
    let there = shares.new.items(kind);
    if !replace && there.iter().any(|i| i.guid == item.guid) {
        return Some("the new share has it already".into());
    }
    let other = |i: &&Item| i.guid != item.guid;
    if kind == Kind::Sequence && there.iter().filter(other).any(|i| i.id.eq_ignore_ascii_case(&item.id)) {
        return Some(format!(
            "the new share has another task sequence with the ID {}",
            item.id
        ));
    }
    // Two items with one folder would overwrite each other's files.
    let folders = content(item, kind);
    let meet = |theirs: &[String]| {
        theirs.iter().any(|o| {
            let o = o.to_lowercase();
            folders
                .iter()
                .map(|f| f.to_lowercase())
                .any(|f| is_below(&f, &o) || is_below(&o, &f))
        })
    };
    // The editions of one image share its folder. One that came from the same MDT share is no stranger.
    let related = |i: &Item| {
        let twin = shares.old.items(kind).iter().find(|old| old.guid == i.guid);
        twin.is_some_and(|old| content(old, kind) == content(i, kind))
    };
    let owner = there
        .iter()
        .filter(other)
        .find(|i| meet(&content(i, kind)) && !related(i));
    owner.map(|o| {
        format!(
            "its folder {} belongs to '{}' in the new share",
            shown(&folders[0]),
            o.name
        )
    })
}

/// Why an item stays out because its folder in the new share has other files. No catalog may name
/// them, but somebody put them there. `known` keeps the answer for items with the same folder.
fn other_files(
    shares: &Shares,
    kind: Kind,
    item: &Item,
    known: &mut BTreeMap<String, Option<String>>,
) -> io::Result<Option<String>> {
    if kind == Kind::Sequence {
        return Ok(None);
    }
    for folder in content(item, kind) {
        if !known.contains_key(&folder) {
            let mut found = None;
            if shares.target.join(&folder).exists() {
                for entry in shares.inventory.below(&folder).filter(|e| !e.dir) {
                    if differs(shares, &entry.path)? {
                        found = Some(format!(
                            "the new share has another {}. Remove it there, or choose to replace",
                            shown(&entry.path)
                        ));
                        break;
                    }
                }
            }
            known.insert(folder.clone(), found);
        }
        if let Some(why) = &known[&folder] {
            return Ok(Some(why.clone()));
        }
    }
    Ok(None)
}

/// The new share has a file with this path and other content.
fn differs(shares: &Shares, path: &str) -> io::Result<bool> {
    let there = shares.target.join(path);
    Ok(there.exists() && !same(&shares.source.join(path), &there)?)
}

struct Copy {
    path: String,
    size: u64,
}

fn copy_content(
    shares: &Shares,
    taken: &BTreeMap<Kind, Vec<&Item>>,
    chosen: &BTreeSet<String>,
    selection: &Selection,
    watch: &Watch,
    result: &mut Imported,
) -> io::Result<()> {
    let mut wanted: BTreeMap<String, Copy> = BTreeMap::new();
    let mut add = |path: &str| {
        for entry in shares.inventory.below(path).filter(|e| !e.dir) {
            wanted.insert(
                entry.path.to_lowercase(),
                Copy {
                    path: entry.path.clone(),
                    size: entry.size,
                },
            );
        }
    };
    for (kind, items) in taken.iter().filter(|(kind, _)| **kind != Kind::Sequence) {
        for item in items {
            content(item, *kind).iter().for_each(|path| add(path));
        }
    }
    let mut loose = Vec::new();
    if chosen.contains("scripts:$OEM$") {
        let files = shares.inventory.below("$OEM$").filter(|e| !e.dir);
        loose.extend(files.map(|e| e.path.clone()));
    }
    if chosen.contains("scripts:own") {
        loose.extend(own_scripts(&shares.inventory));
    }
    for path in loose {
        // A file with the same name can be one of the new share's own.
        if !selection.replace && differs(shares, &path)? {
            result.skipped.push(format!(
                "{}: the new share has another file with this name",
                shown(&path)
            ));
        } else {
            add(&path);
        }
    }
    watch.begin("Copying", wanted.values().map(|c| c.size).sum());
    for copy in wanted.into_values() {
        watch.check()?;
        ensure_plain(&shares.target, Path::new(&copy.path))?;
        let (from, to) = (shares.source.join(&copy.path), shares.target.join(&copy.path));
        if same(&from, &to)? {
            watch.add(copy.size);
            result.reused_files += 1;
            continue;
        }
        copy_file(&from, &to, watch)?;
        crate::progress::checkpoint(&to);
        result.copied_files += 1;
        result.copied_bytes += copy.size;
    }
    Ok(())
}

/// Same size and time. FAT and some network drives keep times to two seconds.
fn same(from: &Path, to: &Path) -> io::Result<bool> {
    let there = match fs::metadata(to) {
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(false)
        }
        there => there.map_err(|e| named(to, e))?,
    };
    let here = fs::metadata(from).map_err(|e| named(from, e))?;
    let (a, b) = (here.modified()?, there.modified()?);
    let apart = a
        .duration_since(b)
        .or_else(|_| b.duration_since(a))
        .unwrap_or(Duration::MAX);
    Ok(there.is_file() && here.len() == there.len() && apart <= Duration::from_secs(2))
}

/// A new file in the folder it belongs to: it takes over the rights of that folder.
fn copy_file(from: &Path, to: &Path, watch: &Watch) -> io::Result<()> {
    let folder = to.parent().ok_or_else(|| invalid("a file without a folder"))?;
    fs::create_dir_all(folder).map_err(|e| named(folder, e))?;
    let mut source = File::open(from).map_err(|e| named(from, e))?;
    let before = source.metadata()?;
    let mut staged = tempfile::Builder::new().prefix(".rdt-copy-").tempfile_in(folder)?;
    let (size, _) = pump(&mut source, staged.as_file_mut(), watch).map_err(|e| named(from, e))?;
    if size != before.len() {
        return Err(io::Error::other(format!(
            "{} changed while it was copied",
            display(from)
        )));
    }
    // A temporary file is only for its owner. A file of the share is for the PCs.
    #[cfg(unix)]
    staged
        .as_file()
        .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
    staged.as_file().set_modified(before.modified()?)?;
    staged.as_file().sync_all()?;
    crate::share::make_writable(to)?;
    staged.persist(to).map_err(|e| named(to, e.error))?;
    Ok(())
}

/// The control file with this name, in the letter case it has.
fn control(share: &Path, name: &str) -> io::Result<PathBuf> {
    spelled(&share.join("Control"), name)
}

/// The file or folder with this name as it is there, whatever its letter case: Linux would keep two.
fn spelled(folder: &Path, name: &str) -> io::Result<PathBuf> {
    Ok(crate::media_catalog::find_entry_ci(folder, name)?.unwrap_or_else(|| folder.join(name)))
}

/// An insertion before the end of an element, also when it is written as `<name/>`.
fn append(xml: &str, node: roxmltree::Node<'_, '_>, text: &str) -> (Range<usize>, String) {
    let range = node.range();
    if xml[range.clone()].ends_with("/>") {
        let name = xml[range.start + 1..]
            .split(|c: char| c.is_whitespace() || "/>".contains(c))
            .next()
            .unwrap_or_default();
        return (range.end - 2..range.end, format!(">{text}</{name}>"));
    }
    let end = range.start + xml[range].rfind("</").unwrap_or_default();
    (end..end, text.to_string())
}

/// The root element of a catalog that does not exist yet, as MDT writes it.
fn empty(name: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<{name}>\r\n</{name}>\r\n")
}

fn merge_items(shares: &Shares, kind: Kind, elements: &[(String, String)]) -> io::Result<String> {
    let name = kind.catalog();
    let xml = control_xml(&shares.target, name)?.unwrap_or_else(|| {
        empty(match kind {
            Kind::Application => "applications",
            Kind::System => "oss",
            Kind::Driver => "drivers",
            Kind::Package => "packages",
            Kind::Sequence => "tss",
        })
    });
    let doc = parse(&xml, name)?;
    let there: BTreeMap<String, Range<usize>> = doc
        .root_element()
        .children()
        .filter(|n| element(*n, kind.element()))
        .filter_map(|n| Some((key(n.attribute("guid")?), n.range())))
        .collect();
    let mut edits = Vec::new();
    let mut new = String::new();
    for (guid, text) in elements {
        match there.get(guid) {
            Some(range) => edits.push((range.clone(), text.clone())),
            None => new.push_str(&format!("  {text}\r\n")),
        }
    }
    if !new.is_empty() {
        edits.push(append(&xml, doc.root_element(), &new));
    }
    Ok(rewrite_ranges(&xml, edits))
}

/// Put the items into the same folders of the tree as before. `None`: nothing to add.
fn merge_groups(shares: &Shares, kind: Kind, items: &BTreeSet<&str>) -> io::Result<Option<String>> {
    let Some(old) = control_xml(&shares.source, kind.groups())? else {
        return Ok(None);
    };
    let old_doc = parse(&old, kind.groups())?;
    let xml = control_xml(&shares.target, kind.groups())?.unwrap_or_else(|| empty("groups"));
    let doc = parse(&xml, kind.groups())?;
    let there: Vec<_> = doc.root_element().children().filter(|n| element(*n, "group")).collect();
    let mut edits = Vec::new();
    let mut new = String::new();
    for group in old_doc.root_element().children().filter(|n| element(*n, "group")) {
        let members: Vec<&str> = group
            .children()
            .filter(|n| element(*n, "Member"))
            .filter_map(|n| n.text().map(str::trim))
            .filter(|m| items.contains(key(m).as_str()))
            .collect();
        if members.is_empty() {
            continue;
        }
        let name = field(group, "Name");
        let line = |member: &&str| format!("    <Member>{member}</Member>\r\n");
        if let Some(known) = there.iter().find(|n| field(**n, "Name").eq_ignore_ascii_case(name)) {
            let has: BTreeSet<String> = known
                .children()
                .filter(|n| element(*n, "Member"))
                .filter_map(|n| n.text().map(key))
                .collect();
            let text: String = members.iter().filter(|m| !has.contains(&key(m))).map(line).collect();
            if !text.is_empty() {
                edits.push(append(&xml, *known, &text));
            }
            continue;
        }
        // The folder of another name must keep its GUID.
        let guid = group
            .attribute("guid")
            .map(key)
            .filter(|g| !there.iter().any(|n| n.attribute("guid").is_some_and(|o| key(o) == *g)));
        let mut without: Vec<(Range<usize>, String)> = group
            .children()
            .filter(|n| element(*n, "Member") && !items.contains(key(n.text().unwrap_or_default()).as_str()))
            .map(|n| (n.range(), String::new()))
            .collect();
        if guid.is_none() {
            if let Some(attribute) = group.attribute_node("guid") {
                without.push((attribute.range_value(), new_guid()?));
            }
        }
        without.sort_by_key(|(range, _)| range.start);
        let start = group.range().start;
        let mut text = old[group.range()].to_string();
        for (range, with) in without.into_iter().rev() {
            text.replace_range(range.start - start..range.end - start, &with);
        }
        new.push_str(&format!("  {text}\r\n"));
    }
    if !new.is_empty() {
        edits.push(append(&xml, doc.root_element(), &new));
    }
    Ok((!edits.is_empty()).then(|| rewrite_ranges(&xml, edits)))
}

fn new_guid() -> io::Result<String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("the system gives no random numbers"))?;
    let hex = super::hex(&bytes);
    Ok(format!(
        "{{{}-{}-4{}-a{}-{}}}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    ))
}

/// Whether a file beside a sequence has a password at a place the store does not know, such as in a
/// copy of an answer file with another name.
fn hides_password(name: &str, bytes: &[u8]) -> bool {
    let lower = name.to_ascii_lowercase();
    let like = match lower.rsplit('.').next() {
        _ if is_filtered(name) => return false,
        Some("xml") => "Control/X/Unattend.xml",
        Some("txt" | "ini" | "sif" | "inf") => "Control/CustomSettings.ini",
        _ => return false,
    };
    // Compared as text: a commented password is one too.
    let text = decode_text(bytes.to_vec()).unwrap_or_default();
    filter(like, text.clone().into_bytes()).is_ok_and(|(without, _)| without != text.as_bytes())
}

/// `TS.xml`, the answer files and whatever else lies beside them.
fn sequence_files(
    shares: &Shares,
    items: &[&Item],
    on_request: bool,
    writes: &mut BTreeMap<PathBuf, Vec<u8>>,
    result: &mut Imported,
) -> io::Result<()> {
    for item in items {
        let folder = control(&shares.target, &item.id)?;
        if let Some(sequence) = shares
            .old
            .sequences
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&item.id))
        {
            if let Some(xml) = &sequence.xml {
                let text = mdt::converted_sequence(shares, xml);
                // Written as UTF-8, whatever it was.
                writes.insert(
                    spelled(&folder, "TS.xml")?,
                    rewrite_ranges(&text, Vec::new()).into_bytes(),
                );
            }
        }
        for entry in shares
            .inventory
            .below(&format!("Control/{}", item.id))
            .filter(|e| !e.dir)
        {
            let inside = &entry.path[format!("Control/{}/", item.id).len()..];
            if inside.eq_ignore_ascii_case("TS.xml") {
                continue;
            }
            let bytes = fs::read(shares.source.join(&entry.path))?;
            if on_request && hides_password(&entry.path, &bytes) {
                result.skipped.push(format!(
                    "{}: it has a password, which would be readable in this share",
                    shown(&entry.path)
                ));
                continue;
            }
            writes.insert(spelled(&folder, inside)?, bytes);
        }
    }
    Ok(())
}

fn profiles(
    shares: &Shares,
    chosen: &BTreeSet<String>,
    writes: &mut BTreeMap<PathBuf, Vec<u8>>,
    result: &mut Imported,
) -> io::Result<()> {
    const FILE: &str = "SelectionProfiles.xml";
    let Some(old) = control_xml(&shares.source, FILE)? else {
        return Ok(());
    };
    let old_doc = parse(&old, FILE)?;
    let mut new = String::new();
    for node in old_doc.descendants().filter(|n| element(*n, "selectionProfile")) {
        let name = field(node, "Name");
        if name.is_empty() || !chosen.contains(&format!("profile:{name}")) {
            continue;
        }
        // The usual ones such as Everything are in every share.
        if shares.new.profile(name).is_some() {
            continue;
        }
        new.push_str(&format!("  {}\r\n", &old[node.range()]));
        result.done.entry("profiles".into()).or_default().push(name.to_string());
    }
    if !new.is_empty() {
        let xml = control_xml(&shares.target, FILE)?.unwrap_or_else(|| empty("selectionProfiles"));
        let doc = parse(&xml, FILE)?;
        let text = rewrite_ranges(&xml, vec![append(&xml, doc.root_element(), &new)]);
        writes.insert(control(&shares.target, FILE)?, text.into_bytes());
    }
    Ok(())
}

fn rules(
    shares: &Shares,
    chosen: &BTreeSet<String>,
    replace: bool,
    writes: &mut BTreeMap<PathBuf, Vec<u8>>,
    result: &mut Imported,
) -> io::Result<()> {
    let texts = |catalog: &Catalog| [catalog.rules.clone(), catalog.bootstrap.clone()];
    for ((name, old), new) in RULE_FILES.into_iter().zip(texts(&shares.old)).zip(texts(&shares.new)) {
        if !chosen.contains(&format!("rules:{name}")) {
            continue;
        }
        let (text, changes) = convert(&old, &shares.roots, &shares.address);
        if new.trim().is_empty() || replace {
            writes.insert(control(&shares.target, name)?, text.into_bytes());
            result.done.entry("rules".into()).or_default().push(name.to_string());
        } else {
            // Rules decide about every PC: they are never replaced without a word.
            let beside = name.replace(".ini", ".from-mdt.ini");
            // Nothing reads this file, so nothing would protect the passwords in it.
            let (text, _) = filter(&format!("Control/{name}"), text.into_bytes())?;
            writes.insert(control(&shares.target, &beside)?, text);
            result.skipped.push(format!(
                "{name}: the new share has its own. The converted rules are in Control\\{beside}, without their passwords"
            ));
        }
        result.rules.insert(name.to_string(), changes);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
