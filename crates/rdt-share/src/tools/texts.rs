//! What a command line or script says: the paths of the share and the files it names, other servers,
//! and passwords written into it. All of it is a reading of plain text, so a finding is a hint.

/// Folders with content that a text can name.
pub const TOPS: [&str; 6] = [
    "applications",
    "packages",
    "operating systems",
    "out-of-box drivers",
    "driverpacks",
    "$oem$",
];
const ROOTS: [&str; 2] = ["%deployroot%", "%deployshare%"];
/// Characters that end a path.
const ENDS: &str = "\"'`<>|:;,()[]{}=&\r\n\t";

/// Names of the share itself, such as `\\deploy01\Deploy$`, in lower case with backslashes.
pub type Roots = Vec<String>;

/// A path of the share that a text names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// Relative to the share, with `/`. Empty: the text builds the whole path itself.
    pub path: String,
    /// The path goes on with a variable: it can be anything below `path`.
    pub open: bool,
    /// Written with the root of the share in front, so it is certainly a path of the share.
    pub rooted: bool,
}

fn separator(c: u8) -> bool {
    c == b'\\' || c == b'/'
}

/// Every path of the share in `text`. `scripts` is where `%SCRIPTROOT%` points.
pub fn mentions(text: &str, roots: &Roots) -> Vec<Mention> {
    // ASCII only: the positions stay those of `text`.
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !text.is_char_boundary(at) {
            at += 1;
            continue;
        }
        let rest = &lower[at..];
        let root = ROOTS
            .iter()
            .copied()
            .chain(roots.iter().map(String::as_str))
            .find(|root| rest.starts_with(root) && bytes.get(at + root.len()).is_some_and(|c| separator(*c)));
        if let Some(root) = root {
            let start = at + root.len() + 1;
            let (mention, end) = path_at(text, start, at);
            found.push(Mention {
                rooted: true,
                ..mention
            });
            at = end.max(start);
            continue;
        }
        if rest.starts_with("%scriptroot%") && bytes.get(at + 12).is_some_and(|c| separator(*c)) {
            let (mention, end) = path_at(text, at + 13, at);
            found.push(Mention {
                path: format!("Scripts/{}", mention.path).trim_end_matches('/').to_string(),
                open: mention.open,
                rooted: true,
            });
            at = end.max(at + 13);
            continue;
        }
        let word = at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || b"_-$".contains(&bytes[at - 1]));
        let top = TOPS
            .iter()
            .find(|top| !word && rest.starts_with(**top) && bytes.get(at + top.len()).is_some_and(|c| separator(*c)));
        if top.is_some() {
            let (mention, end) = path_at(text, at, at);
            found.push(mention);
            at = end.max(at + 1);
            continue;
        }
        at += 1;
    }
    found
}

/// The path that begins at `start`, and where it ends. `from` is where the text before it began.
fn path_at(text: &str, start: usize, from: usize) -> (Mention, usize) {
    let line = text[..from].rfind('\n').map_or(0, |n| n + 1);
    // Unquoted, a path ends at the first space, but not inside "Operating Systems".
    let quoted = ['"', '\'']
        .iter()
        .any(|q| text[line..from].matches(*q).count() % 2 == 1);
    let tail = &text[start..];
    let lower = tail.to_ascii_lowercase();
    let skip = TOPS
        .iter()
        .find(|top| lower.starts_with(**top))
        .map_or(0, |top| top.len());
    let mut end = tail.len();
    let mut open = false;
    for (at, c) in tail.char_indices().filter(|(at, _)| *at >= skip) {
        if "%$*?!".contains(c) {
            // `$` also ends the name of a hidden share or of $OEM$. A variable goes on with a name.
            let next = tail[at + c.len_utf8()..].chars().next();
            if c == '$' && !next.is_some_and(|n| n.is_alphanumeric() || "({_".contains(n)) {
                continue;
            }
            end = at;
            open = true;
            break;
        }
        if ENDS.contains(c) || (c == ' ' && !quoted) {
            end = at;
            // `"...\Applications\" & name`: the script adds the rest.
            open = tail[..at].ends_with(['\\', '/']);
            break;
        }
    }
    let raw = &tail[..end];
    let cut = if open {
        // The last part is only the beginning of a name.
        raw.rfind(['\\', '/']).map_or("", |last| &raw[..last])
    } else {
        raw
    };
    let mention = Mention {
        path: joined(cut),
        open,
        rooted: false,
    };
    (mention, start + end)
}

/// The path with `/`, without empty parts, and with every `..` followed.
pub(super) fn joined(path: &str) -> String {
    let mut parts = Vec::new();
    for part in path.split(['\\', '/']) {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part.trim_end_matches(['.', ' ']));
            parts.pop_if(|part| part.is_empty());
        }
    }
    parts.join("/")
}

/// The words of a command line without their quotes. `NAME="a b"` and `/i"a b"` give two words.
pub fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(q) if c == q => {
                quote = None;
                words.push(std::mem::take(&mut word));
            }
            Some(_) => word.push(c),
            None if c == '"' || (c == '\'' && word.is_empty()) => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                quote = Some(c);
            }
            None if c.is_whitespace() || "&|<>".contains(c) => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            None => word.push(c),
        }
    }
    words.push(word);
    words.retain(|w| !w.trim().is_empty());
    words
}

const SCRIPTS: [&str; 11] = [
    ".ps1", ".cmd", ".bat", ".vbs", ".wsf", ".msi", ".msp", ".msu", ".mst", ".reg", ".msix",
];

/// The files a command line starts or installs: scripts and packages anywhere, a program only at
/// the start of a command.
pub fn files(command: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut first = true;
    for word in words(command) {
        // `cmd /c "install.cmd /q"`: a command inside a word.
        let inner = word.contains(' ') && !ends_like_file(&word);
        let parts = if inner { words(&word) } else { vec![word] };
        for part in parts {
            // `TRANSFORMS=a.mst`
            let part = part.rsplit('=').next().unwrap_or_default().trim();
            let lower = part.to_ascii_lowercase();
            let program = first && lower.ends_with(".exe");
            // `call`, `start` and `cmd /c` come before the program.
            if !matches!(
                lower.as_str(),
                "call" | "start" | "cmd" | "cmd.exe" | "/wait" | "/c" | "/b" | "/d" | ""
            ) {
                first = false;
            }
            if (program || SCRIPTS.iter().any(|ext| lower.ends_with(ext)))
                && !part.starts_with(['/', '-'])
                && !found.iter().any(|known| known.eq_ignore_ascii_case(part))
            {
                found.push(part.to_string());
            }
        }
    }
    found
}

fn ends_like_file(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    lower.ends_with(".exe") || SCRIPTS.iter().any(|ext| lower.ends_with(ext))
}

/// Programs that every Windows has.
pub fn is_system_program(name: &str) -> bool {
    const KNOWN: &[&str] = &[
        "bcdedit",
        "certutil",
        "cmd",
        "cmdkey",
        "cscript",
        "dism",
        "explorer",
        "fsutil",
        "icacls",
        "manage-bde",
        "msiexec",
        "net",
        "netsh",
        "pnputil",
        "powercfg",
        "powershell",
        "pwsh",
        "reg",
        "regedit",
        "regsvr32",
        "robocopy",
        "rundll32",
        "sc",
        "schtasks",
        "shutdown",
        "taskkill",
        "timeout",
        "winget",
        "wscript",
        "wusa",
    ];
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    KNOWN.contains(&name) || matches!(name, "xcopy" | "wmic" | "vssadmin" | "slmgr" | "setx" | "w32tm")
}

/// Servers in UNC paths and in addresses without a domain, with their line numbers.
pub fn servers(text: &str) -> Vec<(usize, String)> {
    let mut found: Vec<(usize, String)> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let mut hosts = Vec::new();
        for (at, _) in line.match_indices("\\\\") {
            let before = line[..at].chars().next_back();
            // `C:\\x` and `HKLM\\x` are escaped backslashes, `\\\\` is in the middle of a run.
            if before.is_some_and(|c| c.is_alphanumeric() || ":\\.)]}*+?".contains(c)) {
                continue;
            }
            let rest = &line[at + 2..];
            let length = host_length(rest);
            let mut after = rest[length..].chars();
            if length > 2 && after.next() == Some('\\') && after.next().is_some_and(|c| c.is_alphanumeric() || c == '_')
            {
                hosts.push(rest[..length].to_string());
            }
        }
        for scheme in ["http://", "https://", "HTTP://", "HTTPS://"] {
            for (at, _) in line.match_indices(scheme) {
                let rest = &line[at + scheme.len()..];
                let host = &rest[..host_length(rest)];
                // A name on the internet is no server that moves with the share.
                if host.len() > 2 && (!host.contains('.') || is_private(host)) {
                    hosts.push(host.to_string());
                }
            }
        }
        for host in hosts {
            let host = host.to_ascii_lowercase();
            if matches!(host.as_str(), "localhost" | "127.0.0.1") || found.iter().any(|(_, known)| *known == host) {
                continue;
            }
            found.push((number + 1, host));
        }
    }
    found
}

fn host_length(text: &str) -> usize {
    text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_'))
        .unwrap_or(text.len())
}

fn is_private(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_private() || ip.is_link_local())
}

const SECRET_WORDS: [&str; 8] = [
    "password", "passwort", "passwd", "kennwort", "pwd", "secret", "apikey", "api_key",
];

/// The lines of a script that hold a password as plain text. Never what it is.
pub fn password_lines(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| line.len() < 4000 && has_password(line))
        .map(|(number, _)| number + 1)
        .collect()
}

fn has_password(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if lower.contains("net use") && lower.contains("/user:") {
        let words = words(&line[lower.find("net use").unwrap_or(0)..]);
        let literal = |w: &&String| {
            !w.starts_with(['/', '\\', '%', '$', '*', '!']) && !w.ends_with(':') && !w.eq_ignore_ascii_case("nul")
        };
        if words.iter().skip(2).filter(literal).count() > 0 {
            return true;
        }
    }
    if let Some(at) = lower.find("convertto-securestring") {
        if lower.contains("-asplaintext") && first_quoted(&line[at..]).is_some_and(is_literal) {
            return true;
        }
    }
    SECRET_WORDS.iter().any(|word| {
        lower
            .match_indices(word)
            .any(|(at, _)| value_after(&line[at + word.len()..], &lower[..at]).is_some_and(is_literal))
    })
}

/// The text in the first pair of quotes.
fn first_quoted(text: &str) -> Option<&str> {
    let start = text.find(['"', '\''])?;
    let quote = text[start..].chars().next()?;
    text[start + 1..].split(quote).next()
}

/// What is assigned to a name that ends in a word for a password.
fn value_after<'a>(rest: &'a str, before: &str) -> Option<&'a str> {
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    let named = rest.trim_start_matches(['"', '\'', ']', ')', '}']);
    let value = named.trim_start();
    let assigned = value
        .strip_prefix(":=")
        .or_else(|| value.strip_prefix('=').filter(|v| !v.starts_with('=')))
        .or_else(|| value.strip_prefix(':'));
    match assigned {
        Some(value) => {
            let value = value.trim_start();
            if value.starts_with(['"', '\'']) {
                return first_quoted(value);
            }
            // Without quotes only a batch file or a switch assigns text.
            let word = before.rsplit(char::is_whitespace).next().unwrap_or_default();
            let batch = before.trim_start().starts_with("set ")
                || before.contains(" set ")
                || word.starts_with(['/', '-'])
                || (word.is_empty() && !before.contains(['$', '(']) && before.trim().is_empty());
            batch.then(|| value.split([' ', '&', '"', '\t']).next().unwrap_or_default())
        }
        // `-Password "text"`
        None if value.len() < named.len() && value.starts_with(['"', '\'']) => {
            let word = before.rsplit(char::is_whitespace).next().unwrap_or_default();
            word.starts_with('-').then(|| first_quoted(value)).flatten()
        }
        None => None,
    }
}

/// Text that could be a password: no variable, no placeholder and no sentence.
fn is_literal(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    lower.len() >= 3
        && !lower.starts_with(['$', '%', '!', '<', '(', '{', '@', '['])
        && !lower.contains("$(")
        && lower.matches(' ').count() < 3
        && !lower.chars().all(|c| "*x.-_#".contains(c))
        && !matches!(
            lower.as_str(),
            "yes" | "no" | "true" | "false" | "null" | "none" | "password" | "empty" | "redacted"
        )
}

/// Scripts Microsoft ships with MDT. The engine has its own for most of them, and what they say is known.
pub fn is_stock_script(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
    if !matches!(
        extension,
        "wsf" | "vbs" | "xml" | "hta" | "xsl" | "ps1" | "psm1" | "ico" | "bmp" | "ini"
    ) {
        return false;
    }
    const STOCK: &[&str] = &[
        "autorun",
        "bdd_autorun",
        "bdd_welcome_enu",
        "compareVersion",
        "credentials_enu",
        "credentials_scripts",
        "deploywiz_admaccounts",
        "deploywiz_admaccounts_admpwd",
        "deploywiz_adminaccounts",
        "deploywiz_applications",
        "deploywiz_bdeinit",
        "deploywiz_bitlocker",
        "deploywiz_computerbackup",
        "deploywiz_computername",
        "deploywiz_definition_enu",
        "deploywiz_deployroot",
        "deploywiz_deploymenttype",
        "deploywiz_initialization",
        "deploywiz_languageui",
        "deploywiz_productkeyvista",
        "deploywiz_ready",
        "deploywiz_roles",
        "deploywiz_selectts",
        "deploywiz_userdata",
        "deploywiz_validation",
        "listofdefaultstouser",
        "litetouch",
        "ltiapply",
        "ltibootstrap",
        "lticleanup",
        "lticopyscripts",
        "ltigetfolder",
        "ltioem",
        "ltisuspend",
        "ltisysprep",
        "nicsettings_definition_enu",
        "opswiz",
        "serverroles",
        "servermanager",
        "summary_definition_enu",
        "summary_scripts",
        "unattend",
        "updateexit",
        "wizard",
        "wizutility",
        "wmicdata",
        "ztiapplications",
        "ztiappxmlgen",
        "ztiauthorizedhcp",
        "ztibackup",
        "ztibcdutility",
        "ztibde",
        "ztibioscheck",
        "zticoalesce",
        "ztidatabase",
        "zticonfigfile",
        "zticonfigure",
        "zticonfiguredhcp",
        "zticonfiguredns",
        "zticonfigureadds",
        "ztidatacollect",
        "ztidiskpart",
        "ztidiskutility",
        "ztidomainjoin",
        "ztidrivers",
        "ztiexecuterunbook",
        "ztigather",
        "ztigroups",
        "ztilangpacksonline",
        "ztilangpacks",
        "ztimovestatestore",
        "ztinextphase",
        "ztinicconfig",
        "ztinicutility",
        "ztiosrole",
        "ztiosrolepre",
        "ztipatches",
        "ztipowershell",
        "ztiprereq",
        "ztisccm",
        "ztisetupproc",
        "ztisetvariable",
        "ztitatoo",
        "ztiuserstate",
        "ztiutility",
        "ztivalidate",
        "ztivhdcreate",
        "ztiwindowsupdate",
        "ztiwinre",
        "ztiwipedisk",
        "ztidisablebdeprotectors",
        "ztioptin",
    ];
    STOCK.iter().any(|known| known.eq_ignore_ascii_case(stem))
        || matches!(
            stem,
            "ztiapplygpopack" | "ztisetuprollback" | "ztimof" | "ztiupgrade" | "ztireleaseprepare"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(text: &str) -> Vec<(String, bool, bool)> {
        mentions(text, &vec![r"\\deploy01\deploy$".into()])
            .into_iter()
            .map(|m| (m.path, m.open, m.rooted))
            .collect()
    }

    #[test]
    fn paths_of_the_share_are_found_with_their_open_end() {
        let one = |text: &str| paths(text).remove(0);
        assert_eq!(
            one(r"msiexec /i %DEPLOYROOT%\Applications\Tool\a.msi /q"),
            ("Applications/Tool/a.msi".into(), false, true)
        );
        assert_eq!(
            one(r#""\\Deploy01\Deploy$\Applications\My Tool\a.msi" /q"#),
            ("Applications/My Tool/a.msi".into(), false, true)
        );
        assert_eq!(
            one(r"copy \\deploy01\Deploy$\Operating Systems\W 11\x c:"),
            ("Operating Systems/W".into(), false, true)
        );
        assert_eq!(one(r"%SCRIPTROOT%\Set.ps1 -x"), ("Scripts/Set.ps1".into(), false, true));
        assert_eq!(
            one("Join-Path $root 'Applications/Tool/sub'"),
            ("Applications/Tool/sub".into(), false, false)
        );
        assert_eq!(
            one(r#""$share\Applications\$name""#),
            ("Applications".into(), true, false)
        );
        assert_eq!(
            one(r"%DEPLOYROOT%\Applications\Model-%Model%\x"),
            ("Applications".into(), true, true)
        );
        assert_eq!(
            one(r#"root & "\Applications\" & name"#),
            ("Applications".into(), true, false)
        );
        assert_eq!(one(r"%DEPLOYROOT%\%Make%\x"), (String::new(), true, true));
        assert_eq!(
            one(r"%DEPLOYROOT%\Applications\Tool\..\Common\.\x.cmd"),
            ("Applications/Common/x.cmd".into(), false, true)
        );
        assert_eq!(one(r"%DEPLOYROOT%\$OEM$\x"), ("$OEM$/x".into(), false, true));
        assert!(paths(r"C:\MyApplications\x and Packages of today").is_empty());
        assert!(paths("ä ö %DEPLOYROOT% ü").is_empty());
    }

    #[test]
    fn a_command_line_gives_the_files_it_needs() {
        assert_eq!(files(r#""setup one.exe" /s /log:x.log"#), ["setup one.exe"]);
        assert_eq!(
            files(r#"msiexec.exe /i "My App.msi" TRANSFORMS="de.mst" /q"#),
            ["msiexec.exe", "My App.msi", "de.mst"]
        );
        assert_eq!(files("msiexec /i app.msi TRANSFORMS=de.mst"), ["app.msi", "de.mst"]);
        assert_eq!(files(r#"cmd /c "install.cmd /q""#), ["install.cmd"]);
        assert_eq!(
            files(r"powershell.exe -File .\a.ps1 -Out b.exe"),
            ["powershell.exe", r".\a.ps1"]
        );
        assert_eq!(files("winget install --id Example.Tool"), Vec::<String>::new());
        assert!(is_system_program("MSIEXEC.exe") && !is_system_program("setup.exe"));
    }

    #[test]
    fn other_servers_are_found_and_escaped_backslashes_are_not() {
        let text = "copy \\\\OLD01\\tools$\\x\r\n$k = 'HKLM:\\\\Software\\\\Example'\n\"C:\\\\Windows\\\\x\"\nif ($x -match '\\\\d+\\\\w') {}\n\\\\%SERVER%\\x \\\\localhost\\c$\nhttp://10.20.0.9/x https://www.example.com/y http://old02:8080/";
        assert_eq!(
            servers(text),
            [(1, "old01".into()), (6, "10.20.0.9".into()), (6, "old02".into())]
        );
    }

    #[test]
    fn plain_passwords_are_found_and_variables_are_not() {
        for line in [
            "$Password = \"sample-value\"",
            "set PASSWORD=sample-value",
            "net use Z: \\\\srv01\\x sample-value /user:EXAMPLE\\svc",
            "New-Thing -Password 'sample-value' -Force",
            "$s = ConvertTo-SecureString 'sample-value' -AsPlainText -Force",
            "\"password\": \"sample-value\",",
            "setup.exe /password:sample-value",
            "strAdminPwd = \"sample-value\"",
        ] {
            assert_eq!(password_lines(line), [1], "{line}");
        }
        for line in [
            "$Password = $env:PW",
            "set PASSWORD=%1",
            "param([string]$Password = '')",
            "if ($Password -eq 'x') {}",
            "Write-Host \"Password: enter it in the next window please\"",
            "$Password = Read-Host 'Password'",
            "net use Z: \\\\srv01\\x %PW% /user:EXAMPLE\\svc",
            "net use Z: \\\\srv01\\x * /user:EXAMPLE\\svc",
            "New-Thing -Password $secret",
            "# The password is never logged",
            "SkipAdminPassword=YES",
            "$secretName = Get-Name",
        ] {
            assert!(password_lines(line).is_empty(), "{line}");
        }
        assert_eq!(password_lines("a\nb\r\nset pwd=sample-value\n"), [3]);
    }

    #[test]
    fn scripts_of_mdt_are_known() {
        assert!(is_stock_script("ZTIGather.wsf") && is_stock_script("LiteTouch.vbs"));
        assert!(!is_stock_script("ZTIOwnThing.wsf") && !is_stock_script("Install.ps1"));
    }
}
