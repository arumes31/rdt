use std::process::Command;

#[test]
fn settings_diagnostics_mask_secrets_and_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let ini = dir.path().join("CustomSettings.ini");
    let settings = [
        "[Settings]",
        "Priority=Default",
        "[Default]",
        "UserDataKey=sentinel-key",
        "Echo=%UserDataKey%",
        "AdminPassword=sentinel-123",
        "SkipAdminPassword=YES",
        "SkipProductKey=NO",
        "Make=LENOVO",
        "Alias=%InheritedPassword%",
        "Host=%AuditHost%",
    ];
    std::fs::write(&ini, format!("\u{feff}{}", settings.join("\n"))).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_rdt"))
        .args(["settings", "resolve"])
        .arg(ini)
        .env("AuditHost", "workstation")
        .env("InheritedPassword", "%CredentialValue%")
        .env("CredentialValue", "sentinel-env")
        .output()
        .unwrap();
    assert!(result.status.success());
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(!text.contains("sentinel-") && !String::from_utf8_lossy(&result.stderr).contains("sentinel-"));
    assert!(text.contains("alias=[redacted]") && text.contains("echo=[redacted]") && text.contains("host=workstation"));
    assert!(
        text.contains("make=LENOVO") && text.contains("skipadminpassword=YES") && text.contains("skipproductkey=NO")
    );
}

#[test]
fn flag_parser_rejects_missing_duplicate_and_wrong_subcommand_flags() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let result = Command::new(env!("CARGO_BIN_EXE_rdt"))
        .args(["media", "update"])
        .arg(dir.path())
        .arg(&media)
        .arg("--profile")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("--profile requires"));
    assert!(!media.exists());

    let wrong = Command::new(env!("CARGO_BIN_EXE_rdt"))
        .args(["boot", "base", "base.wim", "--driver", "drv"])
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("does not apply"));

    let dup = Command::new(env!("CARGO_BIN_EXE_rdt"))
        .args(["media", "update"])
        .arg(dir.path())
        .arg(&media)
        .args(["--profile", "A", "--profile", "B"])
        .output()
        .unwrap();
    assert!(!dup.status.success());
    assert!(String::from_utf8_lossy(&dup.stderr).contains("duplicate flag"));

    let pxe = Command::new(env!("CARGO_BIN_EXE_rdt"))
        .args(["pxe", "serve"])
        .arg(dir.path())
        .arg(dir.path().join("pxe"))
        .args(["--boot-wim", "boot.wim", "--server", "10.0.0.1\nbad"])
        .output()
        .unwrap();
    assert!(!pxe.status.success());
    assert!(String::from_utf8_lossy(&pxe.stderr).contains("IPv4"));
}
