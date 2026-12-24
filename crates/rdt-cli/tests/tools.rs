//! The commands that look after a share, as somebody types them: output and exit codes.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn rdt(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rdt")).args(args).output().unwrap()
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

fn seed(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// A share with one application that has no source, and one folder nobody names.
fn share() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("share");
    seed(
        &share,
        &[
            (
                "Control/CustomSettings.ini",
                "[Settings]\nPriority=Default\n[Default]\nTaskSequenceID=\nAdminPassword=sample-value\n",
            ),
            (
                "Control/Applications.xml",
                r#"<applications><application guid="{1}"><Name>Tool</Name><Source>.\Applications\Tool</Source><CommandLine>setup.exe</CommandLine></application></applications>"#,
            ),
            ("Applications/Old/setup.exe", "MZ"),
        ],
    );
    let path = share.to_str().unwrap().to_string();
    (dir, path)
}

#[test]
fn check_tells_by_its_exit_code() {
    let (dir, share) = share();
    let good = rdt(&["check", &share]);
    assert_eq!(good.status.code(), Some(0), "{}", text(&good));
    assert!(text(&good).contains("0 error(s), 0 warning(s)"));

    let cases = dir.path().join("cases.json");
    fs::write(
        &cases,
        r#"[{"name":"a","expect":{"AdminPassword":"other"}},{"name":"b","expect":{"JoinDomain":null}}]"#,
    )
    .unwrap();
    let cases = cases.to_str().unwrap();
    let failed = rdt(&["check", &share, "--cases", cases]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(text(&failed).contains("1 of 2 test case(s) passed") && !text(&failed).contains("sample-value"));
    let json = rdt(&["check", &share, "--cases", cases, "--json"]);
    assert!(String::from_utf8(json.stdout).unwrap().trim_start().starts_with('['));

    for wrong in [
        &["check"][..],
        &["check", "no-such-share"],
        &["check", &share, "--cases", "no-such-file.json"],
        &["check", &share, "--cases"],
        &["check", &share, "--account", "x"],
        &["import", "nothing", &share],
    ] {
        let output = rdt(wrong);
        assert_eq!(output.status.code(), Some(2), "{wrong:?}: {}", text(&output));
        assert!(text(&output).contains("usage: rdt "), "{wrong:?}");
    }
    let rules = rdt(&["check", "rules"]);
    assert!(rules.status.success() && text(&rules).contains("missing-restart (error)"));
}

#[test]
fn doctor_finds_what_check_does_not() {
    let (_dir, share) = share();
    let output = rdt(&["doctor", &share, "--no-rights"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output)
        .contains(r"application 'Tool': Its source folder Applications\Tool does not exist [source-missing]"));
}

#[test]
fn cleanup_backup_and_restore_ask_before_they_change_something() {
    let (dir, share) = share();
    let old = dir.path().join("share/Applications/Old/setup.exe");
    let output = rdt(&["storage", &share]);
    assert!(output.status.success() && text(&output).contains(r"Applications\Old"));

    let file = dir.path().join("backup.zip");
    let file = file.to_str().unwrap();
    let output = rdt(&["backup", &share, file]);
    assert!(
        output.status.success() && text(&output).contains("passwords"),
        "{}",
        text(&output)
    );

    let output = rdt(&["cleanup", &share, "--idle-hours", "0"]);
    assert!(text(&output).contains("Nothing was moved") && old.is_file());
    let output = rdt(&["cleanup", &share, "--idle-hours", "0", "--yes"]);
    assert!(output.status.success() && !old.exists(), "{}", text(&output));
    let output = rdt(&["cleanup", "list", &share]);
    let id = text(&output).split_whitespace().next().unwrap().to_string();
    assert!(rdt(&["cleanup", "restore", &share, &id]).status.success() && old.is_file());
    assert_eq!(rdt(&["cleanup", "purge", &share]).status.code(), Some(2));
    assert_eq!(
        rdt(&["cleanup", "purge", &share, "--older-than", "0", "--yes"])
            .status
            .code(),
        Some(1)
    );

    let rules = dir.path().join("share/Control/CustomSettings.ini");
    fs::write(&rules, "broken").unwrap();
    let output = rdt(&["restore", file, &share]);
    assert!(
        text(&output).contains("replace Control/CustomSettings.ini") && text(&output).contains("Nothing was written")
    );
    assert_eq!(fs::read_to_string(&rules).unwrap(), "broken");
    assert!(rdt(&["restore", file, &share, "--yes"]).status.success());
    assert!(fs::read_to_string(&rules).unwrap().contains("Priority=Default"));
}

#[test]
fn an_mdt_share_is_analyzed_before_anything_is_copied() {
    let (dir, old) = share();
    let new = dir.path().join("new");
    seed(&new, &[("Control/CustomSettings.ini", "")]);
    seed(Path::new(&old), &[("Applications/Tool/setup.exe", "MZ")]);
    let new_text = new.to_str().unwrap();
    let output = rdt(&["import", "mdt", &old, new_text]);
    assert!(
        output.status.success() && text(&output).contains("application:1"),
        "{}",
        text(&output)
    );
    assert!(!new.join("Applications").exists());
    let output = rdt(&["import", "mdt", &old, new_text, "--yes", "--only", "applications"]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(new.join("Applications/Tool/setup.exe").is_file() && !text(&output).contains("sample-value"));
    assert!(fs::read_to_string(new.join("Control/CustomSettings.ini"))
        .unwrap()
        .is_empty());
}
