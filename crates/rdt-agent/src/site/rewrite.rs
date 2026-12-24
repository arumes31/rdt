//! Scripts, rules and catalogs that name the main share by its address. At the site they must name
//! the agent's share instead: the main share is far away, or not reachable at all.
//!
//! Only the copy in the share is changed. The stored content stays what the master sent.

use std::io;
use std::net::Ipv4Addr;
use std::path::Path;

use super::boot::SHARE_NAME;
use crate::util::sha256;

/// Files people write by hand. Everything else is linked as it is.
const TEXT: [&str; 15] = [
    "ps1", "psm1", "psd1", "cmd", "bat", "vbs", "wsf", "js", "ini", "xml", "json", "txt", "reg", "cfg", "conf",
];
const MAX: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Rewriter {
    /// Longest first, so that a longer name is not taken for a shorter one.
    pairs: Vec<(Vec<u8>, Vec<u8>)>,
    version: String,
}

fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// `\\server\share` with both names, or `None` for anything else.
pub fn share_root(text: &str) -> Option<String> {
    let text = text.trim().replace('/', "\\");
    let mut parts = text.strip_prefix(r"\\")?.split('\\');
    let (server, share) = (parts.next()?, parts.next()?);
    let valid = |part: &str| !part.is_empty() && !part.contains(['%', '"', '<', '>', '|', '*', '?']) && part.is_ascii();
    (valid(server) && valid(share)).then(|| format!(r"\\{server}\{share}"))
}

impl Rewriter {
    pub fn new(roots: &[String], address: Ipv4Addr) -> Self {
        let own = format!(r"\\{address}\{SHARE_NAME}");
        let mut roots: Vec<String> = roots
            .iter()
            .filter_map(|r| share_root(r))
            .filter(|r| !r.eq_ignore_ascii_case(&own))
            .collect();
        roots.sort_by_key(|r| (std::cmp::Reverse(r.len()), r.to_ascii_lowercase()));
        roots.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        let mut pairs = Vec::new();
        for root in &roots {
            // JSON and some scripts write each backslash twice.
            for (from, to) in [
                (root.replace('\\', r"\\"), own.replace('\\', r"\\")),
                (root.clone(), own.clone()),
            ] {
                pairs.push((wide(&from), wide(&to)));
                pairs.push((from.into_bytes(), to.into_bytes()));
            }
        }
        Rewriter {
            version: sha256(format!("{own}\n{}", roots.join("\n")).as_bytes()),
            pairs,
        }
    }

    /// What `path` was made with: empty for files that are never changed.
    pub fn version(&self, path: &str, size: u64) -> &str {
        let key = path.to_lowercase();
        let text = key.rsplit_once('.').is_some_and(|(_, end)| TEXT.contains(&end));
        if text && size <= MAX && !self.pairs.is_empty() {
            &self.version
        } else {
            ""
        }
    }

    /// The changed content, or `None` when the file does not name the main share.
    pub fn apply(&self, object: &Path) -> io::Result<Option<Vec<u8>>> {
        let bytes = std::fs::read(object)?;
        let mut out = bytes.clone();
        for (from, to) in &self.pairs {
            out = replace(&out, from, to);
        }
        if out == bytes {
            return Ok(None);
        }
        // A changed script is no longer the signed one. Better the far address than a script that will not run.
        let signed = [
            b"# SIG # Begin signature block".to_vec(),
            wide("# SIG # Begin signature block"),
        ];
        if signed.iter().any(|mark| find(&bytes, mark, 0).is_some()) {
            eprintln!(
                "rdt-anywhere: a signed script names the main share and is left as it is ({})",
                object.display()
            );
            return Ok(None);
        }
        Ok(Some(out))
    }

    /// The record of a script (`<file>.hash.json`) for the copy the PCs get, or `None` when it stays as it is. A
    /// record that is not of this script stays wrong: the PC must refuse the script.
    pub fn record(&self, record: &Path, script: &Path, hash: &str, size: u64) -> io::Result<Option<Vec<u8>>> {
        let Ok(serde_json::Value::Object(mut data)) = serde_json::from_slice(&std::fs::read(record)?) else {
            return Ok(None);
        };
        let recorded = |name: &str| data.get(name).cloned().unwrap_or_default();
        if !recorded("sha256")
            .as_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(hash))
            || recorded("size").as_u64() != Some(size)
        {
            return Ok(None);
        }
        let Some(copy) = self.apply(script)? else {
            return Ok(None);
        };
        data.insert("sha256".into(), sha256(&copy).into());
        data.insert("size".into(), copy.len().into());
        Ok(Some(serde_json::to_vec_pretty(&data)?))
    }
}

fn find(bytes: &[u8], what: &[u8], from: usize) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(what.len())
        .position(|w| w.eq_ignore_ascii_case(what))
        .map(|at| at + from)
}

/// Replace whole names only: `\\srv\Deploy$` is no part of `\\srv\Deploy$2`.
fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut done = 0;
    while let Some(at) = find(bytes, from, done) {
        let end = at + from.len();
        let part_of_name = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'$' | b'-' | b'_' | b'.');
        let longer = bytes.get(end).is_some_and(part_of_name);
        out.extend_from_slice(&bytes[done..at]);
        out.extend_from_slice(if longer { &bytes[at..end] } else { to });
        done = end;
    }
    out.extend_from_slice(&bytes[done..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &[u8]) -> Option<Vec<u8>> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x");
        std::fs::write(&file, text).unwrap();
        let roots = [
            r"\\srv\Deploy$".to_string(),
            r"\\srv.example.com\Deploy$\".into(),
            "nonsense".into(),
        ];
        Rewriter::new(&roots, Ipv4Addr::new(10, 20, 0, 2)).apply(&file).unwrap()
    }

    fn text(input: &str) -> Option<String> {
        run(input.as_bytes()).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn the_main_share_becomes_the_agents_share() {
        assert_eq!(
            text("copy \"\\\\SRV\\deploy$\\Applications\\A\\x.msi\" C:\\\r\n").unwrap(),
            "copy \"\\\\10.20.0.2\\Deploy$\\Applications\\A\\x.msi\" C:\\\r\n"
        );
        assert_eq!(text(r"\\srv.example.com\Deploy$").unwrap(), r"\\10.20.0.2\Deploy$");
        assert_eq!(
            text(r#"{"p":"\\\\srv\\Deploy$\\Tools"}"#).unwrap(),
            r#"{"p":"\\\\10.20.0.2\\Deploy$\\Tools"}"#
        );
        let utf16 = run(&wide(r"\\srv\Deploy$\a")).unwrap();
        assert_eq!(utf16, wide(r"\\10.20.0.2\Deploy$\a"));
    }

    #[test]
    fn other_shares_and_signed_scripts_stay() {
        for other in [
            r"\\srv\Deploy$2\x",
            r"\\srv\Logs$\x",
            r"\\srv2\Deploy$\x",
            r"\\srv\Deploy",
            "nothing",
        ] {
            assert_eq!(text(other), None, "{other}");
        }
        assert_eq!(text("\\\\srv\\Deploy$\n# SIG # Begin signature block\n"), None);
        let rewriter = Rewriter::new(&[r"\\srv\Deploy$".into()], Ipv4Addr::LOCALHOST);
        assert!(!rewriter.version("Scripts/A.PS1", 10).is_empty());
        assert!(rewriter.version("Applications/a.exe", 10).is_empty() && rewriter.version("a.ps1", MAX + 1).is_empty());
        assert!(Rewriter::default().version("a.ps1", 1).is_empty());
        assert_eq!(share_root("//srv/Deploy$/x").as_deref(), Some(r"\\srv\Deploy$"));
        assert_eq!(share_root(r"\\%Server%\Deploy$"), None);
        assert_eq!(share_root(r"D:\Deploy"), None);
    }
}
