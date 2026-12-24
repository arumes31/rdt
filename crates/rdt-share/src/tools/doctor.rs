//! `rdt doctor`: everything `rdt check` finds, and what only shows in the files of the share.

use super::catalog::{Catalog, Kind};
use super::steps::{assigned, commands};
use super::storage::scripts;
use super::texts::{self, files, is_stock_script, is_system_program, mentions, Roots};
use super::walk::{walk, Inventory};
use super::{check, count, display, relative, rights, share_root, shown, wim, Finding, Severity, Watch};
use crate::media_catalog::parse;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// Windows programs without support for long paths read files up to here.
const MAX_PATH: usize = 259;

#[derive(Debug, Default, Clone)]
pub struct Options {
    /// The account PCs open the share with. Empty: the one in Bootstrap.ini.
    pub account: String,
    /// Leave the rights out: they take the longest.
    pub skip_rights: bool,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnosis {
    pub findings: Vec<Finding>,
    pub errors: usize,
    pub warnings: usize,
    pub files: usize,
    /// The account whose rights were checked, or empty.
    pub account: String,
}

pub fn examine(share: &Path, options: &Options, watch: &Watch) -> io::Result<Diagnosis> {
    let root = share_root(share)?;
    watch.begin("Reading the catalogs", 0);
    let catalog = Catalog::load(&root)?;
    let mut findings = check::inspect(&root, &catalog)?;
    let account = account(&catalog, options, &display(&root), &mut findings);
    watch.begin("Reading the folders", 0);
    let inventory = look(&root, account.as_ref(), watch)?;
    for (folder, why) in &inventory.unreadable {
        findings.push(
            Finding::error("folder-unreadable", folder, format!("The folder cannot be read: {why}"))
                .fix("Run the check as an administrator of the server, or repair the folder's permissions."),
        );
    }
    watch.begin("Checking the content", 0);
    content(&root, &catalog, &inventory, watch, &mut findings)?;
    named_files(&catalog, &inventory, &mut findings);
    long_paths(&root, &catalog, &inventory, &mut findings);
    texts_of_scripts(&root, &catalog, &inventory, watch, &mut findings)?;
    if let Some(account) = &account {
        rights_of(&root, &inventory, account, &mut findings);
    }
    findings.sort();
    findings.dedup();
    Ok(Diagnosis {
        errors: count(&findings, Severity::Error),
        warnings: count(&findings, Severity::Warn),
        files: inventory.entries.iter().filter(|e| !e.dir).count(),
        account: account.map(|a| a.name).unwrap_or_default(),
        findings,
    })
}

#[cfg(windows)]
fn look(root: &Path, account: Option<&rights::Account>, watch: &Watch) -> io::Result<Inventory> {
    match account {
        Some(account) => walk(root, watch, Some(&rights::probe(account))),
        None => walk(root, watch, None),
    }
}

#[cfg(not(windows))]
fn look(root: &Path, _: Option<&rights::Account>, watch: &Watch) -> io::Result<Inventory> {
    walk(root, watch, None)
}

#[cfg(windows)]
fn rights_of(root: &Path, inventory: &Inventory, account: &rights::Account, findings: &mut Vec<Finding>) {
    let readable = rights::descriptor(root)
        .ok()
        .and_then(|d| rights::grants(&d, &account.sids, rights::needed("", true)))
        .unwrap_or(true);
    let passes_on = |folder: &str| {
        rights::descriptor(&root.join(folder))
            .ok()
            .and_then(|d| rights::inherits(&d, &account.sids))
            .unwrap_or(false)
    };
    rights::report(inventory, &display(root), account, readable, &passes_on, findings);
}

#[cfg(not(windows))]
fn rights_of(_: &Path, _: &Inventory, _: &rights::Account, _: &mut Vec<Finding>) {}

/// The account from the options or `Bootstrap.ini`, if its rights can be checked here.
fn account(catalog: &Catalog, options: &Options, root: &str, findings: &mut Vec<Finding>) -> Option<rights::Account> {
    if options.skip_rights {
        return None;
    }
    let ini = rdt_core::settings::ini::Ini::parse(&catalog.bootstrap);
    let value = |name: &str| ini.get("Default", name).unwrap_or_default().trim().to_string();
    let name = match (options.account.trim(), value("UserDomain"), value("UserID")) {
        ("", _, user) if user.is_empty() => {
            findings.push(Finding::new(
                Severity::Info,
                "rights-skipped",
                root,
                "No account to check the rights of: Bootstrap.ini names no UserID, and --account was not given",
            ));
            return None;
        }
        ("", domain, user) if domain.is_empty() || user.contains(['\\', '@']) => user,
        ("", domain, user) => format!("{domain}\\{user}"),
        (given, ..) => given.to_string(),
    };
    #[cfg(windows)]
    match rights::lookup(&name) {
        Ok(account) => return Some(account),
        Err(error) => findings.push(
            Finding::warn("rights-skipped", root, format!("The rights were not checked: {error}"))
                .fix("Name the account with --account, or run the check on the server that holds the share."),
        ),
    }
    #[cfg(not(windows))]
    findings.push(Finding::new(
        Severity::Info,
        "rights-skipped",
        root,
        format!("The rights of {name} were not checked: that needs Windows. On a Samba server, compare the owner and mode of the files"),
    ));
    None
}

/// Sources, images and packages the catalogs name.
fn content(
    root: &Path,
    catalog: &Catalog,
    inventory: &Inventory,
    watch: &Watch,
    findings: &mut Vec<Finding>,
) -> io::Result<()> {
    for kind in [Kind::Application, Kind::Driver, Kind::Package] {
        for item in catalog.items(kind) {
            // A profile or a winget application needs no folder.
            let no_source = kind == Kind::Application
                && (item.command.is_empty() || item.command.trim_start().to_ascii_lowercase().starts_with("winget"));
            if no_source || item.source.is_empty() {
                continue;
            }
            let place = format!("{} '{}'", kind.word(), item.name);
            let Some(path) = relative(&item.source) else {
                findings.push(Finding::error(
                    "source-outside",
                    place,
                    format!("Its source {} is not in the share", item.source),
                ));
                continue;
            };
            let there = inventory.get(&path);
            if there.is_none() {
                let severity = if item.enabled { Severity::Error } else { Severity::Warn };
                findings.push(
                    Finding::new(
                        severity,
                        "source-missing",
                        place,
                        format!("Its source folder {} does not exist", shown(&path)),
                    )
                    .fix("Copy the files back, or delete the entry from the catalog."),
                );
            } else if there.is_some_and(|e| e.dir) && !inventory.below(&path).any(|e| !e.dir) {
                findings.push(Finding::warn(
                    "source-empty",
                    place,
                    format!("Its source folder {} is empty", shown(&path)),
                ));
            }
        }
        watch.check()?;
    }
    let mut images: BTreeMap<String, Result<Vec<u32>, String>> = BTreeMap::new();
    for item in catalog.items(Kind::System) {
        let place = format!("operating system '{}'", item.name);
        let Some(path) = relative(&item.image_file) else {
            // An entry for setup files only has no image of its own.
            if !item.image_file.is_empty() || relative(&item.source).is_none() {
                findings.push(Finding::error(
                    "image-missing",
                    place,
                    "It names no image file in the share",
                ));
            }
            continue;
        };
        if !inventory.has_file(&path) {
            findings.push(
                Finding::error(
                    "image-missing",
                    place,
                    format!("Its image {} does not exist", shown(&path)),
                )
                .fix("Copy the image back, or delete the entry from the catalog."),
            );
            continue;
        }
        watch.check()?;
        let known = images.entry(path.to_lowercase()).or_insert_with(|| {
            let spelled = inventory.get(&path).map_or(path.as_str(), |e| e.path.as_str());
            wim::indexes(&root.join(spelled)).map_err(|e| e.to_string())
        });
        match known {
            Err(why) => findings.push(
                Finding::error(
                    "image-damaged",
                    place,
                    format!("Its image {} cannot be used: {why}", shown(&path)),
                )
                .fix("Import the image again."),
            ),
            Ok(indexes) => {
                let wanted = if item.image_index.is_empty() {
                    "1"
                } else {
                    &item.image_index
                };
                if !wanted.parse().is_ok_and(|index| indexes.contains(&index)) {
                    let has: Vec<String> = indexes.iter().map(u32::to_string).collect();
                    findings.push(
                        Finding::error(
                            "image-index",
                            place,
                            format!(
                                "Its image {} has no index {wanted}, only {}",
                                shown(&path),
                                has.join(", ")
                            ),
                        )
                        .fix("Register the edition again with an index the image has."),
                    );
                }
            }
        }
    }
    Ok(())
}

/// Files a command needs that are nowhere the engine looks: beside the installer, or in Scripts.
fn missing(command: &str, folders: &[String], inventory: &Inventory, roots: &Roots) -> Vec<String> {
    let mut lost = Vec::new();
    for file in files(command) {
        let lower = file.to_ascii_lowercase();
        let rooted = mentions(&file, roots).into_iter().find(|m| m.rooted);
        if let Some(mention) = rooted {
            if !mention.open && !inventory.has_file(&mention.path) {
                lost.push(shown(&mention.path));
            }
            continue;
        }
        // Another place: a variable of the PC, a local drive or another server.
        if lower.contains(['%', '$', ':']) || lower.starts_with(r"\\") {
            continue;
        }
        let bare = !lower.contains(['\\', '/']);
        if bare && is_system_program(&lower) {
            continue;
        }
        let name = file
            .trim_start_matches(".\\")
            .trim_start_matches("./")
            .replace('\\', "/");
        if !folders
            .iter()
            .any(|folder| inventory.has_file(&texts::joined(&format!("{folder}/{name}"))))
        {
            lost.push(shown(&name));
        }
    }
    lost
}

fn named_files(catalog: &Catalog, inventory: &Inventory, findings: &mut Vec<Finding>) {
    let roots = catalog.roots();
    let gone = |place: String, file: String| {
        Finding::warn(
            "file-missing",
            place,
            format!("The command line names {file}, which does not exist"),
        )
        .fix("Copy the file there, or correct the command line.")
    };
    for app in catalog.items(Kind::Application) {
        let mut folders: Vec<String> = [&app.source, &app.working]
            .into_iter()
            .chain(&app.content_paths)
            .filter_map(|p| relative(p))
            .filter(|p| inventory.has_dir(p))
            .collect();
        if folders.is_empty() {
            continue; // Reported as a missing source.
        }
        folders.push("Scripts".into());
        for file in missing(&app.command, &folders, inventory, &roots) {
            findings.push(gone(format!("application '{}'", app.name), file));
        }
    }
    let scripts = ["Scripts".to_string(), "Tools".to_string(), String::new()];
    for sequence in &catalog.sequences {
        let Some(doc) = sequence.xml.as_deref().and_then(|xml| parse(xml, "TS.xml").ok()) else {
            continue;
        };
        for (step, command) in commands(&doc) {
            for file in missing(&command, &scripts, inventory, &roots) {
                // The engine has its own for these.
                let name = file.rsplit('\\').next().unwrap_or(&file);
                if !is_stock_script(name) && !name.eq_ignore_ascii_case("smsboot.exe") {
                    findings.push(gone(format!("task sequence {}, step '{step}'", sequence.id), file));
                }
            }
        }
        for (step, name, value) in assigned(&doc) {
            let place = format!("task sequence {}, step '{step}'", sequence.id);
            if value.is_empty() || value.contains('%') {
                continue;
            }
            match name.to_ascii_lowercase().as_str() {
                "scriptname" => {
                    if !find_script(&value, inventory, &roots) {
                        findings.push(
                            Finding::error(
                                "script-missing",
                                place,
                                format!("The script {value} is not in Scripts, so the step fails"),
                            )
                            .fix("Copy the script to the folder Scripts of the share."),
                        );
                    }
                }
                "imagefile" | "imagepath" if relative(&value).is_some_and(|p| !inventory.has_file(&p)) => {
                    findings.push(Finding::error(
                        "image-missing",
                        place,
                        format!("The image {value} does not exist"),
                    ));
                }
                _ => {}
            }
        }
    }
    for (file, text) in [
        ("CustomSettings.ini", &catalog.rules),
        ("Bootstrap.ini", &catalog.bootstrap),
    ] {
        for line in super::rules::lines(text) {
            let lower = line.key.to_ascii_lowercase();
            let hook = lower == "userexit"
                || (lower.starts_with("hook") && (lower.ends_with("before") || lower.ends_with("after")));
            if hook
                && line.value.to_ascii_lowercase().ends_with(".ps1")
                && !line.value.contains('%')
                && !find_script(&line.value, inventory, &roots)
            {
                findings.push(
                    Finding::error(
                        "script-missing",
                        format!("Control\\{file}, line {}", line.number),
                        format!("{} names {}, which is not in Scripts", line.key, line.value),
                    )
                    .fix("Copy the script to the folder Scripts of the share."),
                );
            }
        }
    }
}

/// As `Find-RdtFile` of the engine looks for it. A path to another place is not judged.
fn find_script(name: &str, inventory: &Inventory, roots: &Roots) -> bool {
    if let Some(mention) = mentions(name, roots).into_iter().find(|m| m.rooted) {
        return mention.open || inventory.has_file(&mention.path);
    }
    let Some(name) = relative(name) else { return true };
    ["Scripts", "Tools", "Servicing", "Control", "Templates"]
        .iter()
        .any(|folder| {
            ["", "x64/", "x86/"]
                .iter()
                .any(|arch| inventory.has_file(&format!("{folder}/{arch}{name}")))
        })
        || inventory.has_file(&name)
}

fn long_paths(root: &Path, catalog: &Catalog, inventory: &Inventory, findings: &mut Vec<Finding>) {
    // The PCs see the share by its address, which can be longer than the path on the server.
    let address = catalog
        .addresses
        .iter()
        .map(|a| a.trim_end_matches('\\').encode_utf16().count())
        .max();
    let prefix = address.unwrap_or_else(|| display(root).encode_utf16().count()) + 1;
    let mut folders: BTreeMap<String, (usize, usize, &str)> = BTreeMap::new();
    for entry in inventory.entries.iter().filter(|e| !e.dir) {
        let length = prefix + entry.path.encode_utf16().count();
        if length > MAX_PATH {
            let folder = entry.path.split('/').take(3).collect::<Vec<_>>().join("/");
            let slot = folders.entry(folder).or_insert((0, 0, ""));
            slot.0 += 1;
            if length > slot.1 {
                (slot.1, slot.2) = (length, &entry.path);
            }
        }
    }
    for (folder, (files, longest, example)) in folders {
        findings.push(
            Finding::warn(
                "path-long",
                shown(&folder),
                format!(
                    "{files} file(s) have a path of more than {MAX_PATH} characters as a PC sees it, the longest has {longest}: {}",
                    shown(example)
                ),
            )
            .fix("Shorten the names of the folders. Setup programs and DISM may not find these files."),
        );
    }
}

/// Passwords, other servers and missing files in scripts and command lines.
fn texts_of_scripts(
    root: &Path,
    catalog: &Catalog,
    inventory: &Inventory,
    watch: &Watch,
    findings: &mut Vec<Finding>,
) -> io::Result<()> {
    let own = own_servers(catalog);
    let foreign = |host: &str| {
        let short = host.split('.').next().unwrap_or(host);
        !own.iter()
            .any(|o| o == host || (o.parse::<std::net::IpAddr>().is_err() && o.split('.').next() == Some(short)))
    };
    let look = |place: &dyn Fn(usize) -> String, text: &str, findings: &mut Vec<Finding>| {
        for line in texts::password_lines(text) {
            findings.push(
                Finding::warn(
                    "password-in-text",
                    place(line),
                    "A password stands here as plain text. Every PC that deploys can read it",
                )
                .fix("Take it from a rule or ask for it, and change the password: it has been readable."),
            );
        }
        for (line, host) in texts::servers(text) {
            if foreign(&host) {
                findings.push(
                    Finding::warn("other-server", place(line), format!("It names the server {host}"))
                        .fix("Check that the server still exists and that PCs can reach it, or use %DEPLOYROOT%."),
                );
            }
        }
    };
    for app in catalog.items(Kind::Application) {
        look(&|_| format!("application '{}'", app.name), &app.command, findings);
    }
    for sequence in &catalog.sequences {
        let Some(doc) = sequence.xml.as_deref().and_then(|xml| parse(xml, "TS.xml").ok()) else {
            continue;
        };
        for (step, command) in commands(&doc) {
            look(
                &|_| format!("task sequence {}, step '{step}'", sequence.id),
                &command,
                findings,
            );
        }
    }
    // Rules hold the passwords of the deployment on purpose, but may still name an old server.
    for (file, text) in [
        ("CustomSettings.ini", &catalog.rules),
        ("Bootstrap.ini", &catalog.bootstrap),
    ] {
        for (line, host) in texts::servers(text).into_iter().filter(|(_, host)| foreign(host)) {
            let content = text.lines().nth(line - 1).unwrap_or_default().trim_start();
            if !content.starts_with([';', '#']) {
                findings.push(
                    Finding::warn(
                        "other-server",
                        format!("Control\\{file}, line {line}"),
                        format!("It names the server {host}"),
                    )
                    .fix("Check that the server still exists and that PCs can reach it."),
                );
            }
        }
    }
    let roots = catalog.roots();
    for (path, text) in scripts(root, inventory, watch)? {
        let place = |line: usize| format!("{}, line {line}", shown(&path));
        look(&place, &text, findings);
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        for (number, line) in text.lines().enumerate() {
            if line.trim_start().starts_with(['#', '\'', ';'])
                || line.trim_start().to_ascii_lowercase().starts_with("rem ")
            {
                continue;
            }
            // `$PSScriptRoot\x.msi` and `%~dp0x.msi` lie beside the script.
            let line = line
                .replace("$PSScriptRoot", &format!("%DEPLOYROOT%\\{}", shown(folder)))
                .replace("%~dp0", &format!("%DEPLOYROOT%\\{}\\", shown(folder)));
            for mention in mentions(&line, &roots) {
                // Only a name with an extension is surely a file, and only a rooted one surely in the share.
                let name = mention.path.rsplit('/').next().unwrap_or_default();
                let file = name
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| (2..=4).contains(&ext.len()) && ext.chars().all(char::is_alphanumeric));
                if mention.rooted
                    && !mention.open
                    && file
                    && inventory.get(&mention.path).is_none()
                    && !is_stock_script(name)
                {
                    findings.push(
                        Finding::warn(
                            "file-missing",
                            place(number + 1),
                            format!("The script names {}, which does not exist", shown(&mention.path)),
                        )
                        .fix("Copy the file there, or correct the script."),
                    );
                }
            }
        }
    }
    Ok(())
}

/// Servers that belong to this share: its own address, this computer, and the one that takes reports.
fn own_servers(catalog: &Catalog) -> Vec<String> {
    let mut own: Vec<String> = catalog
        .addresses
        .iter()
        .filter_map(|a| a.trim_start_matches('\\').split('\\').next())
        .map(str::to_lowercase)
        .collect();
    own.extend(std::env::var("COMPUTERNAME").ok().map(|name| name.to_lowercase()));
    for text in [&catalog.rules, &catalog.bootstrap] {
        for line in super::rules::lines(text)
            .iter()
            .filter(|l| l.key.eq_ignore_ascii_case("EventService"))
        {
            own.extend(texts::servers(&line.value).into_iter().map(|(_, host)| host));
        }
    }
    own
}

#[cfg(test)]
mod tests {
    use super::super::testing::{self, seed, APP, IMAGE};
    use super::*;

    fn quick() -> Options {
        Options {
            skip_rights: true,
            ..Options::default()
        }
    }

    fn ids(root: &Path) -> Vec<(&'static str, String)> {
        let found = examine(root, &quick(), &Watch::default()).unwrap();
        found.findings.into_iter().map(|f| (f.id, f.place)).collect()
    }

    fn good(root: &Path) {
        testing::share(root);
        std::fs::write(root.join("Operating Systems/W11/install.wim"), wim::sample(&[1, 6])).unwrap();
    }

    #[test]
    fn a_complete_share_has_no_findings() {
        let dir = tempfile::tempdir().unwrap();
        good(dir.path());
        assert_eq!(ids(dir.path()), []);
        let error = examine(&dir.path().join("Applications"), &quick(), &Watch::default()).unwrap_err();
        assert!(error.to_string().contains("not a deployment share"));
    }

    #[test]
    fn missing_content_is_found_for_each_kind() {
        let dir = tempfile::tempdir().unwrap();
        good(dir.path());
        std::fs::create_dir_all(dir.path().join("Applications/Empty")).unwrap();
        let apps = format!(
            r#"<applications><application guid="{APP}"><Name>Tool</Name><Source>.\Applications\Tool</Source><CommandLine>setup.exe /s</CommandLine></application>
            <application guid="{{1}}"><Name>Gone</Name><Source>.\Applications\Gone</Source><CommandLine>a.exe</CommandLine></application>
            <application guid="{{2}}"><Name>Empty</Name><Source>.\Applications\Empty</Source><CommandLine>msiexec /i a.msi</CommandLine></application>
            <application guid="{{3}}"><Name>Out</Name><Source>\\old01\x</Source><CommandLine>a.exe</CommandLine></application>
            <application guid="{{4}}"><Name>Store</Name><Source>.\Applications\Store</Source><CommandLine>winget install --id X</CommandLine></application></applications>"#
        );
        let systems = format!(
            r#"<oss><os guid="{IMAGE}"><Name>Index</Name><ImageFile>.\Operating Systems\W11\install.wim</ImageFile><ImageIndex>3</ImageIndex></os><os guid="{{5}}"><Name>Text</Name><ImageFile>.\Operating Systems\T\install.wim</ImageFile></os><os guid="{{6}}"><Name>None</Name><ImageFile>.\Operating Systems\N\install.wim</ImageFile></os></oss>"#
        );
        seed(
            dir.path(),
            &[
                ("Control/Applications.xml", &apps),
                ("Control/OperatingSystems.xml", &systems),
                ("Operating Systems/T/install.wim", "text"),
                (
                    "Control/Packages.xml",
                    r#"<packages><package guid="{7}" enable="False"><Name>KB</Name><Source>.\Packages\KB</Source></package></packages>"#,
                ),
                (
                    "Control/W11/TS.xml",
                    &testing::sequence(
                        r#"<step name="Script" type="BDD_RunPowerShellAction"><defaultVarList><variable name="ScriptName">Lost.ps1</variable></defaultVarList></step><step name="Mine"><action>powershell -File "%SCRIPTROOT%\Custom.ps1"</action></step><step name="Theirs"><action>cmd /c "%DEPLOYROOT%\Applications\Tool\no.cmd"</action></step>"#,
                    ),
                ),
            ],
        );
        assert_eq!(
            ids(dir.path()),
            [
                ("image-damaged", "operating system 'Text'".into()),
                ("image-index", "operating system 'Index'".into()),
                ("image-missing", "operating system 'None'".into()),
                ("script-missing", "task sequence W11, step 'Script'".into()),
                ("source-missing", "application 'Gone'".into()),
                ("source-outside", "application 'Out'".into()),
                ("file-missing", "application 'Empty'".into()),
                ("file-missing", "task sequence W11, step 'Theirs'".into()),
                ("source-empty", "application 'Empty'".into()),
                ("source-missing", "package 'KB'".into()),
            ]
        );
    }

    #[test]
    fn scripts_are_read_for_passwords_servers_files_and_long_paths() {
        let dir = tempfile::tempdir().unwrap();
        good(dir.path());
        let deep = format!("Applications/Tool/{}/{}/file.txt", "d".repeat(110), "e".repeat(110));
        let long = super::super::share_root(dir.path())
            .unwrap()
            .join(deep.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(long.parent().unwrap()).unwrap();
        std::fs::write(&long, "").unwrap();
        seed(
            dir.path(),
            &[
                (
                    "Scripts/Mount.cmd",
                    "@echo off\r\nset PASSWORD=sample-value\r\ncopy \\\\old01\\tools$\\x.exe C:\\\r\ncopy \\\\deploy01.example.com\\Deploy$\\Applications\\Tool\\setup.exe C:\\\r\n",
                ),
                (
                    "Applications/Tool/install.ps1",
                    "# $PSScriptRoot\\comment.msi\nmsiexec /i \"$PSScriptRoot\\tool.msi\"\n& \"$PSScriptRoot\\setup.exe\"\n& \"$PSScriptRoot\\..\\Tool\\setup.exe\"\n",
                ),
            ],
        );
        let found = examine(dir.path(), &quick(), &Watch::default()).unwrap();
        let ids: Vec<_> = found.findings.iter().map(|f| (f.id, f.place.as_str())).collect();
        let folder = format!(r"Applications\Tool\{}", "d".repeat(110));
        assert_eq!(
            ids,
            [
                ("file-missing", r"Applications\Tool\install.ps1, line 2"),
                ("other-server", r"Scripts\Mount.cmd, line 3"),
                ("password-in-text", r"Scripts\Mount.cmd, line 2"),
                ("path-long", folder.as_str()),
            ]
        );
        assert_eq!((found.errors, found.warnings), (0, 4));
        assert!(!serde_json::to_string(&found).unwrap().contains("sample-value"));
    }

    #[test]
    fn the_account_comes_from_the_option_or_the_rules() {
        let catalog = Catalog {
            bootstrap: "[Default]\nUserID=\n".into(),
            ..Catalog::default()
        };
        let mut findings = Vec::new();
        assert!(account(&catalog, &Options::default(), "D:\\Deploy", &mut findings).is_none());
        assert_eq!(
            (findings[0].id, findings[0].severity),
            ("rights-skipped", Severity::Info)
        );
        let other = Options {
            account: "no-such-account-here".into(),
            ..Options::default()
        };
        findings.clear();
        assert!(account(&catalog, &other, "D:\\Deploy", &mut findings).is_none());
        assert!(findings[0].message.contains("no-such-account-here"));
    }
}
