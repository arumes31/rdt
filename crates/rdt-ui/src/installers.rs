//! How an installer runs without questions: guessed from its extension and, for programs, from the
//! marks that the common setup tools leave in the file. A suggestion, for a person to check.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;

/// Setup tools leave their marks in the first part of the file; a few keep them at the end.
const HEAD: u64 = 12 * 1024 * 1024;
const TAIL: u64 = 512 * 1024;
const MAX_FOUND: usize = 50;
/// Programs that are read for their marks. A folder with more is an installed program, not a setup.
const MAX_READ: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installer {
    /// Relative to the folder of the application, with backslashes.
    pub file: String,
    pub kind: &'static str,
    pub command_line: String,
    /// False when nothing told the kind and the switches are only the most common ones.
    pub sure: bool,
}

/// `(mark, kind, switches)`, the more special ones first: an InstallShield program can hold an MSI.
const MARKS: [(&[u8], &str, &str); 8] = [
    (b"Inno Setup", "Inno Setup", "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART"),
    (b"Nullsoft", "NSIS", "/S"),
    (b".wixburn", "WiX bundle", "/quiet /norestart"),
    (b"InstallShield", "InstallShield", "/s /v\"/qn /norestart\""),
    (b"Advanced Installer", "Advanced Installer", "/exenoui /qn /norestart"),
    (b"SquirrelTemp", "Squirrel", "--silent"),
    (b"WiseMain", "Wise", "/S"),
    (b"BitRock", "InstallBuilder", "--mode unattended"),
];

fn find(mut haystack: &[u8], needle: &[u8]) -> bool {
    while let Some(at) = haystack.iter().position(|byte| *byte == needle[0]) {
        if haystack[at..].starts_with(needle) {
            return true;
        }
        haystack = &haystack[at + 1..];
    }
    false
}

/// Windows programs keep their version texts as UTF-16.
fn has_mark(data: &[u8], mark: &[u8]) -> bool {
    let wide: Vec<u8> = mark.iter().flat_map(|b| [*b, 0]).collect();
    find(data, mark) || find(data, &wide)
}

fn program(path: &Path) -> io::Result<Option<(&'static str, &'static str)>> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut data = Vec::new();
    (&mut file).take(HEAD).read_to_end(&mut data)?;
    if !data.starts_with(b"MZ") {
        return Ok(None);
    }
    let marked = |data: &[u8]| {
        MARKS
            .iter()
            .find(|(mark, ..)| has_mark(data, mark))
            .map(|(_, kind, switches)| (*kind, *switches))
    };
    if let Some(found) = marked(&data) {
        return Ok(Some(found));
    }
    if size > HEAD {
        file.seek(SeekFrom::Start(size.saturating_sub(TAIL).max(HEAD)))?;
        data.clear();
        file.take(TAIL).read_to_end(&mut data)?;
        return Ok(marked(&data));
    }
    Ok(None)
}

/// `relative` has backslashes. `None` for a file that is no installer.
fn suggest(path: &Path, relative: &str, look_inside: bool) -> Option<Installer> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    let own = format!("\".\\{relative}\"");
    // Read by programs that do not know the source folder: the working directory leads there.
    let quoted = format!("\"{relative}\"");
    let (kind, command_line, sure) = match extension.as_str() {
        "msi" => ("MSI", format!("msiexec.exe /i {quoted} /qn /norestart"), true),
        "msp" => ("MSI patch", format!("msiexec.exe /p {quoted} /qn /norestart"), true),
        "msu" => ("Windows update", format!("wusa.exe {quoted} /quiet /norestart"), true),
        "msix" | "msixbundle" | "appx" | "appxbundle" => (
            "Windows app package",
            format!("powershell.exe -NoProfile -Command \"Add-AppxProvisionedPackage -Online -SkipLicense -PackagePath '{}'\"", relative.replace('\'', "''")),
            true,
        ),
        "ps1" => (
            "PowerShell script",
            format!("powershell.exe -NoProfile -ExecutionPolicy Bypass -File {quoted}"),
            true,
        ),
        "cmd" | "bat" => ("Batch file", own, true),
        "exe" => match look_inside.then(|| program(path)).transpose().ok()?.flatten() {
            Some((kind, switches)) => (kind, format!("{own} {switches}"), true),
            None => ("Unknown program", format!("{own} /S"), false),
        },
        _ => return None,
    };
    Some(Installer {
        file: relative.to_string(),
        kind,
        command_line,
        sure,
    })
}

/// Installers in `folder` and one level below, the likely one first.
pub fn scan(folder: &Path) -> io::Result<Vec<Installer>> {
    let mut found = Vec::new();
    look(folder, "", 0, &mut found)?;
    let rank = |installer: &Installer| {
        let name = installer.file.to_lowercase();
        // A script beside the setup was written for this purpose, and setup.exe may need its MSI.
        let named = ["install", "setup"].iter().any(|word| name.contains(word));
        let kind = match installer.kind {
            "PowerShell script" | "Batch file" => u8::from(!named) * 4,
            "MSI" => 2,
            _ => 1 + u8::from(!installer.sure) * 2,
        };
        (name.matches('\\').count(), kind, u8::from(!named), name)
    };
    found.sort_by_key(rank);
    Ok(found)
}

fn look(folder: &Path, prefix: &str, level: usize, found: &mut Vec<Installer>) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let meta = std::fs::symlink_metadata(entry.path())?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if rdt_share::mutation::is_link(&meta) || name.starts_with('.') || found.len() >= MAX_FOUND {
            continue;
        }
        let relative = format!("{prefix}{name}");
        if meta.is_dir() {
            if level == 0 {
                look(&entry.path(), &format!("{relative}\\"), 1, found)?;
            }
        } else {
            let look_inside = found.len() < MAX_READ;
            found.extend(suggest(&entry.path(), &relative, look_inside));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_tools_are_recognized_by_their_marks() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, data: &[u8]| std::fs::write(dir.path().join(name), data).unwrap();
        let wide: Vec<u8> = "Inno Setup".encode_utf16().flat_map(u16::to_le_bytes).collect();
        file("inno.exe", &[b"MZ..", &wide[..]].concat());
        file("nsis.exe", b"MZ.......Nullsoft Install System");
        file("burn.exe", b"MZ...\0.wixburn8\0");
        file("other.exe", b"MZ nothing to see");
        file("text.exe", b"no program");
        file("app's.msix", b"x");
        file("tool.msi", b"x");
        file("read me.txt", b"x");
        std::fs::create_dir_all(dir.path().join("sub/deep")).unwrap();
        file("sub/install.cmd", b"x");
        file("sub/deep/setup.msi", b"x");
        let found = scan(dir.path()).unwrap();
        let line = |name: &str| {
            let installer = found
                .iter()
                .find(|i| i.file == name)
                .unwrap_or_else(|| panic!("{name}: {found:?}"));
            (installer.command_line.as_str(), installer.sure)
        };
        assert_eq!(
            line("inno.exe"),
            ("\".\\inno.exe\" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART", true)
        );
        assert_eq!(line("nsis.exe"), ("\".\\nsis.exe\" /S", true));
        assert_eq!(line("burn.exe"), ("\".\\burn.exe\" /quiet /norestart", true));
        assert_eq!(line("other.exe"), ("\".\\other.exe\" /S", false));
        assert!(!line("text.exe").1);
        assert_eq!(line("tool.msi"), ("msiexec.exe /i \"tool.msi\" /qn /norestart", true));
        assert!(line("app's.msix").0.contains("'app''s.msix'"));
        assert_eq!(line("sub\\install.cmd").0, "\".\\sub\\install.cmd\"");
        assert_eq!(found.len(), 8, "no text and nothing two levels down: {found:?}");
        assert_eq!(found.last().unwrap().file, "sub\\install.cmd");
    }

    #[test]
    fn a_mark_at_the_end_of_a_large_program_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut data = vec![0u8; HEAD as usize + 4096];
        data[..2].copy_from_slice(b"MZ");
        data.extend_from_slice(b"NullsoftInst");
        std::fs::write(dir.path().join("big.exe"), data).unwrap();
        assert_eq!(scan(dir.path()).unwrap()[0].kind, "NSIS");
    }
}
