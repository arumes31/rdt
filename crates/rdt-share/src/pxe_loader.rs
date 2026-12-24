//! Which boot manager a PC gets from the network.
//!
//! Firmware starts only a boot manager signed by a CA it trusts: Windows Production PCA 2011 on older PCs,
//! Windows UEFI CA 2023 on new ones, both on many between. A DHCP request does not tell. So both are staged,
//! and `loader.conf` in the PXE root says who gets which: a default, and exceptions by MAC address.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::boot::SecureBootCa;
use crate::wim::Wim;

/// The boot manager as the media has it.
pub const LOADER: &str = "bootmgfw.efi";
/// The one signed by Windows UEFI CA 2023. It is there only when its signer was checked.
pub const LOADER_2023: &str = "bootmgfw-2023.efi";
pub const CHOICE_FILE: &str = "loader.conf";
/// Both boot managers in a media tree, beside the one the media starts with.
const MEDIA: &str = "EFI/RDT";
const MEDIA_2011: &str = "bootmgfw-2011.efi";
const IN_WINDOWS: &str = "Boot/EFI_EX/bootmgfw_EX.efi";
const MAX_LOADER: u64 = 64 * 1024 * 1024;

impl SecureBootCa {
    pub fn year(self) -> &'static str {
        match self {
            SecureBootCa::Pca2011 => "2011",
            SecureBootCa::Uefi2023 => "2023",
        }
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize)
}

fn contains(data: &[u8], what: &[u8]) -> bool {
    data.windows(what.len()).any(|part| part == what)
}

/// The CA that signed the boot manager `image`: named in its signature, and that signature is for exactly this
/// content. The firmware does the cryptographic check; this one keeps a wrong or damaged file from being offered.
pub fn signer(image: &[u8]) -> Option<SecureBootCa> {
    let optional = u32_at(image, 0x3C)?.checked_add(24)?;
    // The list of tables follows 112 bytes in a 64-bit program.
    if image.get(..2)? != b"MZ" || image.get(optional..optional + 2)? != [0x0B, 0x02] {
        return None;
    }
    let (checksum, entry) = (optional + 64, optional + 112 + 4 * 8);
    let (start, size) = (u32_at(image, entry)?, u32_at(image, entry + 4)?);
    let signature = image.get(start..start.checked_add(size)?).filter(|s| !s.is_empty())?;
    if start < entry + 8 {
        return None;
    }
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    hash.update(&image[..checksum]);
    hash.update(&image[checksum + 4..entry]);
    hash.update(&image[entry + 8..start]);
    if !contains(signature, hash.finish().as_ref()) {
        return None;
    }
    if contains(signature, b"Windows UEFI CA 2023") {
        Some(SecureBootCa::Uefi2023)
    } else if contains(signature, b"Microsoft Windows Production PCA 2011") {
        Some(SecureBootCa::Pca2011)
    } else {
        None
    }
}

pub fn signer_of(file: &Path) -> Option<SecureBootCa> {
    let plain = fs::symlink_metadata(file).is_ok_and(|m| m.is_file() && m.len() <= MAX_LOADER);
    plain
        .then(|| fs::read(file).ok())
        .flatten()
        .and_then(|data| signer(&data))
}

fn from_image(boot_wim: &Path) -> io::Result<Vec<u8>> {
    let mut wim = Wim::open(boot_wim)?;
    let wanted = format!("Windows/{IN_WINDOWS}");
    let files = wim.files(1)?;
    let entry = files
        .iter()
        .find(|entry| entry.path.eq_ignore_ascii_case(&wanted))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("the image has no {wanted}")))?;
    wim.read(entry)
}

/// The boot manager signed by CA 2023 and where it came from: out of the boot image, or else from the Windows this
/// runs on. The error tells why there is none.
fn find_2023(boot_wim: &Path, windows: Option<&Path>) -> Result<(Vec<u8>, String), String> {
    let mut why = Vec::new();
    let mut places = vec![("the boot image".to_string(), from_image(boot_wim))];
    if let Some(windows) = windows {
        places.push((windows.display().to_string(), fs::read(windows.join(IN_WINDOWS))));
    }
    for (place, data) in places {
        match data {
            Ok(data) if signer(&data) == Some(SecureBootCa::Uefi2023) => return Ok((data, place)),
            Ok(_) => why.push(format!(
                "{place}: its boot manager is not signed by Windows UEFI CA 2023"
            )),
            Err(error) => why.push(format!("{place}: {error}")),
        }
    }
    Err(why.join("; "))
}

fn windows_folder() -> Option<PathBuf> {
    std::env::var_os("SystemRoot")
        .filter(|_| cfg!(windows))
        .map(PathBuf::from)
}

/// Put the CA 2023 boot manager into a staged media tree. With `ca` 2023 the media itself starts with it.
/// `Ok(Err(reason))` when there is none, which is fine for `ca` 2011.
pub fn stage_media(content: &Path, boot_wim: &Path, ca: SecureBootCa) -> io::Result<Result<String, String>> {
    stage_from(content, boot_wim, ca, windows_folder().as_deref())
}

fn stage_from(
    content: &Path,
    boot_wim: &Path,
    ca: SecureBootCa,
    windows: Option<&Path>,
) -> io::Result<Result<String, String>> {
    let folder = content.join(MEDIA);
    let (own, other) = (folder.join(LOADER_2023), folder.join(MEDIA_2011));
    for old in [&own, &other] {
        match fs::remove_file(old) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    let (data, place) = match find_2023(boot_wim, windows) {
        Ok(found) => found,
        Err(why) if ca == SecureBootCa::Uefi2023 => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "no boot manager signed by Windows UEFI CA 2023 ({why}). Build the boot image with a newer ADK"
                ),
            ))
        }
        Err(why) => return Ok(Err(why)),
    };
    fs::create_dir_all(&folder)?;
    crate::mutation::write_atomic(&own, &data)?;
    if ca == SecureBootCa::Uefi2023 {
        let start = content.join("EFI/Boot/bootx64.efi");
        crate::share::copy_file(&start, &other)?;
        crate::share::make_writable(&start)?;
        crate::mutation::write_atomic(&start, &data)?;
    }
    Ok(Ok(place))
}

/// Where a media tree has the boot manager for [`LOADER`].
pub(crate) fn media_loader(content: &Path) -> PathBuf {
    let kept = content.join(MEDIA).join(MEDIA_2011);
    if kept.is_file() {
        kept
    } else {
        content.join("EFI/Boot/bootx64.efi")
    }
}

/// Copy the CA 2023 boot manager of a media tree into a PXE root, or remove one that is out of date.
pub(crate) fn stage_root(content: &Path, root: &Path) -> io::Result<u64> {
    let places = [content.join(MEDIA).join(LOADER_2023), media_loader(content)];
    let found = places
        .iter()
        .find(|file| signer_of(file) == Some(SecureBootCa::Uefi2023));
    let target = root.join(LOADER_2023);
    match found {
        Some(file) => {
            crate::share::copy_file(file, &target)?;
            Ok(1)
        }
        None => match fs::remove_file(&target) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(0),
        },
    }
}

/// `52:54:00:12:34:56` from the usual spellings.
pub fn mac(text: &str) -> Option<String> {
    let digits: String = text.trim().chars().filter(|c| !matches!(c, ':' | '-' | '.')).collect();
    if digits.len() != 12 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let pairs: Vec<String> = (0..6).map(|i| digits[i * 2..i * 2 + 2].to_ascii_lowercase()).collect();
    Some(pairs.join(":"))
}

/// Who gets which boot manager.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub default: SecureBootCa,
    /// Exceptions, by MAC address as [`mac`] writes it.
    pub macs: BTreeMap<String, SecureBootCa>,
}

impl Choice {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut choice = Choice::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let (name, value) = line
                .split_once('=')
                .ok_or_else(|| format!("'{line}' is not <MAC address>=2011 or 2023"))?;
            let ca = value.trim().parse()?;
            if name.trim().eq_ignore_ascii_case("default") {
                choice.default = ca;
            } else {
                let mac = mac(name).ok_or_else(|| format!("'{}' is not a MAC address", name.trim()))?;
                choice.macs.insert(mac, ca);
            }
        }
        Ok(choice)
    }

    pub fn text(&self) -> String {
        let mut text = String::from(
            "# Which boot manager PCs get: signed by Windows Production PCA 2011 or Windows UEFI CA 2023.\n# <MAC address>=<2011|2023> for exceptions.\n",
        );
        text.push_str(&format!("default={}\n", self.default.year()));
        for (mac, ca) in &self.macs {
            text.push_str(&format!("{mac}={}\n", ca.year()));
        }
        text
    }

    /// The choice kept in a PXE root. Without one, everybody gets what they got before.
    pub fn load(root: &Path) -> io::Result<Self> {
        let path = root.join(CHOICE_FILE);
        match crate::settings::read_text(&path) {
            Ok(text) => Self::parse(&text)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Choice::default()),
            Err(error) => Err(error),
        }
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        crate::mutation::write_atomic(&root.join(CHOICE_FILE), self.text().as_bytes())
    }

    /// Whether anybody gets the boot manager signed by CA 2023.
    pub fn wants_2023(&self) -> bool {
        self.default == SecureBootCa::Uefi2023 || self.macs.values().any(|ca| *ca == SecureBootCa::Uefi2023)
    }

    pub fn for_mac(&self, mac: &str) -> SecureBootCa {
        self.macs.get(mac).copied().unwrap_or(self.default)
    }
}

pub fn has_2023(root: &Path) -> bool {
    root.join(LOADER_2023).is_file()
}

/// What a DHCP server needs to name the boot manager.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaders {
    /// The PXE root with `loader.conf`, read for each request: a change applies at once.
    pub root: Option<PathBuf>,
    /// Replaces the default of the file, for one site or one server.
    pub default: Option<SecureBootCa>,
}

impl Loaders {
    /// The choice as it is now, with a line for the log when it cannot be followed.
    pub fn choice(&self) -> Choice {
        let (choice, problem) = self.read();
        if let Some(problem) = problem {
            eprintln!("rdt: {problem}");
        }
        choice
    }

    /// The choice, reduced to what the root really has, and what is wrong with it.
    pub fn read(&self) -> (Choice, Option<String>) {
        let (mut choice, problem) = match self.root.as_deref().map(Choice::load) {
            // What the site or the command line says does not come from the file.
            Some(Err(error)) => (Choice::default(), Some(format!("{error}. Its choices are ignored"))),
            Some(Ok(choice)) => (choice, None),
            None => (Choice::default(), None),
        };
        choice.default = self.default.unwrap_or(choice.default);
        if choice.wants_2023() && self.root.as_deref().is_some_and(|root| !has_2023(root)) {
            let problem = format!(
                "the boot files have no boot manager signed by CA 2023: PCs get {LOADER}. Stage them again from a newer boot image"
            );
            return (Choice::default(), Some(problem));
        }
        (choice, problem)
    }
}

pub fn file_name(ca: SecureBootCa) -> &'static str {
    match ca {
        SecureBootCa::Pca2011 => LOADER,
        SecureBootCa::Uefi2023 => LOADER_2023,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A program with a signature that names `ca`, as far as [`signer`] looks.
    pub(crate) fn signed(ca: &str, content: &[u8]) -> Vec<u8> {
        let mut image = vec![0u8; 0x200];
        image[..2].copy_from_slice(b"MZ");
        image[0x3C] = 0x80;
        let optional = 0x80 + 24;
        image[optional..optional + 2].copy_from_slice(&[0x0B, 0x02]);
        image.extend_from_slice(content);
        let start = image.len();
        let (checksum, entry) = (optional + 64, optional + 144);
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(&image[..checksum]);
        hash.update(&image[checksum + 4..entry]);
        hash.update(&image[entry + 8..]);
        let mut signature = hash.finish().as_ref().to_vec();
        signature.extend_from_slice(ca.as_bytes());
        image[entry..entry + 4].copy_from_slice(&(start as u32).to_le_bytes());
        image[entry + 4..entry + 8].copy_from_slice(&(signature.len() as u32).to_le_bytes());
        image.extend_from_slice(&signature);
        image
    }

    pub(crate) const CA_2011: &str = "Microsoft Windows Production PCA 2011";
    pub(crate) const CA_2023: &str = "Windows UEFI CA 2023";

    #[test]
    fn a_signer_counts_only_for_the_content_it_signed() {
        assert_eq!(signer(&signed(CA_2023, b"x")), Some(SecureBootCa::Uefi2023));
        assert_eq!(signer(&signed(CA_2011, b"x")), Some(SecureBootCa::Pca2011));
        assert_eq!(signer(&signed("Example CA", b"x")), None);
        let mut changed = signed(CA_2023, b"x");
        changed[0x200] = b'y';
        assert_eq!(signer(&changed), None);
        for cut in [0, 1, 0x40, 0x90, 0x150, 0x201] {
            assert_eq!(signer(&signed(CA_2023, b"x")[..cut]), None);
        }
        assert_eq!(signer(b"MZ Windows UEFI CA 2023"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_boot_managers_of_windows_are_told_apart() {
        let windows = windows_folder().unwrap();
        for (file, ca) in [
            ("Boot/EFI/bootmgfw.efi", None),
            (IN_WINDOWS, Some(SecureBootCa::Uefi2023)),
        ] {
            let file = windows.join(file);
            // Older Windows and test machines may not have both.
            if file.is_file() {
                let found = signer_of(&file);
                assert!(found.is_some(), "{}", file.display());
                assert!(ca.is_none() || found == ca || found == Some(SecureBootCa::Pca2011));
            }
        }
    }

    #[test]
    fn media_get_the_new_boot_manager_from_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let (content, wim) = (dir.path().join("Content"), dir.path().join("boot.wim"));
        let start = content.join("EFI/Boot/bootx64.efi");
        fs::create_dir_all(start.parent().unwrap()).unwrap();
        let (old, new) = (signed(CA_2011, b"old"), signed(CA_2023, b"new"));
        fs::write(&start, &old).unwrap();
        let image = |loader: &[u8]| crate::wim::test::wim(&[("Windows/Boot/EFI_EX/bootmgfw_EX.efi", loader)]);

        // Images of an older ADK have a boot manager in EFI_EX that the old CA signed.
        fs::write(&wim, image(&old)).unwrap();
        assert!(stage_from(&content, &wim, SecureBootCa::Pca2011, None)
            .unwrap()
            .is_err());
        let error = stage_from(&content, &wim, SecureBootCa::Uefi2023, None).unwrap_err();
        assert!(error.to_string().contains("newer ADK"), "{error}");
        assert_eq!(fs::read(&start).unwrap(), old);

        fs::write(&wim, image(&new)).unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(&root).unwrap();
        assert_eq!(
            stage_from(&content, &wim, SecureBootCa::Pca2011, None)
                .unwrap()
                .unwrap(),
            "the boot image"
        );
        assert_eq!(fs::read(&start).unwrap(), old, "the media start as before");
        assert_eq!(stage_root(&content, &root).unwrap(), 1);
        assert_eq!(fs::read(root.join(LOADER_2023)).unwrap(), new);
        assert_eq!(fs::read(media_loader(&content)).unwrap(), old);

        stage_from(&content, &wim, SecureBootCa::Uefi2023, None)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(&start).unwrap(), new);
        assert_eq!(fs::read(media_loader(&content)).unwrap(), old, "PXE still has both");

        // The image is gone: so is the file that came from it.
        fs::write(&start, &old).unwrap();
        fs::remove_file(&wim).unwrap();
        assert!(stage_from(&content, &wim, SecureBootCa::Pca2011, None)
            .unwrap()
            .is_err());
        assert_eq!(stage_root(&content, &root).unwrap(), 0);
        assert!(!has_2023(&root));

        // The Windows of this computer helps out.
        let windows = dir.path().join("windows");
        fs::create_dir_all(windows.join("Boot/EFI_EX")).unwrap();
        fs::write(windows.join(IN_WINDOWS), &new).unwrap();
        let place = stage_from(&content, &wim, SecureBootCa::Pca2011, Some(&windows)).unwrap();
        assert_eq!(place.unwrap(), windows.display().to_string());
    }

    #[test]
    fn exceptions_go_by_mac_address() {
        let choice = Choice::parse("# note\ndefault = 2023\r\n52-54-00-12-34-56=2011 # old PC\n").unwrap();
        assert_eq!(choice.for_mac("52:54:00:12:34:56"), SecureBootCa::Pca2011);
        assert_eq!(choice.for_mac("52:54:00:12:34:57"), SecureBootCa::Uefi2023);
        assert_eq!(Choice::parse(&choice.text()).unwrap(), choice);
        for bad in ["default=2019", "52:54=2011", "x", "zz:54:00:12:34:56=2011"] {
            assert!(Choice::parse(bad).is_err(), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Choice::load(dir.path()).unwrap(), Choice::default());
        choice.save(dir.path()).unwrap();
        assert_eq!(Choice::load(dir.path()).unwrap(), choice);

        // Never a name the root does not have.
        let mut loaders = Loaders {
            root: Some(dir.path().to_path_buf()),
            default: None,
        };
        assert_eq!(loaders.choice(), Choice::default());
        fs::write(dir.path().join(LOADER_2023), "x").unwrap();
        assert_eq!(loaders.choice(), choice);
        loaders.default = Some(SecureBootCa::Pca2011);
        assert_eq!(loaders.choice().default, SecureBootCa::Pca2011);
        fs::write(dir.path().join(CHOICE_FILE), "nonsense").unwrap();
        assert_eq!(loaders.choice(), Choice::default());
        // The choice of the site or of --secure-boot-ca is not in the file.
        loaders.default = Some(SecureBootCa::Uefi2023);
        let (choice, problem) = loaders.read();
        assert_eq!(choice.default, SecureBootCa::Uefi2023);
        assert!(problem.unwrap().contains("nonsense"));
    }
}
