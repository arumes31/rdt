//! `rdt os update`: offline servicing of the share's Windows images.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rdt_share::boot::{Adk, ProcessRunner};
use rdt_share::settings::Platform;

/// The ADK's DISM when installed (it services newer images than the host's), else the host's.
fn dism() -> PathBuf {
    Adk::discover(Platform::X64)
        .map(|adk| adk.dism())
        .filter(|path| path.is_file())
        .unwrap_or_else(|| {
            let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            Path::new(&root).join("System32").join("Dism.exe")
        })
}

pub(super) fn os_update(share: &str, work: Option<&str>, images: &[&str], dotnet: bool) -> ExitCode {
    let choice = rdt_ui::osupdate::Choice {
        images: images.iter().map(|image| image.to_string()).collect(),
        dotnet,
    };
    let work = work
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rdt-os-update"));
    let source = rdt_ui::osupdate::Source::internet();
    match rdt_ui::osupdate::update(Path::new(share), &work, &dism(), &ProcessRunner, &source, &choice) {
        Ok(report) => {
            for line in report {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: {e}");
            if e.contains("exit code: 740") {
                eprintln!("rdt: os update needs an elevated prompt (DISM mounts the images)");
            }
            ExitCode::FAILURE
        }
    }
}

pub(super) fn os_hash(share: &str) -> ExitCode {
    match rdt_ui::filehash::update_share(Path::new(share)) {
        Ok(report) => {
            for line in report {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: {e}");
            ExitCode::FAILURE
        }
    }
}
