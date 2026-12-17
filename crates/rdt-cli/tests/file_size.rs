//! Tripwire against monolith files: when this fails, split the file by job
//! (one catalog, one command group, one page), not into arbitrary halves.

use std::path::Path;

const MAX_LINES: usize = 1000;

fn check(dir: &Path, too_long: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" && name != "target" {
                check(&path, too_long);
            }
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("rs" | "ps1" | "psm1" | "js")
        ) {
            let lines = std::fs::read_to_string(&path).map(|t| t.lines().count()).unwrap_or(0);
            if lines > MAX_LINES {
                too_long.push(format!("{} ({lines} lines)", path.display()));
            }
        }
    }
}

#[test]
fn no_source_file_is_a_monolith() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut too_long = Vec::new();
    check(&root.join("crates"), &mut too_long);
    check(&root.join("powershell"), &mut too_long);
    assert!(
        too_long.is_empty(),
        "over {MAX_LINES} lines, split by job: {too_long:#?}"
    );
}
