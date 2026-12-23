//! Runs the tests of the PowerShell module for administrators against this build of `rdt serve`, in
//! PowerShell 7 and, on Windows, in Windows PowerShell 5.1. A shell that is not installed is left out.

use std::path::Path;
use std::process::Command;

#[test]
fn the_admin_module_works_with_a_running_server() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../powershell/module/tests/Rdt.Admin.Tests.ps1");
    let shells = if cfg!(windows) {
        &["pwsh", "powershell"][..]
    } else {
        &["pwsh"]
    };
    for shell in shells {
        let mut command = Command::new(shell);
        command.arg("-NoProfile");
        if cfg!(windows) {
            command.args(["-ExecutionPolicy", "Bypass"]);
        }
        if *shell == "powershell" {
            // Started from PowerShell 7, it would find the modules of that one.
            command.env_remove("PSModulePath");
        }
        let output = match command
            .arg("-File")
            .arg(&script)
            .args(["-Rdt", env!("CARGO_BIN_EXE_rdt")])
            .output()
        {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("{shell} not found; skipping it");
                continue;
            }
            Err(error) => panic!("cannot run {shell}: {error}"),
        };
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains(" 0 failed"),
            "{shell}:\n{text}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
