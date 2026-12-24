//! Installers of winget applications kept on the share, so that a PC needs neither winget nor the internet.
//!
//! The version comes from the winget catalog of the share, or from `--version` in the command line. Its
//! manifest comes from the winget repository of Microsoft and names the address and the SHA-256 of each
//! installer; only a file with that hash is kept. `Applications\<name>\winget\cache.json` tells the engine
//! (`WingetCache.ps1`) which file to start with which options.

use std::io::{Read, Write};
use std::path::{Path as FsPath, PathBuf};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::manifest::{self, Options};
use crate::filehash;
use crate::jobs::{Run, Setting};
use crate::model::ApplicationDto;
use crate::share::{guid_key, Share};
use crate::update_catalog::{get_https, resolve};
use crate::{blocking, winget, ApiError, AppState, WINGET_MARKER};

pub(crate) const JOB: &str = "winget-cache";
pub(crate) const SETTINGS: &[Setting] = &[Setting {
    key: "architectures",
    label: "Architectures",
    default: "x64",
    // The engine runs on 64-bit Windows only. There an x86 installer is taken where a package has no other one.
    choices: &["x64", "x64 arm64"],
}];
const FOLDER: &str = "winget";
const INDEX: &str = "cache.json";
const MANIFESTS: &str = "https://raw.githubusercontent.com/microsoft/winget-pkgs/master/manifests";
const MANIFEST_HOSTS: &[&str] = &["raw.githubusercontent.com"];
const MAX_MANIFEST: u64 = 4 << 20;
const MAX_INSTALLER: u64 = 16 << 30;
const MAX_REDIRECTS: usize = 10;
/// Packages one application may need, with those that these need in turn.
const MAX_NEEDS: usize = 20;
const AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) rdt";

/// One installer in the order the engine starts them: what a package needs comes before it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    version: String,
    /// Relative to the folder of `cache.json`, with backslashes.
    file: String,
    /// `exe`, `msi` or `msix`.
    start: String,
    arguments: String,
    sha256: String,
    success: Vec<i64>,
    restart: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cache {
    id: String,
    version: String,
    downloaded: u64,
    /// The command line it was made for: other options need another cache.
    command: String,
    /// By architecture of the PC.
    architectures: std::collections::BTreeMap<String, Vec<Entry>>,
}

/// Where manifests and installers come from. Tests bring their own.
struct Source<'a> {
    manifest: &'a dyn Fn(&str) -> Result<String, String>,
    /// Address, target and expected SHA-256. Returns the size.
    installer: &'a dyn Fn(&str, &mut std::fs::File, &str) -> Result<u64, String>,
}

// ----- what an application asks for -----------------------------------------

fn package(app: &ApplicationDto) -> Option<String> {
    let id = match app.comments.strip_prefix(WINGET_MARKER) {
        Some(id) => id.trim().to_string(),
        None => winget::option(&app.command_line, &["--id"])?,
    };
    (winget::is_command(&app.command_line) && winget::valid_id(&id)).then_some(id)
}

fn options(command: &str) -> Options {
    let value = |names: &[&str]| winget::option(command, names).unwrap_or_default();
    Options {
        user_scope: value(&["--scope"]).eq_ignore_ascii_case("user"),
        custom: value(&["--custom"]),
        replaced: value(&["--override"]),
    }
}

fn manifest_url(id: &str, version: &str) -> Option<String> {
    let safe = winget::valid_id(id) && winget::valid_id(version) && !id.contains("..") && !version.contains("..");
    let first = id.chars().next()?.to_ascii_lowercase();
    safe.then(|| {
        format!(
            "{MANIFESTS}/{first}/{}/{version}/{id}.installer.yaml",
            id.replace('.', "/")
        )
    })
}

/// The installers of a package for one architecture, with what it needs before it.
struct Planned {
    entry: Entry,
    url: String,
}

fn plan(
    share: &FsPath,
    source: &Source,
    (id, version): (&str, &str),
    architecture: &str,
    options: &Options,
    out: &mut Vec<Planned>,
) -> Result<(), String> {
    if out.len() >= MAX_NEEDS {
        return Err(format!("it needs more than {MAX_NEEDS} other packages"));
    }
    let url = manifest_url(id, version).ok_or_else(|| format!("'{id} {version}' is no winget package"))?;
    let text = (source.manifest)(&url)?;
    let parsed = super::yaml::parse(&text).map_err(|e| format!("the manifest of {id} cannot be read: {e}"))?;
    let found = manifest::select(&parsed, id, version, architecture, options).map_err(|e| format!("{id}: {e}"))?;
    let extension = found.start.as_str();
    let name = format!("{id}_{version}_{}.{extension}", found.architecture);
    let entry = Entry {
        id: id.into(),
        version: version.into(),
        file: format!("{}\\{name}", &found.sha256[..16]),
        start: extension.into(),
        arguments: found.arguments,
        sha256: found.sha256,
        success: found.success,
        restart: found.restart,
    };
    let own = Planned { entry, url: found.url };
    // Needed packages come first. One that is planned already is not planned twice, which also ends a circle.
    let at = out.len();
    out.push(own);
    for need in &found.needs {
        if out.iter().any(|p| p.entry.id.eq_ignore_ascii_case(need)) {
            continue;
        }
        let package =
            winget::find(share, need)?.ok_or_else(|| format!("{id} needs {need}, which winget does not list"))?;
        let before = out.len();
        plan(
            share,
            source,
            (&package.id, &package.version),
            architecture,
            &Options::default(),
            out,
        )?;
        let needed: Vec<Planned> = out.drain(before..).collect();
        let own = out
            .iter()
            .skip(at)
            .position(|p| p.entry.id == id)
            .map_or(at, |found| at + found);
        out.splice(own..own, needed);
    }
    Ok(())
}

// ----- downloads --------------------------------------------------------------

fn fetch_manifest(url: &str) -> Result<String, String> {
    let mut response = get_https(url, MANIFEST_HOSTS, Some(AGENT), 120, 60).map_err(|error| {
        if error.contains("404") {
            "the winget repository does not have this version: refresh the winget catalog and try again".into()
        } else {
            error
        }
    })?;
    let mut text = String::new();
    response
        .body_mut()
        .with_config()
        .limit(MAX_MANIFEST)
        .reader()
        .read_to_string(&mut text)
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(text)
}

/// Whether an address leads to a server on the internet. A manifest must not make this server ask others
/// in its own network.
fn is_public(url: &str) -> bool {
    let Ok(uri) = url.parse::<ureq::http::Uri>() else {
        return false;
    };
    let host = uri.host().unwrap_or_default().to_ascii_lowercase();
    let internal = [".local", ".internal", ".lan", ".home", ".corp", ".localhost", ".arpa"];
    // The hash decides whether the file is the right one, so plain http is good enough: winget takes it too.
    matches!(uri.scheme_str(), Some("https" | "http"))
        && !uri.authority().is_some_and(|a| a.as_str().contains('@'))
        && host.contains('.')
        && host
            .rsplit('.')
            .next()
            .is_some_and(|top| top.bytes().any(|b| b.is_ascii_alphabetic()))
        && !internal.iter().any(|end| host.ends_with(end))
}

fn fetch_installer(run: &Run, name: &str, url: &str, out: &mut std::fs::File, sha256: &str) -> Result<u64, String> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !is_public(&current) {
            return Err(format!("refusing unexpected address {current}"));
        }
        let mut response = ureq::get(&current)
            .header("User-Agent", AGENT)
            .config()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(4 * 60 * 60)))
            .timeout_connect(Some(Duration::from_secs(60)))
            .timeout_recv_response(Some(Duration::from_secs(120)))
            .timeout_per_read(Some(Duration::from_secs(120)))
            .build()
            .call()
            .map_err(|e| format!("{current}: {e}"))?;
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        if response.status().is_redirection() {
            let to = header("location").ok_or_else(|| format!("{current}: redirect without an address"))?;
            current = resolve(&current, &to);
            continue;
        }
        let total = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut body = response.body_mut().with_config().limit(MAX_INSTALLER).reader();
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = vec![0u8; 1024 * 1024];
        let mut done = 0u64;
        loop {
            run.check()?;
            let count = body.read(&mut buffer).map_err(|e| format!("{current}: {e}"))?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
            out.write_all(&buffer[..count]).map_err(|e| e.to_string())?;
            done += count as u64;
            run.progress(name, done, total);
        }
        let found = rdt_agent::util::hex(hash.finish().as_ref());
        if found != sha256 {
            return Err(format!(
                "{url} is not the file of the manifest (SHA-256 {found}): the maker may have replaced it. Try again after the next catalog refresh"
            ));
        }
        return Ok(done);
    }
    Err(format!("{url}: too many redirects"))
}

// ----- the job ------------------------------------------------------------------

fn load(folder: &FsPath) -> Option<Cache> {
    serde_json::from_slice(&std::fs::read(folder.join(INDEX)).ok()?).ok()
}

fn native(relative: &str) -> PathBuf {
    relative.split('\\').collect()
}

fn complete(folder: &FsPath, cache: &Cache) -> bool {
    cache.architectures.values().flatten().all(|entry| {
        let file = folder.join(native(&entry.file));
        filehash::current(&file).is_some_and(|record| record.sha256 == entry.sha256)
    })
}

fn failed(what: &FsPath) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", what.display())
}

/// Bring the cache of one application to its version. Returns what happened, and the version when it is new.
fn update(
    share: &Share,
    app: &ApplicationDto,
    architectures: &[&str],
    source: &Source,
    log: &dyn Fn(&str),
) -> Result<(String, bool), String> {
    let id = package(app).ok_or("its command line does not install a winget package")?;
    let listed = winget::find(share.root(), &id)?.ok_or("the winget catalog no longer lists it")?;
    let pinned = winget::option(&app.command_line, &["--version", "-v"]);
    let version = pinned.unwrap_or(listed.version);
    let own = super::pins::folder(share, app).ok_or("its folder on the share is missing")?;
    let folder = own.join(FOLDER);
    let before = load(&folder);
    let current = before.as_ref().is_some_and(|cache| {
        cache.version == version
            && cache.command == app.command_line
            && cache.architectures.keys().map(String::as_str).eq(sorted(architectures))
            && complete(&folder, cache)
    });
    if current {
        return Ok((format!("{version} is current"), false));
    }
    let mut cache = Cache {
        id: listed.id.clone(),
        version: version.clone(),
        downloaded: rdt_agent::util::now(),
        command: app.command_line.clone(),
        architectures: Default::default(),
    };
    let mut wanted: Vec<Planned> = Vec::new();
    let options = options(&app.command_line);
    for architecture in architectures {
        let mut found = Vec::new();
        plan(
            share.root(),
            source,
            (&listed.id, &version),
            architecture,
            &options,
            &mut found,
        )?;
        let entries = found.iter().map(|p| p.entry.clone()).collect();
        cache.architectures.insert(architecture.to_string(), entries);
        for planned in found {
            if !wanted.iter().any(|p| p.entry.file == planned.entry.file) {
                wanted.push(planned);
            }
        }
    }
    let mut bytes = 0;
    for planned in &wanted {
        let file = folder.join(native(&planned.entry.file));
        if filehash::current(&file).is_some_and(|record| record.sha256 == planned.entry.sha256) {
            continue;
        }
        log(&format!("{}: {}", app.name, planned.url));
        let parent = file.parent().expect("a file in a folder");
        std::fs::create_dir_all(parent).map_err(failed(parent))?;
        let mut temp = tempfile::Builder::new()
            .prefix(".rdt-copy-")
            .tempfile_in(parent)
            .map_err(failed(parent))?;
        let size = (source.installer)(&planned.url, temp.as_file_mut(), &planned.entry.sha256)?;
        #[cfg(unix)]
        {
            // The temporary file is for its owner only. PCs read the share with another account.
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o644);
            temp.as_file().set_permissions(mode).map_err(failed(&file))?;
        }
        temp.as_file().sync_all().map_err(failed(&file))?;
        temp.persist(&file)
            .map_err(|e| format!("{}: {}", file.display(), e.error))?;
        let mut record = filehash::Record {
            sha256: planned.entry.sha256.clone(),
            size,
            modified: 0,
        };
        filehash::stamp(&file, &mut record).map_err(failed(&file))?;
        filehash::save(&file, &record).map_err(failed(&file))?;
        bytes += size;
    }
    let _lock = rdt_share::mutation::ShareLock::acquire_within(share.root(), rdt_share::mutation::BUSY_TIMEOUT)
        .map_err(|e| e.to_string())?;
    // The downloads can take hours. What an admin set meanwhile counts, not what this run began with.
    let now = share.applications().map_err(|e| e.to_string())?;
    let now = now.iter().find(|a| guid_key(&a.guid) == guid_key(&app.guid));
    let kept = now.filter(|a| !a.winget_cache.is_empty());
    if !kept.is_some_and(|a| a.command_line == app.command_line) {
        if kept.is_none() && !folder.join(INDEX).exists() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        let text = "somebody changed it during the download: it stays as it is set now, and the next run follows that";
        return Ok((text.into(), false));
    }
    // From here on PCs use the new version.
    let index = folder.join(INDEX);
    let text = serde_json::to_vec_pretty(&cache).map_err(|e| e.to_string())?;
    crate::share::write_atomic(&index, &text).map_err(failed(&index))?;
    if app.version != version {
        share
            .set_application_versions(&[(app.guid.clone(), version.clone())])
            .map_err(|e| e.to_string())?;
    }
    // A PC may be installing the version before this one. Older ones go.
    prune(&folder, [Some(&cache), before.as_ref()].into_iter().flatten());
    Ok((
        format!("{version} downloaded, {}", rdt_agent::site::prepare::size_text(bytes)),
        true,
    ))
}

fn sorted<'a>(architectures: &[&'a str]) -> impl Iterator<Item = &'a str> {
    let mut list = architectures.to_vec();
    list.sort_unstable();
    list.into_iter()
}

fn prune<'a>(folder: &FsPath, keep: impl Iterator<Item = &'a Cache>) {
    let keep: Vec<String> = keep
        .flat_map(|cache| cache.architectures.values().flatten())
        .filter_map(|entry| entry.file.split('\\').next().map(str::to_string))
        .collect();
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let own = name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit());
        if own && !keep.contains(&name) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

pub(crate) fn run(run: &Run) -> Result<String, String> {
    let share = run.state.share.clone();
    let wanted: Vec<String> = run.items.iter().map(|guid| guid_key(guid)).collect();
    let apps: Vec<ApplicationDto> = share
        .applications()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|app| !app.winget_cache.is_empty() && (wanted.is_empty() || wanted.contains(&guid_key(&app.guid))))
        .collect();
    if apps.is_empty() {
        return Ok("No winget application is kept on the share: choose Keep on share on the page Applications".into());
    }
    let setting = run.state.jobs.setting(share.root(), JOB, "architectures");
    let architectures: Vec<&str> = setting.split(' ').collect();
    let (mut new, mut current, mut failures) = (0, 0, 0);
    for app in &apps {
        run.check()?;
        run.progress(&app.name, 0, 0);
        let source = Source {
            manifest: &fetch_manifest,
            installer: &|url, out, sha256| fetch_installer(run, &app.name, url, out, sha256),
        };
        let own = || update(&share, app, &architectures, &source, &|line| run.log(line));
        match crate::undo::recording(&run.state, "job winget-cache", own) {
            Ok((text, changed)) => {
                *(if changed { &mut new } else { &mut current }) += 1;
                run.log(&format!("{}: {text}", app.name));
                run.result(&app.name, true, &text);
            }
            Err(error) => {
                run.check()?;
                failures += 1;
                run.log(&format!("{}: {error}", app.name));
                run.result(&app.name, false, &error);
            }
        }
    }
    let text = format!("{new} downloaded, {current} current, {failures} failed");
    if failures > 0 {
        Err(text)
    } else {
        Ok(text)
    }
}

/// Fetch the new version of the applications among `apps` that are kept on the share. Best effort: the page
/// shows which cache is behind, and the job can be started again.
pub(crate) fn follow(state: &AppState, apps: &[ApplicationDto]) {
    let guids: Vec<String> = apps
        .iter()
        .filter(|app| !app.winget_cache.is_empty())
        .map(|app| app.guid.clone())
        .collect();
    if !guids.is_empty() {
        if let Err(error) = super::start(state, JOB, guids) {
            eprintln!("WARN winget installers: {}", error.message);
        }
    }
}

/// The kept installers of an application, by its folder.
pub(super) fn files(own: &FsPath) -> Vec<PathBuf> {
    let folder = own.join(FOLDER);
    let cache = load(&folder);
    let entries = cache.iter().flat_map(|cache| cache.architectures.values().flatten());
    entries.map(|entry| folder.join(native(&entry.file))).collect()
}

// ----- the page -------------------------------------------------------------------

/// What is kept for each application that asks for it.
pub(super) async fn list(State(state): State<AppState>) -> Result<Json<Vec<Value>>, ApiError> {
    let share = state.share.clone();
    blocking(move || {
        let describe = |app: ApplicationDto| {
            let folder = super::pins::folder(&share, &app).map(|folder| folder.join(FOLDER));
            let cache = folder.as_deref().and_then(load);
            let there = folder
                .as_deref()
                .zip(cache.as_ref())
                .is_some_and(|(f, c)| complete(f, c));
            json!({
                "guid": app.guid,
                "mode": app.winget_cache,
                "version": cache.as_ref().map(|c| &c.version),
                "downloaded": cache.as_ref().map(|c| c.downloaded),
                "architectures": cache.as_ref().map(|c| c.architectures.keys().collect::<Vec<_>>()),
                "complete": there,
                // Another command line or a pinned version: the kept files belong to the old one.
                "current": there && cache.is_some_and(|c| c.command == app.command_line && c.version == app.version),
            })
        };
        let apps = share
            .applications()?
            .into_iter()
            .filter(|app| !app.winget_cache.is_empty());
        Ok(Json(apps.map(describe).collect()))
    })
    .await
}

#[derive(Deserialize)]
pub(super) struct Change {
    guids: Vec<String>,
    /// `prefer`: from the share, and from the internet when a file is missing there. `only`: never from the
    /// internet. `off`: as winget does it, and the kept files go.
    mode: String,
}

pub(super) async fn change(State(state): State<AppState>, Json(input): Json<Change>) -> Result<Json<Value>, ApiError> {
    let mode = match input.mode.as_str() {
        mode @ ("prefer" | "only") => mode.to_string(),
        "off" => String::new(),
        other => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("'{other}' is no choice: use prefer, only or off"),
            ))
        }
    };
    let lock = state.writable().await?;
    blocking(move || {
        let guids = super::known(&state, &input.guids)?;
        let apps: Vec<ApplicationDto> = state
            .share
            .applications()?
            .into_iter()
            .filter(|app| guids.contains(&app.guid))
            .collect();
        if let Some(app) = apps.iter().find(|app| !mode.is_empty() && package(app).is_none()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("{} is not installed by winget", app.name),
            ));
        }
        state.share.set_winget_cache(&guids, &mode)?;
        if !mode.is_empty() {
            // The job takes the lock itself when it publishes.
            drop(lock);
            return Ok(Json(super::start(&state, JOB, guids)?));
        }
        let _lock = lock;
        let mut kept = Vec::new();
        for app in &apps {
            let Some(folder) = super::pins::folder(&state.share, app).map(|folder| folder.join(FOLDER)) else {
                continue;
            };
            if folder.join(INDEX).is_file() && std::fs::remove_dir_all(&folder).is_err() {
                kept.push(app.name.clone());
            }
        }
        Ok(Json(json!({ "inUse": kept })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn addresses_are_built_from_checked_names_only() {
        assert_eq!(
            manifest_url("Microsoft.VCRedist.2015+.x64", "14.0").unwrap(),
            format!("{MANIFESTS}/m/Microsoft/VCRedist/2015+/x64/14.0/Microsoft.VCRedist.2015+.x64.installer.yaml")
        );
        for (id, version) in [
            ("A/..", "1"),
            ("A..B", "1"),
            ("A.B", ".."),
            ("A.B", "1/2"),
            ("A.B", "1?x"),
            ("", "1"),
        ] {
            assert!(manifest_url(id, version).is_none(), "{id} {version}");
        }
        assert!(is_public("https://example.com/setup.exe") && is_public("http://download.example.com/x"));
        for bad in [
            "https://localhost/x",
            "https://10.20.0.5/x",
            "https://[::1]/x",
            "https://server/x",
            "https://db.corp/x",
            "https://user@example.com/x",
            "ftp://example.com/x",
            "file:///etc/passwd",
        ] {
            assert!(!is_public(bad), "{bad}");
        }
    }

    #[test]
    fn options_of_the_command_line_are_kept() {
        let command = "winget install --id A.B --scope=user --custom \"/L=1 /X\" -v 2.0";
        assert_eq!(
            options(command),
            Options {
                user_scope: true,
                custom: "/L=1 /X".into(),
                replaced: String::new()
            }
        );
        assert_eq!(winget::option(command, &["--version", "-v"]).as_deref(), Some("2.0"));
    }

    fn sha(bytes: &[u8]) -> String {
        rdt_agent::util::sha256(bytes)
    }

    /// A share with the package A.B, which needs C.D, and an index with both.
    fn share() -> (tempfile::TempDir, Share) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("Control/Winget")).unwrap();
        std::fs::create_dir_all(root.join("Applications/Tool")).unwrap();
        std::fs::write(
            root.join("Control/Applications.xml"),
            "<applications><application guid=\"{1}\"><Name>Tool</Name><ShortName>Tool</ShortName><Version>1.0</Version><Source>.\\Applications\\Tool</Source><CommandLine>winget install --id A.B --exact</CommandLine><Comments>winget:A.B</Comments><WingetCache>prefer</WingetCache></application></applications>",
        )
        .unwrap();
        list_versions(root, "2.0");
        let share = Share::new(root).unwrap();
        (dir, share)
    }

    fn list_versions(root: &FsPath, version: &str) {
        let path = root.join("Control/Winget/index.db");
        let _ = std::fs::remove_file(&path);
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE packages (id TEXT, name TEXT, moniker TEXT, latest_version TEXT);
             INSERT INTO packages VALUES ('A.B','Tool','','{version}'), ('C.D','Runtime','','7');"
        ))
        .unwrap();
    }

    fn manifest(url: &str) -> Result<String, String> {
        let (id, needs) = if url.contains("/a/A/B/") {
            (
                "A.B",
                "Dependencies:\n  PackageDependencies:\n  - PackageIdentifier: C.D\n",
            )
        } else {
            (
                "C.D",
                "Dependencies:\n  PackageDependencies:\n  - PackageIdentifier: A.B\n",
            )
        };
        let version = url.rsplit('/').nth(1).unwrap();
        let address = format!("https://example.com/{id}/{version}.exe");
        Ok(format!(
            "PackageIdentifier: {id}\nPackageVersion: {version}\nInstallerType: nullsoft\n{needs}Installers:\n- Architecture: x64\n  InstallerUrl: {address}\n  InstallerSha256: {}\n",
            sha(address.as_bytes())
        ))
    }

    #[test]
    fn a_new_version_replaces_the_cache_and_the_one_before_stays() {
        let (dir, share) = share();
        let asked = RefCell::new(Vec::new());
        let source = Source {
            manifest: &manifest,
            installer: &|url, out, _| {
                asked.borrow_mut().push(url.to_string());
                out.write_all(url.as_bytes()).map_err(|e| e.to_string())?;
                Ok(url.len() as u64)
            },
        };
        let go = || update(&share, &share.applications().unwrap()[0], &["x64"], &source, &|_| {}).unwrap();
        assert!(go().1);
        let folder = dir.path().join("Applications/Tool/winget");
        let cache = load(&folder).unwrap();
        let ids: Vec<_> = cache.architectures["x64"].iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["C.D", "A.B"], "what it needs comes first, and a circle ends");
        assert_eq!(cache.architectures["x64"][1].arguments, "/S");
        assert!(complete(&folder, &cache));
        assert_eq!(share.applications().unwrap()[0].version, "2.0");
        assert!(!go().1, "nothing new");
        assert_eq!(asked.borrow().len(), 2);

        for version in ["3.0", "4.0"] {
            list_versions(dir.path(), version);
            assert!(go().1);
        }
        let folders = std::fs::read_dir(&folder)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_dir())
            .count();
        assert_eq!(folders, 3, "the needed package, 4.0 and 3.0; 2.0 is gone");
        // An admin pins a version while the next one is on its way.
        list_versions(dir.path(), "5.0");
        let app = share.applications().unwrap().remove(0);
        let pinned = format!("{} --version 4.0", app.command_line);
        let slow = Source {
            manifest: &manifest,
            installer: &|url, out, _| {
                let input =
                    json!({ "name": "Tool", "commandLine": pinned, "comments": app.comments, "version": "4.0" });
                let input = serde_json::from_value(input).unwrap();
                share.update_application(&app.guid, &input).unwrap();
                out.write_all(url.as_bytes()).map_err(|e| e.to_string())?;
                Ok(url.len() as u64)
            },
        };
        let (text, changed) = update(&share, &app, &["x64"], &slow, &|_| {}).unwrap();
        assert!(!changed && text.contains("somebody changed it"), "{text}");
        let now = share.applications().unwrap().remove(0);
        assert_eq!((now.command_line, now.version), (pinned.clone(), "4.0".to_string()));
        assert_eq!(load(&folder).unwrap().version, "4.0");
        share
            .update_application(&app.guid, &serde_json::from_value(json!({ "name": "Tool", "commandLine": app.command_line, "comments": app.comments, "version": "4.0" })).unwrap())
            .unwrap();
        list_versions(dir.path(), "4.0");

        let kept = folder.join(native(&load(&folder).unwrap().architectures["x64"][1].file));
        std::fs::write(&kept, b"damaged").unwrap();
        assert!(go().1, "a changed file is fetched again");
    }

    #[test]
    fn a_failed_download_leaves_the_cache_as_it_was() {
        let (dir, share) = share();
        let source = Source {
            manifest: &manifest,
            installer: &|_, out, _| {
                out.write_all(b"half").unwrap();
                Err("cut".into())
            },
        };
        let app = share.applications().unwrap().remove(0);
        assert_eq!(update(&share, &app, &["x64"], &source, &|_| {}).unwrap_err(), "cut");
        let folder = dir.path().join("Applications/Tool/winget");
        assert!(load(&folder).is_none());
        assert_eq!(share.applications().unwrap()[0].version, "1.0");
        let left = std::fs::read_dir(&folder)
            .unwrap()
            .flatten()
            .flat_map(|e| std::fs::read_dir(e.path()).unwrap());
        assert_eq!(left.count(), 0, "no rest of the download");
    }
}
