//! Which Windows an image is and where its updates are: Windows 11 and Windows Server 2019, 2022, 23H2 and 2025.
//!
//! Client and server share build numbers but not updates: 26100 is Windows 11 24H2 and Server 2025, with different
//! revisions. The release pages of Windows 11 24H2 and later and of Server 2025 link their files. For the others,
//! and for .NET Framework, the Microsoft Update Catalog has them.
//! shortcut: reads HTML, as [`crate::update_catalog`] does, because the catalog has no API.

use std::io::Read;

use crate::update_catalog::{decode, get_https, msu_name, Release, HISTORY_URL};

const SERVER_HISTORY: &str =
    "https://support.microsoft.com/en-us/servicing/os/windows-server/2024/10/windows-server-2025-update-history";
const SERVER_2019_HISTORY: &str = "https://support.microsoft.com/en-us/servicing/os/windows-10/2020/11/windows-10-and-windows-server-2019-update-history";
const CATALOG: &str = "https://www.catalog.update.microsoft.com";
const CATALOG_HOSTS: &[&str] = &["www.catalog.update.microsoft.com", "catalog.update.microsoft.com"];
const MAX_PAGE: u64 = 8 << 20;

#[derive(Debug, PartialEq, Eq)]
pub struct Product {
    pub name: &'static str,
    pub server: bool,
    pub build: u32,
    /// A page whose navigation lists all releases of this product.
    pub history: &'static str,
    /// How the catalog names it, in lower case and without commas.
    words: &'static str,
}

impl Product {
    /// Whether an old image needs other updates before the newest one. From build 26100 on, the update comes with
    /// its checkpoint updates and DISM adds what is missing. The advice on those pages is for running PCs.
    pub fn asks_first(&self) -> bool {
        self.build < 26100
    }
}

const fn client(name: &'static str, build: u32, words: &'static str) -> Product {
    Product {
        name,
        server: false,
        build,
        history: HISTORY_URL,
        words,
    }
}

const fn server(name: &'static str, build: u32, history: &'static str, words: &'static str) -> Product {
    Product {
        name,
        server: true,
        build,
        history,
        words,
    }
}

static PRODUCTS: [Product; 11] = [
    client("Windows 11 21H2", 22000, "windows 11 for"),
    client("Windows 11 22H2", 22621, "windows 11 version 22h2 for"),
    client("Windows 11 23H2", 22631, "windows 11 version 23h2 for"),
    client("Windows 11 24H2", 26100, "windows 11 version 24h2 for"),
    client("Windows 11 25H2", 26200, "windows 11 version 25h2 for"),
    client("Windows 11 26H2", 26300, "windows 11 version 26h2 for"),
    client("Windows 11 26H1", 28000, "windows 11 version 26h1 for"),
    server(
        "Windows Server 2019",
        17763,
        SERVER_2019_HISTORY,
        "windows server 2019 for",
    ),
    server(
        "Windows Server 2022",
        20348,
        SERVER_HISTORY,
        "server operating system version 21h2 for",
    ),
    server(
        "Windows Server 23H2",
        25398,
        SERVER_HISTORY,
        "server operating system version 23h2 for",
    ),
    server(
        "Windows Server 2025",
        26100,
        SERVER_HISTORY,
        "server operating system version 24h2 for",
    ),
];

/// `installation` as the image says it: `Client`, `Server` or `Server Core`. Empty counts as a client.
pub fn product(build: u32, installation: &str) -> Option<&'static Product> {
    let server = installation.to_ascii_lowercase().starts_with("server");
    PRODUCTS.iter().find(|p| p.build == build && p.server == server)
}

/// The name for an image whose updates nobody here knows.
pub fn unsupported(build: u32, installation: &str) -> String {
    let kind = if installation.is_empty() {
        "Windows"
    } else {
        installation
    };
    format!("build {build} ({kind}) is not Windows 11 or Windows Server 2019, 2022, 23H2 or 2025, left as it is")
}

/// An update in the catalog's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: String,
    pub title: String,
}

/// The updates on a result page of the catalog.
pub fn results(html: &str) -> Vec<Found> {
    let mut found = Vec::new();
    for part in html.split("<a id='").skip(1) {
        let Some((id, rest)) = part.split_once("_link'") else {
            continue;
        };
        let plain = id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        let title = rest.split_once('>').and_then(|(_, text)| text.split("</a>").next());
        if let (true, Some(title)) = (plain, title) {
            found.push(Found {
                id: id.into(),
                title: decode(title),
            });
        }
    }
    found
}

/// The .msu files in the answer of the catalog's download window.
pub fn files(html: &str) -> Vec<String> {
    let mut links: Vec<String> = Vec::new();
    for line in html.lines() {
        let line = line.trim();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if !(name.starts_with("downloadInformation[") && name.trim_end().ends_with("].url")) {
            continue;
        }
        let url = value.trim().trim_end_matches(';').trim_matches('\'').to_string();
        if msu_name(&url).is_some() && !links.contains(&url) {
            links.push(url);
        }
    }
    links
}

/// Whether the title of an update names this product and processor.
fn is_for(title: &str, product: &Product, arch: &str) -> bool {
    let plain = title.to_ascii_lowercase().replace(',', "");
    plain.contains(&format!("{} {}", product.words, arch.to_ascii_lowercase()))
}

/// The entry for `kb` among the results of a search for it.
pub fn pick<'a>(found: &'a [Found], kb: &str, product: &Product, arch: &str) -> Option<&'a Found> {
    let kb = format!("({})", kb.to_ascii_uppercase());
    found
        .iter()
        .find(|f| f.title.to_ascii_uppercase().contains(&kb) && is_for(&f.title, product, arch))
}

/// What to search for to find the .NET Framework updates of a product.
pub fn dotnet_query(product: &Product, arch: &str) -> String {
    let words = product.words.trim_end_matches(" for");
    format!("Cumulative Update .NET Framework {words} {arch}")
}

fn kb_of(title: &str) -> Option<String> {
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| w.len() > 2 && w[..2].eq_ignore_ascii_case("KB") && w[2..].bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_ascii_uppercase)
}

/// The newest .NET Framework update, with its KB. Of one month the one for the most versions counts: it brings a
/// file for each, and DISM takes the one that fits.
pub fn newest_dotnet<'a>(found: &'a [Found], product: &Product, arch: &str) -> Option<(&'a Found, String)> {
    let versions = |title: &str| {
        let list = title.split(" for ").nth(1).unwrap_or_default();
        list.split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .filter(|word| word.contains('.') && word.len() > 1)
            .count()
    };
    found
        .iter()
        .filter(|f| f.title.contains("Cumulative Update for .NET Framework") && is_for(&f.title, product, arch))
        // The titles begin with the month: "2026-12 Cumulative Update for ...".
        .max_by_key(|f| (f.title.get(..7).unwrap_or_default().to_string(), versions(&f.title)))
        .and_then(|f| Some((f, kb_of(&f.title)?)))
}

/// What must be in the image before this release goes in, in the words of its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Needed {
    pub kb: String,
    /// A servicing stack update on its own. Nothing in the image file tells whether it is in.
    pub stack: bool,
}

fn text_of(html: &str) -> String {
    let mut text = String::with_capacity(html.len() / 4);
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if tag => {}
            c if c.is_whitespace() => {
                if !text.ends_with(' ') {
                    text.push(' ');
                }
            }
            c => text.push(c),
        }
    }
    decode(&text)
}

/// Updates that a release page asks for first. Each is named once.
pub fn prerequisites(html: &str, own: &str) -> Vec<Needed> {
    /// The beginnings of the sentences that name them, and how much of the sentence is looked at.
    const PHRASES: [(&str, bool); 4] = [
        ("must have the Windows update released on or after", false),
        ("your image includes", false),
        ("image includes a Windows update", false),
        ("must install the", true),
    ];
    const SENTENCE: usize = 160;
    let text = text_of(html);
    let mut found: Vec<Needed> = Vec::new();
    for (phrase, install) in PHRASES {
        for (at, _) in text.match_indices(phrase) {
            let rest = &text[at + phrase.len()..];
            let end = rest.char_indices().nth(SENTENCE).map_or(rest.len(), |(i, _)| i);
            let sentence = &rest[..end];
            let Some(kb) = kb_of(sentence) else { continue };
            let before = &sentence[..sentence.to_ascii_uppercase().find(&kb).unwrap_or(0)];
            let stack = before.contains("SSU") || before.contains("ervicing stack");
            // "must install the" also begins other advice. Only a servicing stack update is meant here.
            if (install && !stack) || kb.eq_ignore_ascii_case(own) || found.iter().any(|n| n.kb == kb) {
                continue;
            }
            found.push(Needed { kb, stack });
        }
    }
    found
}

/// The oldest of the needed releases that the image already has, or not: only those past `revision` are missing.
pub fn missing<'a>(needed: &[Needed], releases: &'a [Release], build: u32, revision: u32) -> Vec<&'a Release> {
    let mut list: Vec<(u32, &Release)> = needed
        .iter()
        .filter_map(|n| releases.iter().find(|r| r.kb == n.kb))
        .filter_map(|r| Some((r.revision(build)?, r)))
        .filter(|(brings, _)| *brings > revision)
        .collect();
    list.sort_by_key(|(brings, _)| *brings);
    list.into_iter().map(|(_, r)| r).collect()
}

fn read(mut response: ureq::http::Response<ureq::Body>, what: &str) -> Result<String, String> {
    let mut text = String::new();
    response
        .body_mut()
        .with_config()
        .limit(MAX_PAGE)
        .reader()
        .read_to_string(&mut text)
        .map_err(|e| format!("{what}: {e}"))?;
    Ok(text)
}

const AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) rdt";

/// The result page of the catalog for `query`.
pub fn search(query: &str) -> Result<String, String> {
    let query: String = query
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect();
    let url = format!("{CATALOG}/Search.aspx?q={query}");
    read(get_https(&url, CATALOG_HOSTS, Some(AGENT), 120, 60)?, &url)
}

/// The download window of the catalog for one update.
pub fn details(id: &str) -> Result<String, String> {
    let url = format!("{CATALOG}/DownloadDialog.aspx");
    if id.len() != 36 || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(format!("{url}: '{id}' is no update"));
    }
    let list = format!(r#"[{{"size":0,"languages":"","uidInfo":"{id}","updateID":"{id}"}}]"#);
    let response = ureq::post(&url)
        .header("User-Agent", AGENT)
        .config()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(120)))
        .build()
        .send_form([("updateIDs", list.as_str())])
        .map_err(|e| format!("{url}: {e}"))?;
    read(response, &url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_catalog::{newest_for, releases};

    // Cut from pages of December 2026: only the lines that are read here.
    const SERVER_NAV: &str = include_str!("../tests/data/updates/server-history.html");
    const SERVER_2019_NAV: &str = include_str!("../tests/data/updates/server-2019-history.html");
    const PAGE_2022: &str = include_str!("../tests/data/updates/server-2022-release.html");
    const PAGE_2022_JULY: &str = include_str!("../tests/data/updates/server-2022-july-2025.html");
    const PAGE_2019_JULY: &str = include_str!("../tests/data/updates/server-2019-july-2025.html");
    const FOUND_2019: &str = include_str!("../tests/data/updates/catalog-kb5143582.html");
    const FOUND_DOTNET: &str = include_str!("../tests/data/updates/catalog-dotnet.html");
    const DIALOG: &str = include_str!("../tests/data/updates/catalog-files.html");

    #[test]
    fn client_and_server_of_one_build_have_their_own_releases() {
        assert_eq!(product(26100, "Client").unwrap().name, "Windows 11 24H2");
        assert_eq!(product(26100, "Server Core").unwrap().name, "Windows Server 2025");
        assert_eq!(product(17763, "Client"), None);
        assert_eq!(product(19045, ""), None);
        assert!(product(20348, "Server").unwrap().asks_first() && !product(26300, "").unwrap().asks_first());
        let list = releases(SERVER_NAV, SERVER_HISTORY);
        let newest = |build| newest_for(&list, build, 1).unwrap();
        assert_eq!(newest(26100).kb, "KB5143580");
        assert_eq!(newest(26100).revision(26100), Some(34034));
        assert_eq!(newest(20348).kb, "KB5143584");
        assert_eq!(newest(25398).kb, "KB5087541");
        assert!(newest(26100).url.contains("/windows-server/2026/12/kb5143580"));
        // "KB5087539(OS Build ...)" without a space.
        assert!(list
            .iter()
            .any(|r| r.kb == "KB5087539" && r.revision(26100) == Some(32860)));
        let list = releases(SERVER_2019_NAV, SERVER_2019_HISTORY);
        assert_eq!(newest_for(&list, 17763, 1).unwrap().kb, "KB5143582");
    }

    #[test]
    fn the_catalog_entry_is_the_one_for_the_product_and_processor() {
        let found = results(FOUND_2019);
        assert_eq!(found.len(), 3, "{found:?}");
        let server = product(17763, "Server").unwrap();
        let entry = pick(&found, "KB5143582", server, "x64").unwrap();
        assert_eq!(entry.id, "2d034742-616e-4b29-a796-d9df05571ffc");
        assert_eq!(pick(&found, "KB5143582", server, "arm64"), None);
        assert_eq!(pick(&found, "KB1", server, "x64"), None);
        assert_eq!(
            pick(&found, "KB5143582", product(20348, "Server").unwrap(), "x64"),
            None
        );
        assert_eq!(
            files(DIALOG),
            [
                "https://catalog.s.download.windowsupdate.com/c/msdownload/update/software/secu/2026/12/windows10.0-kb5137284-x64-ndp481_5c0042077c156198fe75e13ab56d5e8fdb854723.msu",
                "https://catalog.s.download.windowsupdate.com/c/msdownload/update/software/secu/2026/12/windows10.0-kb5137287-x64-ndp48_f158b8233dc919e1e05eee762672afcd5d8b2904.msu",
            ]
        );
        assert!(files("downloadInformation[0].files[0].url = 'https://x/a.exe';").is_empty());
    }

    #[test]
    fn the_newest_dotnet_update_for_most_versions_is_taken() {
        let found = results(FOUND_DOTNET);
        let server = product(20348, "Server").unwrap();
        let (entry, kb) = newest_dotnet(&found, server, "x64").unwrap();
        assert_eq!(kb, "KB5139776", "{}", entry.title);
        // Previews are never installed.
        let (_, kb) = newest_dotnet(&found, product(26200, "Client").unwrap(), "x64").unwrap();
        assert_eq!(kb, "KB5137282");
        assert_eq!(newest_dotnet(&found, product(26200, "Client").unwrap(), "arm64"), None);
        assert!(dotnet_query(server, "x64").ends_with("server operating system version 21h2 x64"));
    }

    #[test]
    fn a_release_page_names_what_must_be_there_first() {
        let kbs = |html: &str| {
            let list = prerequisites(html, "KB0");
            list.iter().map(|n| (n.kb.clone(), n.stack)).collect::<Vec<_>>()
        };
        assert_eq!(
            kbs(PAGE_2022),
            [("KB5062572".into(), false), ("KB5030216".into(), false)]
        );
        assert_eq!(kbs(PAGE_2022_JULY), [("KB5030216".into(), false)]);
        assert_eq!(kbs(PAGE_2019_JULY), [("KB5005112".into(), true)]);
        assert!(prerequisites(PAGE_2022_JULY, "KB5030216").is_empty());
        assert!(prerequisites("<p>You must install the app KB1234</p>", "").is_empty());

        // An image of 2021 gets both, oldest first. One of August 2025 gets none.
        let list = releases(SERVER_NAV, SERVER_HISTORY);
        let needed = prerequisites(PAGE_2022, "KB5143584");
        let names = |revision| {
            let list = missing(&needed, &list, 20348, revision);
            list.iter().map(|r| r.kb.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(169), ["KB5030216", "KB5062572"]);
        assert_eq!(names(2000), ["KB5062572"]);
        assert!(names(3932).is_empty());
    }
}
