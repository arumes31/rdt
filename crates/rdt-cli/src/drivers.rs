//! Driver pack commands: `rdt drivers sync|report|lenovo|dell|hp`.

use super::*;
use rdt_share::drivers::{Machine, Options, SyncOutcome, Vendor};

/// This computer with Ctrl+C and the terminal.
fn machine() -> Machine<'static> {
    Machine::new(&progress::interrupted, &|_, _| {}, &|line| println!("{line}"))
}

pub(super) fn drivers_options(
    os: Option<&str>,
    release: Option<&str>,
    unpack: Option<&str>,
) -> Result<Options, String> {
    let mut options = Options {
        unpack: match unpack {
            Some(text) => text.parse()?,
            None => std::env::var("RDT_DRIVER_UNPACK").unwrap_or_default().parse()?,
        },
        ..Options::default()
    };
    if let Some(os) = os {
        options.os = os.to_string();
    }
    if let Some(release) = release {
        options.release = release.to_string();
    }
    Ok(options)
}

pub(super) fn drivers_sync(share: &str, options: Result<Options, String>, work: Option<&str>) -> ExitCode {
    let options = match options {
        Ok(options) => options,
        Err(error) => return fail(&error),
    };
    let scratch_dir = match scratch_dir(work) {
        Ok(d) => d,
        Err(code) => return code,
    };
    let report = match rdt_share::drivers::sync(Path::new(share), scratch_dir.path(), &options, &machine()) {
        Ok(report) => report,
        Err(error) => return fail(&error.to_string()),
    };
    if report.is_empty() {
        println!("no models: add packs with rdt drivers lenovo|dell|hp, or list them in DriverPacks\\Models.txt");
    }
    let mut failed = false;
    for (vendor, key, outcome) in &report {
        let line = outcome.line(*vendor, key);
        if matches!(outcome, SyncOutcome::Failed(_)) {
            failed = true;
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn fail(error: &str) -> ExitCode {
    eprintln!("rdt: {error}");
    ExitCode::FAILURE
}

pub(super) fn drivers_fetch(
    vendor: &str,
    share: &str,
    machine_type: &str,
    options: Result<Options, String>,
    work: Option<&str>,
    catalog: Option<&str>,
) -> ExitCode {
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
    if !rdt_share::drivers::valid_model_key(machine_type) {
        return fail(&format!("expected {hint}"));
    }
    let mut options = match options {
        Ok(options) => options,
        Err(error) => return fail(&error),
    };
    options
        .catalogs
        .extend(catalog.map(|path| (vendor, PathBuf::from(path))));
    let scratch_dir = match scratch_dir(work) {
        Ok(d) => d,
        Err(code) => return code,
    };
    match rdt_share::drivers::fetch(
        vendor,
        Path::new(share),
        scratch_dir.path(),
        machine_type,
        &options,
        &machine(),
    ) {
        Ok(f) => {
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
        Err(e) => fail(&format!("driver pack failed: {e}")),
    }
}

/// `rdt drivers report`: which models of the machine records, the history and the queue have their pack.
pub(super) fn drivers_report(share: &str, options: Result<Options, String>, work: Option<&str>) -> ExitCode {
    let mut options = match options {
        Ok(options) => options,
        Err(error) => return fail(&error),
    };
    let scratch_dir = match scratch_dir(work) {
        Ok(d) => d,
        Err(code) => return code,
    };
    // Standard output is the CSV and nothing else.
    let host = Machine::new(&progress::interrupted, &|_, _| {}, &|line| eprintln!("{line}"));
    let kept = scratch_dir.path().join("catalogs");
    options.keep_catalogs = Some(kept.clone());
    for (vendor, result) in rdt_share::drivers::refresh_catalogs(&Vendor::ALL, scratch_dir.path(), &options, &host) {
        if let Err(error) = result {
            eprintln!("rdt: warning: catalog of {}: {error}", vendor.make());
        }
    }
    match rdt_ui::driver_packs::report(Path::new(share), &kept, &options) {
        Ok(rows) => {
            print!("{}", rdt_share::drivers::report::csv(&rows));
            ExitCode::SUCCESS
        }
        Err(error) => fail(&error),
    }
}
