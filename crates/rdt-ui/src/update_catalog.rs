//! Windows 11 cumulative updates from Microsoft's update history pages: which
//! release an image needs and the .msu files of that release.
//!
//! Every page of the Windows 11 update history carries the whole list in its
//! navigation ("December 11, 2026—KB5143899 (OS Builds 26300.10253, 26200.10253
//! and 26100.10253) Out-of-band"), and every release page links its .msu files,
//! the checkpoint cumulative update it needs included.
//! shortcut: reads the pages' HTML, so a change of Microsoft's page layout stops it
//! with "no release found"; the update catalog has no API to read instead.

use std::io::{Read, Write};
use std::time::Duration;

/// A page of the Windows 11 update history; its navigation lists every release.
pub const HISTORY_URL: &str =
    "https://support.microsoft.com/en-us/servicing/os/windows-11/2025/07/windows-11-version-25h2-update-history";
const MAX_PAGE: u64 = 8 << 20;
/// Bounds a runaway download. Cumulative updates grow: KB5143899 of December 2026 has 4.4 GiB.
const MAX_MSU: u64 = 16 << 30;
const MAX_REDIRECTS: usize = 5;

const UPDATE_HOSTS: &[&str] = &["support.microsoft.com"];
const MSU_HOSTS: &[&str] = &[
    "catalog.sf.dl.delivery.mp.microsoft.com",
    "catalog.s.download.windowsupdate.com",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub kb: String,
    pub title: String,
    pub url: String,
    /// `(build, revision)` pairs the release brings, e.g. `(26300, 10253)`.
    pub builds: Vec<(u32, u32)>,
    /// Optional non-security previews are never installed.
    pub preview: bool,
}

impl Release {
    /// The revision this release brings to `build`, if it covers that build.
    pub fn revision(&self, build: u32) -> Option<u32> {
        self.builds.iter().find(|(b, _)| *b == build).map(|(_, r)| *r)
    }
}

pub(crate) fn decode(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&#8212;", "\u{2014}")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

/// The value of attribute `name` in the start tag `tag`, respecting attribute name boundaries.
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let mut from = 0;
    while let Some(rel) = tag[from..].find(&needle) {
        let pos = from + rel;
        let boundary = pos == 0 || tag.as_bytes()[pos - 1].is_ascii_whitespace();
        if boundary {
            let at = pos + needle.len();
            return tag[at..].split('"').next();
        }
        from = pos + needle.len();
    }
    None
}

/// `href` resolved against `base` (absolute, protocol-relative, root-relative or `../` relative).
pub(crate) fn resolve(base: &str, href: &str) -> String {
    if href.starts_with("https://") || href.starts_with("http://") {
        return href.to_string();
    }
    let scheme = base.split_once("://").map_or("https", |(s, _)| s);
    if href.starts_with("//") {
        return format!("{scheme}:{href}");
    }
    let origin_end = base
        .find("://")
        .map(|i| i + 3)
        .and_then(|i| base[i..].find('/').map(|j| i + j))
        .unwrap_or(base.len());
    if let Some(rooted) = href.strip_prefix('/') {
        return format!("{}/{rooted}", &base[..origin_end]);
    }
    let mut parts: Vec<&str> = base[origin_end..].split('/').filter(|p| !p.is_empty()).collect();
    parts.pop(); // the page itself
    let mut rest = href;
    loop {
        if let Some(r) = rest.strip_prefix("../") {
            parts.pop();
            rest = r;
        } else if let Some(r) = rest.strip_prefix("./") {
            rest = r;
        } else {
            break;
        }
    }
    let mut url = base[..origin_end].to_string();
    for p in parts {
        url.push('/');
        url.push_str(p);
    }
    format!("{url}/{rest}")
}

/// The `(build, revision)` pairs of a release title: "(OS Builds 26300.10253, 26200.10253 and 26100.10253)".
fn builds_of(title: &str) -> Vec<(u32, u32)> {
    let Some(start) = title.find("(OS Build") else {
        return Vec::new();
    };
    let inner = title[start..].split(')').next().unwrap_or_default();
    inner
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter_map(|token| {
            let (build, revision) = token.split_once('.')?;
            Some((build.parse().ok()?, revision.parse().ok()?))
        })
        .collect()
}

/// The releases listed in the navigation of an update history page at `base`, once each.
pub fn releases(html: &str, base: &str) -> Vec<Release> {
    let mut found: Vec<Release> = Vec::new();
    for chunk in html.split("<a ").skip(1) {
        let Some(end) = chunk.find('>') else { continue };
        let tag = &chunk[..end];
        let (Some(href), Some(class)) = (attr(tag, "href"), attr(tag, "class")) else {
            continue;
        };
        if !class.split_whitespace().any(|c| c == "learnRenderLeftNavLink") {
            continue;
        }
        let title = decode(chunk[end + 1..].split("</a>").next().unwrap_or_default());
        let Some(kb) = title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .find(|w| w.len() > 2 && w[..2].eq_ignore_ascii_case("KB") && w[2..].chars().all(|c| c.is_ascii_digit()))
        else {
            continue;
        };
        let builds = builds_of(&title);
        // A hotpatch fits only PCs that restarted with its baseline and are on that track, never an image.
        if title.to_ascii_lowercase().contains("hotpatch") {
            continue;
        }
        if builds.is_empty() || found.iter().any(|r| r.kb.eq_ignore_ascii_case(kb)) {
            continue;
        }
        let url = resolve(base, &decode(href));
        if !url.starts_with("https://support.microsoft.com/") {
            continue;
        }
        found.push(Release {
            kb: kb.to_ascii_uppercase(),
            preview: title.trim_end().ends_with("Preview"),
            url,
            title,
            builds,
        });
    }
    found
}

/// The newest non-preview release that takes `build` past `revision`; `None` when the image is current.
pub fn newest_for(releases: &[Release], build: u32, revision: u32) -> Option<&Release> {
    releases
        .iter()
        .filter(|r| !r.preview)
        .filter_map(|r| r.revision(build).filter(|rev| *rev > revision).map(|rev| (rev, r)))
        .max_by_key(|(rev, _)| *rev)
        .map(|(_, r)| r)
}

/// The .msu files a release page links for `arch` (`x64` or `arm64`), checkpoint updates included.
pub fn msu_links(html: &str, arch: &str) -> Vec<String> {
    let marker = format!("-{}_", arch.to_ascii_lowercase());
    let mut links: Vec<String> = Vec::new();
    for piece in html.split("https://").skip(1) {
        let url = format!(
            "https://{}",
            piece.split(['"', '\'', '<', '>', ' ']).next().unwrap_or_default()
        );
        let host_ok = url.starts_with("https://catalog.sf.dl.delivery.mp.microsoft.com/")
            || url.starts_with("https://catalog.s.download.windowsupdate.com/");
        let name = url.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
        if host_ok && name.ends_with(".msu") && name.contains(&marker) && !links.contains(&url) {
            links.push(url);
        }
    }
    links
}

/// The file name of a download URL, if it is a plain .msu name.
pub fn msu_name(url: &str) -> Option<&str> {
    let name = url.rsplit('/').next()?;
    let ok = name.to_ascii_lowercase().ends_with(".msu")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then_some(name)
}

fn host_allowed(url: &str, allowed: &[&str]) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    allowed.iter().any(|pattern| {
        if let Some(suffix) = pattern.strip_prefix('.') {
            host == suffix || host.ends_with(pattern)
        } else {
            host == *pattern
        }
    })
}

/// Perform an HTTPS GET with manual redirect validation against `allowed` hosts.
pub(crate) fn get_https(
    url: &str,
    allowed: &[&str],
    user_agent: Option<&str>,
    global_secs: u64,
    read_secs: u64,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !host_allowed(&current, allowed) {
            return Err(format!("refusing unexpected URL {current}"));
        }
        let req = ureq::get(&current);
        let req = match user_agent {
            Some(ua) => req.header("User-Agent", ua),
            None => req,
        };
        let response = req
            .config()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(global_secs)))
            .timeout_connect(Some(Duration::from_secs(60)))
            .timeout_recv_response(Some(Duration::from_secs(120)))
            .timeout_per_read(Some(Duration::from_secs(read_secs)))
            .build()
            .call()
            .map_err(|e| format!("{current}: {e}"))?;
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let loc = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("{current}: redirect missing Location header"))?;
            current = resolve(&current, loc);
            continue;
        }
        return Ok(response);
    }
    Err(format!("{url}: too many redirects"))
}

/// The text of a page, at most a few MB.
pub fn fetch_page(url: &str) -> Result<String, String> {
    let mut response = get_https(
        url,
        UPDATE_HOSTS,
        Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) rdt"),
        120,
        60,
    )?;
    let mut text = String::new();
    response
        .body_mut()
        .with_config()
        .limit(MAX_PAGE)
        .reader()
        .read_to_string(&mut text)
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(text)
}

fn expected_sha1(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".msu").or_else(|| name.strip_suffix(".MSU"))?;
    let (_, hash) = stem.rsplit_once('_')?;
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
}

/// Download `url` to `dest` (through `dest.part`, so a cut download is never taken for a whole one).
pub fn download(url: &str, dest: &std::path::Path) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{url}: {e}");
    let part = dest.with_extension("part");
    let result = (|| {
        let mut response = get_https(url, MSU_HOSTS, None, 4 * 60 * 60, 120)?;
        let mut file = std::fs::File::create(&part).map_err(|e| fail(&e))?;
        let mut body = response.body_mut().with_config().limit(MAX_MSU + 1).reader();
        let mut buf = vec![0; 1024 * 1024];
        let mut total = 0u64;
        let mut header = Vec::with_capacity(8);
        let mut sha1 = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
        loop {
            rdt_share::progress::check().map_err(|e| fail(&e))?;
            let n = body.read(&mut buf).map_err(|e| fail(&e))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_MSU {
                return Err(fail(&format!("download exceeds the {} GiB limit", MAX_MSU >> 30)));
            }
            if header.len() < 8 {
                let take = (8 - header.len()).min(n);
                header.extend_from_slice(&buf[..take]);
            }
            sha1.update(&buf[..n]);
            file.write_all(&buf[..n]).map_err(|e| fail(&e))?;
        }
        if !(header.starts_with(b"MSCF") || header.starts_with(b"MSWIM\0\0\0")) {
            return Err(fail(&"downloaded file is not a CAB/MSU or WIM package"));
        }
        if let Some(expected) = dest.file_name().and_then(|n| n.to_str()).and_then(expected_sha1) {
            let actual: String = sha1.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(fail(&format!("SHA-1 mismatch: expected {expected}, got {actual}")));
            }
        }
        rdt_share::progress::check().map_err(|e| fail(&e))?;
        file.sync_all().map_err(|e| fail(&e))?;
        drop(file);
        std::fs::rename(&part, dest).map_err(|e| fail(&e))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str =
        "https://support.microsoft.com/en-us/servicing/os/windows-11/2025/07/windows-11-version-25h2-update-history";

    fn nav(href: &str, title: &str) -> String {
        format!(r#"<li><a href="{href}" class="learnRenderLeftNavLink" data-bi-slot="1">{title}</a></li>"#)
    }

    #[test]
    fn lists_releases_once_with_their_builds_and_resolved_links() {
        let html = [
            nav(
                "../../2026/12/kb5143899-update",
                "December 11, 2026—KB5143899 (OS Builds 26300.10253, 26200.10253 and 26100.10253) Out-of-band",
            ),
            nav(
                "../../2026/11/kb5132057-update",
                "November 19, 2026—KB5132057 (OS Builds 26300.10075 and 26200.10075) Preview",
            ),
            nav(
                "../../2024/09/windows-11-version-24h2-update-history",
                "Windows 11, version 24H2",
            ),
            nav(
                "../../2026/12/kb5143899-update",
                "December 11, 2026—KB5143899 (OS Builds 26300.10253, 26200.10253 and 26100.10253) Out-of-band",
            ),
            nav(
                "../../../hotpatch/windows-server-2025/2026/kb5143994-windows-server-2025-security-update",
                "December 14, 2026—Hotpatch KB5143994 (OS Build 26100.33923) Out-of-band",
            ),
            r#"<a href="/x" class="other">KB1 (OS Build 1.2)</a>"#.to_string(),
        ]
        .concat();
        let list = releases(&html, BASE);
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].kb, "KB5143899");
        assert_eq!(list[0].builds, vec![(26300, 10253), (26200, 10253), (26100, 10253)]);
        assert_eq!(
            list[0].url,
            "https://support.microsoft.com/en-us/servicing/os/windows-11/2026/12/kb5143899-update"
        );
        assert!(!list[0].preview && list[1].preview);
    }

    #[test]
    fn picks_the_newest_release_past_the_image_and_skips_previews() {
        let r = |kb: &str, builds: Vec<(u32, u32)>, preview| Release {
            kb: kb.into(),
            title: String::new(),
            url: String::new(),
            builds,
            preview,
        };
        let list = vec![
            r("KB3", vec![(26300, 10253), (26200, 10253)], false),
            r("KB4", vec![(26300, 10300)], true),
            r("KB1", vec![(26300, 9457)], false),
            r("KB2", vec![(22631, 5000)], false),
        ];
        assert_eq!(newest_for(&list, 26300, 9457).map(|r| r.kb.as_str()), Some("KB3"));
        assert_eq!(
            newest_for(&list, 26300, 10253),
            None,
            "an image at the newest revision is current"
        );
        assert_eq!(
            newest_for(&list, 19045, 1),
            None,
            "a build no release covers has nothing to install"
        );
    }

    #[test]
    fn finds_the_msu_files_of_one_architecture() {
        let html = r#"<td><a href="https://catalog.sf.dl.delivery.mp.microsoft.com/f/a/public/windows11.0-kb5043080-x64_95.msu">a</a></td>
            <a href="https://catalog.sf.dl.delivery.mp.microsoft.com/f/b/public/windows11.0-kb5143899-x64_d8.msu">b</a>
            <a href="https://catalog.sf.dl.delivery.mp.microsoft.com/f/c/public/windows11.0-kb5143899-arm64_80.msu">c</a>
            <a href="https://catalog.sf.dl.delivery.mp.microsoft.com/f/b/public/windows11.0-kb5143899-x64_d8.msu">again</a>
            <a href="https://example.com/windows11.0-kb1-x64_1.msu">elsewhere</a>"#;
        let x64 = msu_links(html, "x64");
        assert_eq!(x64.len(), 2, "{x64:?}");
        assert!(x64[0].ends_with("kb5043080-x64_95.msu") && x64[1].ends_with("kb5143899-x64_d8.msu"));
        assert_eq!(msu_links(html, "arm64").len(), 1);
        assert_eq!(msu_name(&x64[1]), Some("windows11.0-kb5143899-x64_d8.msu"));
        assert_eq!(msu_name("https://x/a%2F..%5Cevil.msu"), None, "only plain file names");
    }

    #[test]
    fn resolves_relative_links() {
        assert_eq!(resolve(BASE, "/en-us/a"), "https://support.microsoft.com/en-us/a");
        assert_eq!(
            resolve(BASE, "//support.microsoft.com/en-us/b"),
            "https://support.microsoft.com/en-us/b"
        );
        assert_eq!(
            resolve(BASE, "kb1"),
            "https://support.microsoft.com/en-us/servicing/os/windows-11/2025/07/kb1"
        );
        assert_eq!(resolve(BASE, "https://x/y"), "https://x/y");
        assert_eq!(attr(r#"data-href="bad" href="good""#, "href"), Some("good"));
        assert!(!host_allowed("https://evil.com/x", UPDATE_HOSTS));
        assert!(!host_allowed("https://support.microsoft.com@evil.com/x", UPDATE_HOSTS));
        assert!(host_allowed("https://support.microsoft.com/x", UPDATE_HOSTS));
    }
}
