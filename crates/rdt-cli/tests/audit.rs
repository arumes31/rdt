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
        "Alias=%InheritedPassword%",
        "Host=%AuditHost%",
    ];
    std::fs::write(&ini, settings.join("\n")).unwrap();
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
}

#[test]
fn missing_profile_never_starts_an_export() {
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
}
