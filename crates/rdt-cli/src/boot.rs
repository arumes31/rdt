//! Boot image commands: `rdt boot base|wim|stage|iso`.

use super::*;
use rdt_share::boot::{build_wim_from_base, overlay_here, Overlay};
use rdt_share::boot_slim;

fn default_scratch_space(platform: Platform) -> u32 {
    match platform {
        Platform::X64 => 128,
        Platform::X86 => 32,
    }
}

pub(super) fn parse_platform(value: &str) -> Result<Platform, String> {
    match value.to_ascii_lowercase().as_str() {
        "x64" | "amd64" => Ok(Platform::X64),
        "x86" => Ok(Platform::X86),
        other => Err(format!("unknown platform '{other}' (x86 or x64)")),
    }
}

#[allow(clippy::too_many_arguments)] // one parameter per CLI flag
pub(super) fn boot_wim(
    share: &str,
    out: &str,
    templates: Option<&str>,
    platform: &str,
    work: Option<&str>,
    scratch: Option<&str>,
    drivers: &[String],
    powershell: Option<&str>,
    engine: Option<&str>,
    base: Option<&str>,
    slim: bool,
) -> ExitCode {
    let Some(templates) = templates else {
        eprintln!("rdt: --templates <template directory> is required");
        return ExitCode::FAILURE;
    };
    let platform = match parse_platform(platform) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let share = Path::new(share);
    let source_lock = match ShareLock::acquire_source(share) {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("rdt: cannot lock deployment share: {e}");
            return ExitCode::FAILURE;
        }
    };
    let scratch_val = match scratch {
        Some(value) => match value.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => {
                eprintln!("rdt: --scratch must be a number of megabytes");
                return ExitCode::FAILURE;
            }
        },
        None => match read_scratch_space(share, platform) {
            Ok(n) => Some(n),
            Err(e) => {
                eprintln!("rdt: {e}");
                return ExitCode::FAILURE;
            }
        },
    };
    let drivers: Vec<PathBuf> = drivers.iter().map(PathBuf::from).collect();
    let engine_dir = engine.map(PathBuf::from).or_else(|| {
        let dir = share.join("Engine");
        dir.is_dir().then_some(dir)
    });
    let powershell_dir = powershell.map(PathBuf::from);
    if powershell_dir.is_some() && engine_dir.is_none() {
        eprintln!("rdt: --powershell requires --engine or an Engine folder in the share");
        return ExitCode::FAILURE;
    }
    let content = MountContent {
        deploy_dir: share,
        templates: Path::new(templates),
        platform,
        engine_dir: engine_dir.as_deref(),
        powershell_dir: powershell_dir.as_deref(),
        slim,
    };
    let scratch_dir = match scratch_dir(work) {
        Ok(d) => d,
        Err(code) => return code,
    };
    let work = scratch_dir.path().to_path_buf();

    if let Some(base) = base {
        if scratch.is_some() {
            eprintln!("rdt: --scratch applies to rdt boot base; drop --base to change scratch space");
            return ExitCode::FAILURE;
        }
        if !drivers.is_empty() {
            eprintln!("rdt: --driver needs the DISM build; drop --base to inject drivers");
            return ExitCode::FAILURE;
        }
        let tool = overlay_here();
        let result = build_wim_from_base(Path::new(base), Path::new(out), &work, content, tool, &ProcessRunner);
        drop(source_lock);
        return match result {
            Ok(()) => {
                progress::checkpoint(Path::new(out));
                let how = match tool {
                    Overlay::Docker => "wimlib in Docker",
                    Overlay::Wimlib => "wimlib",
                };
                println!("boot image built: {out} (from {base} with {how}, no elevation)");
                ExitCode::SUCCESS
            }
            Err(e) => {
                let hint = if tool == Overlay::Docker {
                    " (is Docker running?)"
                } else {
                    ""
                };
                eprintln!("rdt: boot image failed: {e}{hint}");
                ExitCode::FAILURE
            }
        };
    }

    let Some(adk) = Adk::discover(platform) else {
        eprintln!("rdt: Windows ADK not found; install the Deployment Tools or set RDT_ADK_ROOT");
        return ExitCode::FAILURE;
    };
    let scratch = scratch_val.unwrap_or_else(|| default_scratch_space(platform));
    // A slim image takes only the drivers WinPE needs, one by one.
    let whole: &[PathBuf] = if slim { &[] } else { &drivers };
    let mut plan = plan_litertouch_wim(&adk, &work, Path::new(out), whole, Some(scratch));
    if slim {
        match boot_slim::drivers(&drivers, platform) {
            Ok(found) => {
                println!("{} driver(s) for network, storage and keyboard", found.infs.len());
                for (class, count) in &found.skipped {
                    println!("  left out: {count} of class {class}");
                }
                plan.image_ops
                    .extend(boot_slim::driver_steps(&adk, &plan.mount_dir, &found.infs));
            }
            Err(e) => {
                eprintln!("rdt: cannot read the drivers: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    let result = execute_plan(&plan, Some(content), &ProcessRunner);
    drop(source_lock);
    match result {
        Ok(()) => {
            progress::checkpoint(&plan.dest_wim);
            println!(
                "boot image built: {} ({} WinPE, scratch {} MB, {} driver dir(s))",
                plan.dest_wim.display(),
                platform.as_str(),
                scratch,
                drivers.len()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: boot image failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What takes the room in a boot image.
pub(super) fn boot_report(wim: &str) -> ExitCode {
    match rdt_share::boot_size::report(Path::new(wim)) {
        Ok(report) => {
            for line in rdt_share::boot_size::lines(&report) {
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

pub(super) fn read_scratch_space(share: &Path, platform: Platform) -> Result<u32, String> {
    let path = share.join("Control").join("Settings.xml");
    match rdt_share::settings::read_text(&path) {
        Ok(xml) => rdt_share::settings::parse_settings(&xml)
            .map(|s| s.boot(platform).scratch_space)
            .map_err(|e| format!("invalid {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(default_scratch_space(platform)),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

pub(super) fn boot_stage(media: &str, wim: &str, platform: &str, secure_boot_ca: Option<&str>) -> ExitCode {
    let ca: SecureBootCa = match secure_boot_ca.map(str::parse).transpose() {
        Ok(ca) => ca.unwrap_or_default(),
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let platform = match parse_platform(platform) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(adk) = Adk::discover(platform) else {
        eprintln!("rdt: Windows ADK not found; install the Deployment Tools or set RDT_ADK_ROOT");
        return ExitCode::FAILURE;
    };

    let media = Path::new(media);
    let _media_lock = match lock_complete_media(media, false) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("rdt: {error}");
            return ExitCode::FAILURE;
        }
    };
    let content = media.join("Content");
    let boot_wim = Path::new(wim);
    if !boot_wim.is_file() {
        eprintln!("rdt: boot image not found: {}", boot_wim.display());
        return ExitCode::FAILURE;
    }
    if !adk.media_dir().is_dir() {
        eprintln!(
            "rdt: {} missing; install the ADK Windows PE add-on",
            adk.media_dir().display()
        );
        return ExitCode::FAILURE;
    }

    let staged = stage_media_boot(&adk, boot_wim, &content)
        .and_then(|stats| Ok((stats, rdt_share::pxe_loader::stage_media(&content, boot_wim, ca)?)));
    match staged {
        Ok((stats, newer)) => {
            progress::checkpoint(&content);
            println!(
                "boot files staged: {} ({} file(s), boot image as sources\\boot.wim)",
                content.display(),
                stats.files
            );
            match newer {
                Ok(from) => println!(
                    "boot manager signed by Windows UEFI CA 2023: found in {from}. The media start with the one of CA {}",
                    ca.year()
                ),
                Err(why) => println!("no boot manager signed by Windows UEFI CA 2023: {why}"),
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: boot staging failed: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The elevated, once-per-ADK half of the boot image: WinPE plus the RDT
/// packages and scratch space, no share content. `rdt boot wim --base` then
/// adds the content without elevation.
pub(super) fn boot_base(out: &str, platform: &str, work: Option<&str>, scratch: Option<&str>) -> ExitCode {
    let platform = match parse_platform(platform) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let scratch = match scratch.map(str::parse::<u32>).transpose() {
        Ok(n) => n.unwrap_or(32),
        Err(_) => {
            eprintln!("rdt: --scratch must be a number of megabytes");
            return ExitCode::FAILURE;
        }
    };
    let Some(adk) = Adk::discover(platform) else {
        eprintln!("rdt: Windows ADK not found; install the Deployment Tools or set RDT_ADK_ROOT");
        return ExitCode::FAILURE;
    };
    let scratch_dir = match scratch_dir(work) {
        Ok(d) => d,
        Err(code) => return code,
    };
    let work = scratch_dir.path().to_path_buf();
    let plan = plan_litertouch_wim(&adk, &work, Path::new(out), &[], Some(scratch));
    match execute_plan(&plan, None, &ProcessRunner) {
        Ok(()) => {
            progress::checkpoint(Path::new(out));
            println!(
                "base image built: {out} ({} WinPE, scratch {scratch} MB)",
                platform.as_str()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: base image failed: {e} (run it from an elevated prompt)");
            ExitCode::FAILURE
        }
    }
}

pub(super) fn boot_iso(
    media: &str,
    out: &str,
    platform: &str,
    no_prompt: bool,
    secure_boot_ca: Option<&str>,
) -> ExitCode {
    let ca: SecureBootCa = match secure_boot_ca.map(str::parse).transpose() {
        Ok(ca) => ca.unwrap_or_default(),
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let platform = match parse_platform(platform) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("rdt: {e}");
            return ExitCode::FAILURE;
        }
    };
    let media = Path::new(media);
    let _media_lock = match lock_complete_media(media, true) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("rdt: {error}");
            return ExitCode::FAILURE;
        }
    };
    let content = media.join("Content");

    let settings_path = content.join("Deploy/Control/Settings.xml");
    let uefi = match rdt_share::settings::read_text(&settings_path) {
        Ok(xml) => match rdt_share::settings::parse_settings(&xml) {
            Ok(s) => s.boot(platform).support_uefi,
            Err(e) => {
                eprintln!("rdt: invalid {}: {e}", settings_path.display());
                return ExitCode::FAILURE;
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(e) => {
            eprintln!("rdt: cannot read {}: {e}", settings_path.display());
            return ExitCode::FAILURE;
        }
    };

    if let Err(e) = rdt_share::boot::verify_boot_stage(&content, uefi) {
        eprintln!("rdt: {e}. Run rdt boot stage first");
        return ExitCode::FAILURE;
    }

    let Some(adk) = Adk::discover(platform) else {
        eprintln!("rdt: Windows ADK not found; install the Deployment Tools or set RDT_ADK_ROOT");
        return ExitCode::FAILURE;
    };
    let out_path = Path::new(out);
    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stage = match std::fs::create_dir_all(parent)
        .and_then(|_| tempfile::Builder::new().prefix(".rdt-iso-").tempdir_in(parent))
    {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("rdt: ISO staging failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let staged_iso = stage.path().join("image.iso");
    let invocation = plan_iso(&adk, &content, &staged_iso, uefi, !no_prompt, ca);
    let result = ProcessRunner
        .run(&invocation)
        .and_then(|()| progress::check())
        .and_then(|()| {
            rdt_share::share::make_writable(out_path)?;
            std::fs::rename(&staged_iso, out_path)
        });
    match result {
        Ok(()) => {
            progress::checkpoint(out_path);
            println!("ISO built: {out} ({} boot)", if uefi { "UEFI+BIOS" } else { "BIOS" });
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rdt: ISO build failed: {e}");
            ExitCode::FAILURE
        }
    }
}
