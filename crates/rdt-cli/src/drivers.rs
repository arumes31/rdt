//! Driver pack commands: `rdt drivers sync|lenovo|dell|hp`.

use super::*;

pub(super) fn drivers_sync(share: &str, os: &str, release: &str, work: Option<&str>) -> ExitCode {
    use rdt_share::drivers::SyncOutcome;
    let share = Path::new(share);
    let _write = match write_lock(share) {
        Ok(write) => write,
        Err(status) => return status,
    };
    let work = work
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rdt-drivers"));
    if let Err(e) = std::fs::create_dir_all(&work) {
        eprintln!("rdt: {}: {e}", work.display());
        return ExitCode::FAILURE;
    }
    let report = rdt_share::drivers::sync(share, &work, os, release, &[], &ProcessRunner);
    if report.is_empty() {
        println!("no models: add packs with rdt drivers lenovo|dell|hp, or list them in DriverPacks\\Models.txt");
    }
    let mut failed = false;
    for (vendor, key, outcome) in &report {
        let make = vendor.make();
        match outcome {
            SyncOutcome::Unchanged => println!("{make} {key}: current"),
            SyncOutcome::Updated(p) => println!("{make} {key}: updated to {} {} ({})", p.os, p.release, p.date),
            SyncOutcome::Added(p) => println!("{make} {key}: added {} {} {} ({})", p.model, p.os, p.release, p.date),
            SyncOutcome::Failed(e) => {
                failed = true;
                eprintln!("{make} {key}: {e}");
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

pub(super) fn drivers_fetch(
    vendor: &str,
    share: &str,
    machine_type: &str,
    os: &str,
    release: &str,
    work: Option<&str>,
    catalog: Option<&str>,
) -> ExitCode {
    use rdt_share::drivers::Vendor;
    let (vendor, hint) = match vendor {
        "dell" => (
            Vendor::Dell,
            "the system SKU (Win32_ComputerSystem.SystemSKUNumber), e.g. 0A6C",
        ),
        "hp" => (Vendor::Hp, "the baseboard product (Win32_BaseBoard.Product), e.g. 8B41"),
        _ => (
            Vendor::Lenovo,
            "the machine type is the first four characters of the model, e.g. 21CB",
        ),
    };
    // all three keys are four hex/alphanumeric characters and become a folder name
    let valid = machine_type.len() == 4 && machine_type.chars().all(|c| c.is_ascii_alphanumeric());
    if !valid {
        eprintln!("rdt: expected {hint}");
        return ExitCode::FAILURE;
    }
    let share = Path::new(share);
    let _write = match write_lock(share) {
        Ok(write) => write,
        Err(status) => return status,
    };
    let work = work
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rdt-drivers"));
    if let Err(e) = std::fs::create_dir_all(&work) {
        eprintln!("rdt: {}: {e}", work.display());
        return ExitCode::FAILURE;
    }
    match rdt_share::drivers::fetch(
        vendor,
        share,
        &work,
        machine_type,
        os,
        release,
        catalog.map(Path::new),
        &ProcessRunner,
    ) {
        Ok(f) => {
            progress::checkpoint(&f.dest);
            println!(
                "driver pack added: {} {} {} ({}) -> {}",
                f.pack.model,
                f.pack.os,
                f.pack.release,
                f.pack.date,
                f.dest.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: driver pack failed: {e}");
            ExitCode::FAILURE
        }
    }
}
