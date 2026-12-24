//! Import an operating system image from a Windows ISO.
//!
//! Every Windows setup ISO (Windows 7 to 11, Server 2008 R2 to 2025) carries
//! its editions in `sources\install.wim` or `sources\install.esd`. The import
//! copies that one file into `Operating Systems\<folder>` with 7-Zip, which
//! reads ISO/UDF without mounting or elevation, and lists the editions from
//! the image's own XML. Registering an edition stays the job of
//! `Share::add_operating_system`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct Imports(Arc<Mutex<Registry>>);

#[derive(Default)]
struct Registry {
    /// Running jobs: the cancel flag and the destination reserved, case-folded.
    active: HashMap<Uuid, (Arc<AtomicBool>, Option<String>)>,
    /// Every ID this process accepted: a late cancel never reaches a newer job.
    // shortcut: grows by 16 bytes per import until restart, fine for manual imports.
    used: HashSet<Uuid>,
}

pub(crate) struct Import {
    registry: Imports,
    id: Uuid,
    cancelled: Arc<AtomicBool>,
}

impl Imports {
    pub fn start(&self, id: Uuid) -> Option<Import> {
        let cancelled = Arc::default();
        let mut jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !jobs.used.insert(id) {
            return None;
        }
        jobs.active.insert(id, (Arc::clone(&cancelled), None));
        Some(Import {
            registry: self.clone(),
            id,
            cancelled,
        })
    }

    pub fn cancel(&self, id: Uuid) -> bool {
        let mut jobs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some((flag, _)) = jobs.active.get(&id) else {
            // Cancelled before its POST arrived (a slow proxy): that import must never start.
            jobs.used.insert(id);
            return false;
        };
        flag.store(true, Ordering::Release);
        true
    }
}

impl Import {
    pub fn reopen(self, dest: &Path) -> Result<(PathBuf, Vec<WimImage>), String> {
        self.reserve(dest)?;
        check_plain(dest)?;
        if dest.join(IMPORTING).try_exists().map_err(|e| e.to_string())? {
            return Err("this folder contains an unfinished legacy import".into());
        }
        let file = image_in(dest)?;
        let images = wim_images(&file)?;
        let stop = || self.cancelled.load(Ordering::Acquire);
        // The image was there before: without a record it is as good as it was.
        if let Err(error) = crate::filehash::ensure(&file, &stop, || Ok(())) {
            eprintln!("WARN no hash recorded: {error}");
        }
        self.commit(|| Ok(()))?;
        Ok((file, images))
    }

    pub fn extract(self, iso: &Path, dest: &Path) -> Result<(PathBuf, Vec<WimImage>), String> {
        self.reserve(dest)?;
        check_plain(dest)?;
        let parent = dest.parent().ok_or("missing parent")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        if dest.try_exists().map_err(|e| e.to_string())? {
            return Err(format!(
                "the folder '{}' already exists. Choose a new folder or reopen the existing image.",
                dest.display()
            ));
        }
        let stage = tempfile::Builder::new()
            .prefix(rdt_share::media::IMPORT_PREFIX)
            .tempdir_in(parent)
            .map_err(|e| e.to_string())?;
        let extracted = run_7z(iso, stage.path(), &self.cancelled);
        make_tree_writable(stage.path());
        extracted?;
        let file = image_in(stage.path())?;
        let images = wim_images(&file)?;
        let stop = || self.cancelled.load(Ordering::Acquire);
        crate::filehash::ensure(&file, &stop, || Ok(())).map_err(|e| match stop() {
            true => "Import cancelled".to_string(),
            false => e,
        })?;
        let published = dest.join(file.file_name().ok_or("invalid image name")?);
        self.commit(|| {
            check_plain(dest)?;
            if dest.exists() {
                return Err("Another import already created this folder".into());
            }
            fs::rename(stage.path(), dest).map_err(|e| e.to_string())
        })?;
        let _ = stage.keep();
        Ok((published, images))
    }

    /// One job per destination: a second one would copy the whole image only to lose at publication.
    fn reserve(&self, dest: &Path) -> Result<(), String> {
        let key = dest.to_string_lossy().to_lowercase();
        let mut jobs = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        if jobs
            .active
            .values()
            .any(|(_, taken)| taken.as_deref() == Some(key.as_str()))
        {
            return Err(format!("an import into '{}' is still running", dest.display()));
        }
        if let Some(job) = jobs.active.get_mut(&self.id) {
            job.1 = Some(key);
        }
        Ok(())
    }

    fn commit(&self, publish: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let mut jobs = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::Acquire) {
            return Err("Import cancelled".into());
        }
        publish()?;
        jobs.active.remove(&self.id);
        Ok(())
    }
}

impl Drop for Import {
    fn drop(&mut self) {
        // IDs are never reused, so the entry is this job's own.
        let mut jobs = self.registry.0.lock().unwrap_or_else(|e| e.into_inner());
        jobs.active.remove(&self.id);
    }
}

use serde::Serialize;

pub const OS_FOLDER: &str = "Operating Systems";
/// The folder beside an image in which its next version is staged.
pub(crate) const STAGED_IMAGE: &str = ".rdt-wim-";
/// The image XML of a real ISO is a few hundred kilobytes.
const MAX_XML: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Iso {
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WimImage {
    pub index: u32,
    pub name: String,
    pub description: String,
    /// `x64`, `x86`, `arm64`, or empty when the image does not say.
    pub platform: String,
    /// `10.0.26100`, or empty.
    pub version: String,
    /// The update revision of that build (`SPBUILD`, 9457 in 26300.9457), 0 when the image does not say.
    pub revision: u32,
    /// `Client`, `Server`, etc. from `<INSTALLATIONTYPE>`, or empty.
    pub installation_type: String,
}

fn check_plain(dest: &Path) -> Result<(), String> {
    if let (Some(name), Some(parent)) = (dest.file_name(), dest.parent()) {
        if let (Some(folder), Some(root)) = (parent.file_name(), parent.parent()) {
            let rel = Path::new(folder).join(name);
            rdt_share::mutation::ensure_plain(root, &rel).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn make_tree_writable(dir: &Path) {
    #[cfg(windows)]
    {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(folder) = stack.pop() {
            let Ok(entries) = fs::read_dir(&folder) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if rdt_share::mutation::is_link(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else {
                    let _ = rdt_share::share::make_writable(&path);
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = dir;
}

/// Where the server looks for ISO files: `RDT_ISO_DIR`, else `<share>\ISO`.
pub fn iso_dir(share_root: &Path) -> PathBuf {
    crate::config::path("RDT_ISO_DIR").unwrap_or_else(|| share_root.join("ISO"))
}

pub fn list_isos(dir: &Path) -> Vec<Iso> {
    let mut isos: Vec<Iso> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("iso")))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file().then(|| Iso {
                name: e.file_name().to_string_lossy().into_owned(),
                size: meta.len(),
            })
        })
        .collect();
    isos.sort_by_key(|i| i.name.to_ascii_lowercase());
    isos
}

/// Older RDT versions extracted in place and marked the folder with this file until the
/// copy finished; a killed import left it beside a partial image, so it still means "not complete".
pub const IMPORTING: &str = ".rdt-importing";

/// Remove what an import or an image update left in the share when it was cut off.
pub(crate) fn clear_leftovers(share: &crate::share::Share) {
    clear_older(share, std::time::SystemTime::now() - rdt_share::leftovers::IDLE);
}

fn clear_older(share: &crate::share::Share, before: std::time::SystemTime) {
    use rdt_share::leftovers::{is_temporary, sweep};
    let mut gone = Vec::new();
    if let Ok(systems) = share.resolve(OS_FOLDER) {
        let ours = |name: &str| is_temporary(name, rdt_share::media::IMPORT_PREFIX);
        gone.extend(sweep(&systems, ours, before));
    }
    // An update stages the new image beside the old one.
    let images = share.operating_systems().unwrap_or_default();
    let images = images.iter().filter_map(|os| share.resolve(&os.image_file).ok());
    let folders: HashSet<PathBuf> = images.filter_map(|image| Some(image.parent()?.to_path_buf())).collect();
    for folder in folders {
        gone.extend(sweep(&folder, |name| is_temporary(name, STAGED_IMAGE), before));
    }
    for path in gone {
        println!("removed {}, left by work that was cut off", path.display());
    }
}

fn image_in(dir: &Path) -> Result<PathBuf, String> {
    let found = |wanted: &str| {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(wanted)))
    };
    if found("install.swm").is_some() {
        return Err("this ISO holds a split image (install.swm); join it to install.wim first".to_string());
    }
    found("install.wim")
        .or_else(|| found("install.esd"))
        .ok_or_else(|| "no sources\\install.wim or install.esd in this ISO: not a Windows setup ISO".to_string())
}

fn run_7z(iso: &Path, dest: &Path, cancelled: &AtomicBool) -> Result<(), String> {
    let configured = crate::config::var("RDT_7Z").filter(|v| !v.is_empty());
    let candidates =
        configured
            .iter()
            .map(String::as_str)
            .chain(["7z", "7zz", "7za", r"C:\Program Files\7-Zip\7z.exe"]);
    for program in candidates {
        // -ssc-: match "sources" in any case, also on Linux.
        if cancelled.load(Ordering::Acquire) {
            return Err("Import cancelled".into());
        }
        // Check for a split image before spending time extracting multi-GB install.swm.
        let listing = Command::new(program)
            .args(["l", "-ba", "-ssc-"])
            .arg(iso)
            .args(["sources/install.swm"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        match listing {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{program}: {e}")),
            Ok(out) if out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty() => {
                return Err("this ISO holds a split image (install.swm); join it to install.wim first".to_string());
            }
            Ok(_) => {}
        }
        let child = Command::new(program)
            .args(["e", "-y", "-ssc-", "-bd"])
            .arg(format!("-o{}", dest.display()))
            .arg(iso)
            .args(["sources/install.wim", "sources/install.esd"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        match child {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{program}: {e}")),
            Ok(child) => return wait_for_copy(child, cancelled),
        }
    }
    Err("7-Zip is needed to read ISO files: install it (7z on the PATH) or set RDT_7Z".to_string())
}

fn wait_for_copy(mut child: std::process::Child, cancelled: &AtomicBool) -> Result<(), String> {
    let mut pipe = child.stderr.take().expect("piped stderr");
    let errors = std::thread::spawn(move || {
        let mut buf = vec![];
        let _ = (&mut pipe).take(8192).read_to_end(&mut buf);
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        buf
    });
    let status = loop {
        if cancelled.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = errors.join();
            return Err("Import cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    };
    let detail = errors.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "7-Zip could not read the ISO: {}",
            String::from_utf8_lossy(&detail).trim()
        ))
    }
}

/// The editions of a WIM or ESD file, from the XML its header points to.
pub fn wim_images(path: &Path) -> Result<Vec<WimImage>, String> {
    let bad = |what: &str| format!("{}: {what}", path.display());
    let mut file = fs::File::open(path).map_err(|e| bad(&e.to_string()))?;
    let mut header = [0u8; 96];
    file.read_exact(&mut header).map_err(|_| bad("not a WIM file"))?;
    if &header[..8] != b"MSWIM\0\0\0" {
        return Err(bad("not a WIM file"));
    }
    // XML resource header at 72: 7 bytes size + 1 byte flags, then the 8-byte offset.
    let u64_at = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap());
    let (size, offset) = (u64_at(72) & 0x00FF_FFFF_FFFF_FFFF, u64_at(80));
    if !(2..=MAX_XML).contains(&size) {
        return Err(bad("unexpected image description size"));
    }
    let mut raw = vec![0u8; size as usize];
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(&mut raw))
        .map_err(|_| bad("the image description is cut off"))?;
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let text = String::from_utf16_lossy(&units);
    let doc = crate::xml::parse(text.trim_start_matches('\u{feff}')).map_err(|e| bad(&e))?;
    let mut images = Vec::new();
    for image in doc.children_named("IMAGE") {
        let index: u32 = image.attr("INDEX").and_then(|i| i.parse().ok()).unwrap_or(0);
        if index == 0 {
            return Err(bad("image entry has missing or zero INDEX"));
        }
        let windows = image.child("WINDOWS");
        let version = windows.and_then(|w| w.child("VERSION"));
        let part = |name: &str| version.map(|v| v.child_text(name)).unwrap_or_default();
        let display = image.child_text("DISPLAYNAME");
        images.push(WimImage {
            index,
            name: if display.is_empty() {
                image.child_text("NAME")
            } else {
                display
            },
            description: image.child_text("DESCRIPTION"),
            platform: match windows.map(|w| w.child_text("ARCH")).unwrap_or_default().as_str() {
                "0" => "x86",
                "9" => "x64",
                "12" => "arm64",
                _ => "",
            }
            .to_string(),
            version: match (part("MAJOR"), part("MINOR"), part("BUILD")) {
                (major, _, _) if major.is_empty() => String::new(),
                (major, minor, build) => format!("{major}.{minor}.{build}"),
            },
            revision: part("SPBUILD").parse().unwrap_or(0),
            installation_type: windows.map(|w| w.child_text("INSTALLATIONTYPE")).unwrap_or_default(),
        });
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_import_removes_only_its_own_output_and_never_reuses_its_id() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Imports::default();
        let id = Uuid::new_v4();
        let job = jobs.start(id).unwrap();
        assert!(jobs.start(id).is_none());
        assert!(jobs.cancel(id));
        let dest = dir.path().join("new");
        let iso = dir.path().join("source.iso");
        assert_eq!(job.extract(&iso, &dest).unwrap_err(), "Import cancelled");
        assert!(!dest.exists());
        assert!(!jobs.cancel(id));
        assert!(jobs.start(id).is_none(), "a retired ID stays retired");
        let early = Uuid::new_v4();
        assert!(!jobs.cancel(early), "nothing to cancel yet");
        assert!(
            jobs.start(early).is_none(),
            "an import cancelled before its request arrived never starts"
        );
        let id = Uuid::new_v4();
        let job = jobs.start(id).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("keep"), "existing").unwrap();
        jobs.cancel(id);
        assert!(job.extract(&iso, &dest).is_err());
        assert_eq!(fs::read_to_string(dest.join("keep")).unwrap(), "existing");
    }

    #[test]
    fn one_import_per_destination_until_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let jobs = Imports::default();
        let first = jobs.start(Uuid::new_v4()).unwrap();
        first.reserve(&dir.path().join("W11")).unwrap();
        let second = jobs.start(Uuid::new_v4()).unwrap();
        let busy = second
            .extract(&dir.path().join("source.iso"), &dir.path().join("w11"))
            .unwrap_err();
        assert!(busy.contains("still running"), "{busy}");
        drop(first);
        let third = jobs.start(Uuid::new_v4()).unwrap();
        third.reserve(&dir.path().join("W11")).unwrap();
    }

    fn wim_with(xml: &str) -> Vec<u8> {
        let mut body: Vec<u8> = vec![0xFF, 0xFE];
        body.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        let mut wim = vec![0u8; 208];
        wim[..8].copy_from_slice(b"MSWIM\0\0\0");
        wim[72..80].copy_from_slice(&(body.len() as u64 | 0x02 << 56).to_le_bytes());
        wim[80..88].copy_from_slice(&208u64.to_le_bytes());
        wim.extend(body);
        wim
    }

    #[test]
    fn reads_editions_from_the_wim_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("install.wim");
        fs::write(
            &path,
            wim_with(
                "<WIM><IMAGE INDEX=\"1\"><NAME>Windows 11 Pro</NAME><WINDOWS><ARCH>9</ARCH>\
                 <VERSION><MAJOR>10</MAJOR><MINOR>0</MINOR><BUILD>26200</BUILD><SPBUILD>6584</SPBUILD></VERSION></WINDOWS></IMAGE>\
                 <IMAGE INDEX=\"2\"><NAME>n</NAME><DISPLAYNAME>Windows 7 Starter</DISPLAYNAME>\
                 <WINDOWS><ARCH>0</ARCH></WINDOWS></IMAGE></WIM>",
            ),
        )
        .unwrap();
        assert!(Imports::default()
            .start(Uuid::new_v4())
            .unwrap()
            .extract(&dir.path().join("different.iso"), dir.path())
            .unwrap_err()
            .contains("already exists"));
        let (actual, images) = Imports::default()
            .start(Uuid::new_v4())
            .unwrap()
            .reopen(dir.path())
            .unwrap();
        assert_eq!(actual, path);
        assert_eq!(images.len(), 2);
        assert_eq!(
            (
                images[0].index,
                images[0].name.as_str(),
                images[0].platform.as_str(),
                images[0].version.as_str()
            ),
            (1, "Windows 11 Pro", "x64", "10.0.26200")
        );
        assert_eq!(
            (images[0].revision, images[1].revision),
            (6584, 0),
            "the update revision, 0 when missing"
        );
        assert_eq!(
            (
                images[1].name.as_str(),
                images[1].platform.as_str(),
                images[1].version.as_str()
            ),
            ("Windows 7 Starter", "x86", ""),
            "the display name wins; a missing version stays empty"
        );

        fs::write(
            &path,
            b"not a wim at all, but long enough to fill the ninety-six byte header we read first, yes",
        )
        .unwrap();
        assert!(wim_images(&path).unwrap_err().contains("not a WIM file"));
    }

    #[test]
    fn what_was_cut_off_goes_and_a_kept_rollback_stays() {
        let dir = tempfile::tempdir().unwrap();
        let systems = dir.path().join(OS_FOLDER);
        fs::create_dir_all(dir.path().join("Control")).unwrap();
        fs::write(
            dir.path().join("Control/OperatingSystems.xml"),
            r#"<oss><os guid="{1}"><Name>W</Name><ImageFile>.\Operating Systems\W\sources\install.wim</ImageFile></os></oss>"#,
        )
        .unwrap();
        let folders = [
            ".rdt-import-a1B2c3",
            "W/sources/.rdt-wim-a1B2c3",
            "W/sources/.rdt-rollback-a1B2c3",
        ];
        for folder in folders {
            fs::create_dir_all(systems.join(folder)).unwrap();
            fs::write(systems.join(folder).join("install.wim"), "half").unwrap();
        }
        let share = crate::share::Share::new(dir.path()).unwrap();
        let there = || folders.map(|folder| systems.join(folder).exists());
        clear_leftovers(&share);
        assert_eq!(there(), [true; 3], "somebody may still be at it");
        clear_older(
            &share,
            std::time::SystemTime::now() + std::time::Duration::from_secs(60),
        );
        assert_eq!(there(), [false, false, true]);
    }

    #[test]
    fn a_reopened_image_gets_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("install.wim");
        let xml = "<WIM><IMAGE INDEX=\"1\"><NAME>Windows 11 Pro</NAME></IMAGE></WIM>";
        fs::write(&path, wim_with(xml)).unwrap();
        let job = Imports::default().start(Uuid::new_v4()).unwrap();
        job.reopen(dir.path()).unwrap();
        assert_eq!(crate::filehash::state(&path), "recorded");
    }

    #[test]
    fn lists_only_iso_files_and_refuses_an_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b.ISO"), b"12").unwrap();
        fs::write(dir.path().join("a.iso"), b"1").unwrap();
        fs::write(dir.path().join("notes.txt"), b"").unwrap();
        fs::create_dir(dir.path().join("folder.iso")).unwrap();
        let names: Vec<String> = list_isos(dir.path()).into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["a.iso", "b.ISO"]);
        assert!(list_isos(&dir.path().join("missing")).is_empty());
        assert!(Imports::default()
            .start(Uuid::new_v4())
            .unwrap()
            .extract(&dir.path().join("a.iso"), dir.path())
            .unwrap_err()
            .contains("already exists"));
        assert!(
            dir.path().join("a.iso").exists(),
            "a folder this call did not make is left alone"
        );
        let busy = dir.path().join("busy");
        fs::create_dir(&busy).unwrap();
        fs::write(busy.join("install.wim"), b"half").unwrap();
        fs::write(busy.join(IMPORTING), b"").unwrap();
        let job = Imports::default().start(Uuid::new_v4()).unwrap();
        assert!(job.reopen(&busy).unwrap_err().contains("unfinished"));
        assert!(busy.join("install.wim").exists());
    }
}
