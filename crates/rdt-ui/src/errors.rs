//! Plain explanations for error codes. The table is the engine's own file, so that the PC and the
//! server say the same: `powershell/engine/Rdt/ErrorCodes.json`, looked up like `ErrorCodes.ps1`.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

const TABLE: &str = include_str!("../../../powershell/engine/Rdt/ErrorCodes.json");
/// Tools whose small codes mean something else than those of Windows.
const OWN_CODES: &[&str] = &["robocopy", "bcdboot", "diskpart", "dell", "hp", "lenovo", "rdt"];

#[derive(Deserialize)]
struct Entry {
    source: String,
    codes: Vec<String>,
    cause: String,
    action: String,
}

#[derive(Deserialize)]
struct Table {
    sources: HashMap<String, String>,
    codes: Vec<Entry>,
}

/// What failed on a PC, as the console shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Failure {
    /// The code as the log shows it: decimal up to 65535, else hexadecimal.
    pub code: String,
    /// The program it comes from, or empty.
    pub source: String,
    pub cause: String,
    pub action: String,
    /// The PC asks a technician what to do. Its deployment has not ended.
    pub waiting: bool,
}

fn table() -> &'static Table {
    static CELL: OnceLock<Table> = OnceLock::new();
    CELL.get_or_init(|| serde_json::from_str(TABLE).expect("ErrorCodes.json is checked by a test"))
}

/// The normal form of a code, or `None` for something that is no 32-bit number.
fn normal(code: &str) -> Option<String> {
    let code = code.trim();
    let number = match code.strip_prefix("0x").or_else(|| code.strip_prefix("0X")) {
        Some(hex) => i64::from(u32::from_str_radix(hex, 16).ok()?),
        None => code.parse::<i64>().ok()?,
    };
    let number = match number {
        n if n < i64::from(i32::MIN) || n > i64::from(u32::MAX) => return None,
        n if n < 0 => n + (1 << 32),
        n => n,
    };
    Some(if number <= 65535 {
        number.to_string()
    } else {
        format!("0x{number:08X}")
    })
}

fn find(source: &str, code: &str) -> Option<&'static Entry> {
    let packed = code
        .strip_prefix("0x8007")
        .and_then(|low| u32::from_str_radix(low, 16).ok())
        .map(|n| n.to_string());
    let plain = packed.as_deref().unwrap_or(code);
    let entry = |source: &str, code: &str| {
        table()
            .codes
            .iter()
            .find(|e| e.source == source && e.codes.iter().any(|c| c == code))
    };
    let mut found = entry(source, code).or_else(|| entry(source, plain));
    let hex = code.starts_with("0x");
    let windows = if OWN_CODES.contains(&source) {
        hex
    } else {
        // Many programs return 1 or 2 for anything: only codes nobody uses by chance explain an unknown one.
        table().sources.contains_key(source) || hex || plain.parse::<u32>().is_ok_and(|n| n >= 1000)
    };
    if windows {
        found = found
            .or_else(|| entry("windows", code))
            .or_else(|| entry("windows", plain));
        if !OWN_CODES.contains(&source) {
            found = found.or_else(|| entry("msiexec", plain));
        }
    }
    found.or_else(|| entry(source, "*"))
}

/// The code of `source` (a key of `sources`, anything else counts as unknown) with its explanation, or
/// `None` for no code at all. Without a known explanation cause and action stay empty.
pub fn explain(source: &str, code: &str) -> Option<Failure> {
    let code = normal(code).filter(|c| c != "0")?;
    let known = table().sources.get(source);
    let entry = find(if known.is_some() { source } else { "" }, &code);
    Some(Failure {
        source: known.cloned().unwrap_or_default(),
        cause: entry.map(|e| e.cause.clone()).unwrap_or_default(),
        action: entry.map(|e| e.action.clone()).unwrap_or_default(),
        waiting: false,
        code,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cause(source: &str, code: &str) -> String {
        explain(source, code)
            .map(|f| format!("{}: {}", f.code, f.cause))
            .unwrap_or_default()
    }

    #[test]
    fn the_table_is_complete_and_agrees_with_the_engine() {
        for entry in &table().codes {
            assert!(table().sources.contains_key(&entry.source), "{}", entry.source);
            assert!(!entry.cause.is_empty() && !entry.action.is_empty());
        }
        // The same cases as tests/Recovery.Features.ps1.
        assert!(cause("winget", "-1978335215").starts_with("0x8A150011: The downloaded file"));
        assert!(cause("dism", "0x80070005").starts_with("0x80070005: Access was denied"));
        assert!(cause("msiexec", "1618").starts_with("1618: Another installation"));
        assert!(cause("bcdboot", "193").contains("boot files could not be written"));
        assert!(cause("", "1603").starts_with("1603: The installer failed"));
        assert_eq!(cause("", "5"), "5: ");
        assert_eq!(cause("robocopy", "32"), "32: ");
        assert_eq!(cause("dism", "0"), "");
    }

    #[test]
    fn reports_from_the_network_cannot_confuse_it() {
        assert_eq!(explain("dism", "<b>1</b>"), None);
        assert_eq!(explain("dism", "99999999999"), None);
        let odd = explain("<script>", "1603").unwrap();
        assert_eq!(odd.source, "", "only a known source is shown");
    }
}
