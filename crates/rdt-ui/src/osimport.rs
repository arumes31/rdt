//! Import an operating system image from a Windows ISO.
//!
//! Every Windows setup ISO (Windows 7 to 11, Server 2008 R2 to 2025) carries
//! its editions in `sources\install.wim` or `sources\install.esd`. The import
//! copies that one file into `Operating Systems\<folder>` with 7-Zip, which
//! reads ISO/UDF without mounting or elevation, and lists the editions from
//! the image's own XML. Registering an edition stays the job of
//! `Share::add_operating_system`.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

pub const OS_FOLDER: &str = "Operating Systems";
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
}

/// Where the server looks for ISO files: `RDT_ISO_DIR`, else `<share>\ISO`.
pub fn iso_dir(share_root: &Path) -> PathBuf {
    match std::env::var_os("RDT_ISO_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => share_root.join("ISO"),
    }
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

/// Present while an import copies into its folder.
pub const IMPORTING: &str = ".rdt-importing";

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

/// Copy `sources\install.wim|esd` out of `iso` into the folder `dest` and
/// list its editions. A folder that already holds an image is read instead of
/// copied again, so an import whose answer never arrived (closed dialog,
/// proxy timeout) can be repeated. Only a folder this call made is removed
/// when it fails.
pub fn import(iso: &Path, dest: &Path) -> Result<(PathBuf, Vec<WimImage>), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    // create_dir claims the folder: of two imports into one folder only one copies.
    match fs::create_dir(dest) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let busy = |e: String| format!("the folder '{}' already exists: {e}", dest.display());
            // A readable header does not mean the copy is complete.
            if dest.join(IMPORTING).exists() {
                return Err(busy("an import into it is still running".to_string()));
            }
            let file = image_in(dest).map_err(busy)?;
            let images = wim_images(&file).map_err(|e| busy(format!("{e} (is an import still running?)")))?;
            return Ok((file, images));
        }
        Err(e) => return Err(format!("create {}: {e}", dest.display())),
    }
    let marker = dest.join(IMPORTING);
    let result = fs::write(&marker, b"")
        .map_err(|e| format!("create {}: {e}", marker.display()))
        .and_then(|()| run_7z(iso, dest))
        .and_then(|()| {
            let file = image_in(dest)?;
            let images = wim_images(&file)?;
            fs::remove_file(&marker).map_err(|e| format!("remove {}: {e}", marker.display()))?;
            Ok((file, images))
        });
    if result.is_err() {
        let _ = fs::remove_dir_all(dest);
    }
    result
}

fn run_7z(iso: &Path, dest: &Path) -> Result<(), String> {
    let configured = std::env::var("RDT_7Z").ok().filter(|v| !v.is_empty());
    let candidates =
        configured
            .iter()
            .map(String::as_str)
            .chain(["7z", "7zz", "7za", r"C:\Program Files\7-Zip\7z.exe"]);
    for program in candidates {
        // -ssc-: match "sources" in any case, also on Linux.
        let output = Command::new(program)
            .args(["e", "-y", "-ssc-", "-bd"])
            .arg(format!("-o{}", dest.display()))
            .arg(iso)
            .args(["sources/install.wim", "sources/install.esd", "sources/install.swm"])
            .output();
        match output {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{program}: {e}")),
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stderr);
                return Err(format!("7-Zip could not read the ISO: {}", text.trim()));
            }
        }
    }
    Err("7-Zip is needed to read ISO files: install it (7z on the PATH) or set RDT_7Z".to_string())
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
    Ok(doc
        .children_named("IMAGE")
        .map(|image| {
            let windows = image.child("WINDOWS");
            let version = windows.and_then(|w| w.child("VERSION"));
            let part = |name: &str| version.map(|v| v.child_text(name)).unwrap_or_default();
            let display = image.child_text("DISPLAYNAME");
            WimImage {
                index: image.attr("INDEX").and_then(|i| i.parse().ok()).unwrap_or(0),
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
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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
                 <VERSION><MAJOR>10</MAJOR><MINOR>0</MINOR><BUILD>26200</BUILD></VERSION></WINDOWS></IMAGE>\
                 <IMAGE INDEX=\"2\"><NAME>n</NAME><DISPLAYNAME>Windows 7 Starter</DISPLAYNAME>\
                 <WINDOWS><ARCH>0</ARCH></WINDOWS></IMAGE></WIM>",
            ),
        )
        .unwrap();
        let images = wim_images(&path).unwrap();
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
    fn lists_only_iso_files_and_refuses_an_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("b.ISO"), b"12").unwrap();
        fs::write(dir.path().join("a.iso"), b"1").unwrap();
        fs::write(dir.path().join("notes.txt"), b"").unwrap();
        fs::create_dir(dir.path().join("folder.iso")).unwrap();
        let names: Vec<String> = list_isos(dir.path()).into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["a.iso", "b.ISO"]);
        assert!(list_isos(&dir.path().join("missing")).is_empty());
        assert!(import(&dir.path().join("a.iso"), dir.path())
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
        assert!(import(&dir.path().join("a.iso"), &busy)
            .unwrap_err()
            .contains("still running"));
        assert!(busy.join("install.wim").exists());
    }
}
