//! Small helpers both sides need.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

pub fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for group in bytes.chunks(3) {
        let number = group
            .iter()
            .chain(&[0, 0])
            .take(3)
            .fold(0usize, |n, b| n << 8 | usize::from(*b));
        for at in 0..4 {
            let sign = SIGNS[number >> (18 - 6 * at) & 63];
            out.push(if at > group.len() { '=' } else { char::from(sign) });
        }
    }
    out
}

/// `bytes` random bytes as hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    SystemRandom::new()
        .fill(&mut buffer)
        .expect("the system's random source works");
    hex(&buffer)
}

pub fn sha256(data: &[u8]) -> String {
    hex(ring::digest::digest(&SHA256, data).as_ref())
}

pub fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Compare secrets without telling by the time how much of them is right.
pub fn same_secret(a: &str, b: &str) -> bool {
    // Hashes of equal length hide the length as well.
    let (a, b) = (
        ring::digest::digest(&SHA256, a.as_bytes()),
        ring::digest::digest(&SHA256, b.as_bytes()),
    );
    a.as_ref()
        .iter()
        .zip(b.as_ref())
        .fold(0u8, |diff, (x, y)| diff | (x ^ y))
        == 0
}

/// Opens the screen of one deployment and nothing else. `key` never leaves server and engine: the
/// progress screen, which uses the token, runs as the signed-in user.
pub fn screen_token(key: &str, deployment: &str) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key.as_bytes());
    hex(ring::hmac::sign(&key, format!("screen:{deployment}").as_bytes()).as_ref())
}

/// A SHA-256 that is fed piece by piece.
pub struct Hasher(Context);

impl Default for Hasher {
    fn default() -> Self {
        Hasher(Context::new(&SHA256))
    }
}

impl Hasher {
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finish(self) -> String {
        hex(self.0.finish().as_ref())
    }
}

pub fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Hasher::default();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut size = 0;
    loop {
        rdt_share::progress::check()?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok((size, hasher.finish()));
        }
        size += n as u64;
        hasher.update(&buffer[..n]);
    }
}

/// A relative path with `/`, or `None` when it could leave its root.
pub fn clean_path(raw: &str) -> Option<String> {
    let unified = raw.replace('\\', "/");
    if unified.starts_with('/') || unified.contains(':') || unified.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for part in unified.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            // Windows drops trailing dots and spaces: such a name could mean another file there.
            name if name.ends_with(['.', ' ']) => return None,
            name => parts.push(name),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Join a checked relative path to `root`.
pub fn under(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let clean =
        clean_path(relative).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path leaves its folder"))?;
    let path = root.join(&clean);
    if Path::new(&clean)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        Ok(path)
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "path leaves its folder"))
    }
}

/// Windows shares ignore case, Linux file systems do not: compare paths by this key.
pub fn key(path: &str) -> String {
    path.to_lowercase()
}

/// Create a folder that only its owner and administrators can open.
pub fn private_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(path)?;
    #[cfg(windows)]
    {
        // SYSTEM, administrators and the owner. Folders below ProgramData are readable for everyone otherwise.
        let done = std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/inheritance:r", "/grant:r"])
            .args(["*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-3-4:(OI)(CI)F"])
            .output()?;
        if !done.status.success() {
            let _ = std::fs::remove_dir(path);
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

/// Start a program in a process group of its own, so that signals to one group miss the other.
pub fn own_group(command: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// A word of a systemd unit: systemd splits at spaces, and expands `%` and `$`.
pub fn unit_word(text: &str) -> String {
    let escaped = text
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

/// Free and total bytes of the volume that holds `path`.
pub fn disk_space(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all_free: *mut u64) -> i32;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let (mut free, mut total, mut all) = (0u64, 0u64, 0u64);
        // SAFETY: `wide` is NUL-terminated and lives through the call, as do the three integers.
        if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut all) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((free, total))
    }
    #[cfg(not(windows))]
    {
        let output = std::process::Command::new("df").arg("-Pk").arg(path).output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = text.lines().nth(1).unwrap_or_default().split_whitespace().collect();
        let number = |i: usize| fields.get(i).and_then(|f| f.parse::<u64>().ok()).map(|k| k * 1024);
        match (number(3), number(1)) {
            (Some(free), Some(total)) => Ok((free, total)),
            _ => Err(io::Error::other(format!("df reports nothing for {}", path.display()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_their_root() {
        assert_eq!(
            clean_path(r".\Applications\7-Zip\").as_deref(),
            Some("Applications/7-Zip")
        );
        assert_eq!(clean_path("Scripts/a.ps1").as_deref(), Some("Scripts/a.ps1"));
        for bad in [
            "", ".", "/etc", r"\\srv\x", r"C:\x", "a/../b", r"..\x", "a/b.", "a /b", "x\0y", "a:stream",
        ] {
            assert_eq!(clean_path(bad), None, "{bad:?}");
        }
        assert!(under(Path::new("root"), "../x").is_err());
    }

    #[test]
    fn hashes_and_secrets_compare() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(is_hash(&sha256(b"")) && !is_hash("AB") && !is_hash(&"g".repeat(64)));
        assert!(same_secret("one", "one") && !same_secret("one", "two") && !same_secret("one", ""));
        assert_eq!(unhex(&hex(&[0, 171, 255])), Some(vec![0, 171, 255]));
        assert_eq!(unhex("0g"), None);
        assert_ne!(random_hex(16), random_hex(16));
        let (free, total) = disk_space(&std::env::temp_dir()).unwrap();
        assert!(free > 0 && total >= free);
    }
}
