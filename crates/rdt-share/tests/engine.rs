//! Runs the PowerShell 7 target-engine test script from the workspace test
//! run when `pwsh` is installed. Skips (passes) on hosts without PowerShell 7.

use std::path::PathBuf;
use std::process::Command;

#[test]
fn powershell_engine_tests_pass() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("powershell")
        .join("engine")
        .join("tests")
        .join("Rdt.Tests.ps1");

    let output = match Command::new("pwsh").args(["-NoProfile", "-File"]).arg(&script).output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("pwsh not found; skipping PowerShell engine tests");
            return;
        }
        Err(e) => panic!("failed to run pwsh: {e}"),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "PowerShell engine tests failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("passed, 0 failed"),
        "unexpected PowerShell engine test summary:\n{stdout}\n{stderr}"
    );
}
