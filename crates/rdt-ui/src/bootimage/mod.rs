//! The page "Boot images": builds WinPE with the content of the share in the background and publishes it for
//! network boot, here and at the sites. The version before stays, to go back to.

mod plan;
mod routes;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rdt_share::boot::{self, Adk, Invocation, MountContent, Overlay, Runner};
use rdt_share::boot_publish::{self, Version};
use rdt_share::drivers::{Host, Machine};
use rdt_share::mutation::{ensure_plain, ShareLock};
use rdt_share::settings::Platform;
use rdt_share::{boot_size, boot_slim, pxe, pxe_loader};

use crate::jobs::{elevated, Run};
use crate::{config, AppState};
use plan::{Facts, Settings, Step};
pub(crate) use routes::routes;

pub(crate) const JOB: &str = "boot-image";
/// The item of a run that builds WinPE itself anew.
const NEW_BASE: &str = "new WinPE";
/// Below the build folder of the main share, those of the further ones.
const SHARES: &str = "shares";
const SETTINGS: &str = ".rdt-state/boot.json";
/// Where drivers for WinPE can come from.
const DRIVER_FOLDERS: [(&str, usize); 3] = [("Boot/Drivers", 1), ("Out-of-Box Drivers", 1), ("DriverPacks", 2)];

/// The files of the builds, in a folder that only administrators can read: the image holds the account of the share.
struct Files {
    folder: PathBuf,
    /// Where TFTP and the sites read.
    publish: Option<PathBuf>,
    /// The variable that names it.
    variable: String,
}

impl Files {
    /// Each share has its own: an image of one share would become the network boot of the other, and its base
    /// and account with it. Only the main share uses the folder of the sites.
    fn of(state: &AppState) -> Self {
        Self::named(&state.link, config::path)
    }

    fn named(link: &str, path: impl Fn(&str) -> Option<PathBuf>) -> Self {
        let usual = || match std::env::var_os("ProgramData").filter(|_| cfg!(windows)) {
            Some(data) => PathBuf::from(data).join("RDT").join("boot"),
            None => "/var/lib/rdt/boot".into(),
        };
        let folder = path("RDT_BOOT_DIR").unwrap_or_else(usual);
        let main = path("RDT_PXE_ROOT").or_else(|| path("RDT_SITES_BOOT"));
        if link.is_empty() {
            return Files {
                folder,
                publish: main,
                variable: "RDT_PXE_ROOT".into(),
            };
        }
        let variable = format!("RDT_PXE_ROOT_{}", link.replace('-', "_").to_ascii_uppercase());
        let own = path(&variable);
        Files {
            folder: folder.join(SHARES).join(link),
            // The folder of the main share does not count as one of its own, whatever the variable says.
            publish: own.filter(|own| {
                ![&main, &path("RDT_SITES_BOOT")]
                    .into_iter()
                    .flatten()
                    .any(|other| same(own, other))
            }),
            variable,
        }
    }

    /// The access rights of the folder are changed: it must not be one that holds something else.
    fn own(&self) -> io::Result<()> {
        const NAMES: [&str; 6] = [
            "base-x64.wim",
            "LiteTouchPE_x64.wim",
            "LiteTouchPE_x64.iso",
            "media",
            "work",
            SHARES,
        ];
        let entries = match fs::read_dir(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            let known = NAMES.iter().any(|own| own.eq_ignore_ascii_case(&name)) || name.starts_with(".rdt-");
            if !known {
                return Err(io::Error::other(format!(
                    "there is something else in it ({name}). Set RDT_BOOT_DIR to a folder of its own"
                )));
            }
        }
        Ok(())
    }

    fn base(&self) -> PathBuf {
        self.folder.join("base-x64.wim")
    }

    fn image(&self) -> PathBuf {
        self.folder.join("LiteTouchPE_x64.wim")
    }

    fn iso(&self) -> PathBuf {
        self.folder.join("LiteTouchPE_x64.iso")
    }

    fn content(&self) -> PathBuf {
        self.folder.join("media").join("Content")
    }

    fn work(&self) -> PathBuf {
        self.folder.join("work")
    }
}

fn same(one: &Path, other: &Path) -> bool {
    let whole = |path: &Path| fs::canonicalize(path).or_else(|_| std::path::absolute(path));
    whole(one).ok() == whole(other).ok()
}

fn powershell() -> Option<PathBuf> {
    let usual = || {
        let programs = std::env::var_os("ProgramFiles").filter(|_| cfg!(windows))?;
        Some(PathBuf::from(programs).join("PowerShell").join("7"))
    };
    config::path("RDT_BOOT_POWERSHELL")
        .or_else(usual)
        .filter(|folder| folder.join("pwsh.exe").is_file())
}

/// The ADK, or on Linux a copy of its boot files.
fn adk() -> Option<Adk> {
    Adk::discover(Platform::X64).or_else(|| {
        let adk = Adk::from_root(&config::path("RDT_ADK_ROOT")?, Platform::X64);
        adk.media_dir().is_dir().then_some(adk)
    })
}

/// Asking Docker can take 20 seconds, and the page asks three times a minute.
fn docker() -> bool {
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    match *last {
        Some((at, runs)) if at.elapsed() < Duration::from_secs(300) => runs,
        _ => {
            let runs = Machine::new(&|| false, &|_, _| {}, &|_| {}).docker();
            *last = Some((Instant::now(), runs));
            runs
        }
    }
}

fn facts(state: &AppState, settings: &Settings, files: &Files) -> Facts {
    let adk = adk();
    let has = |file: PathBuf| file.is_file();
    let (elevated, dism) = (elevated(), adk.as_ref().is_some_and(|adk| has(adk.dism())));
    let wimlib = boot::overlay_here() == Overlay::Wimlib;
    Facts {
        windows: cfg!(windows),
        elevated,
        adk: dism,
        adk_media: adk.as_ref().is_some_and(|adk| adk.media_dir().is_dir()),
        oscdimg: adk.as_ref().is_some_and(|adk| has(adk.oscdimg())),
        efisys: adk
            .as_ref()
            .is_some_and(|adk| has(adk.efisys(settings.prompt, settings.ca()))),
        // Only when it is needed.
        docker: !(wimlib || cfg!(windows) && elevated && dism) && docker(),
        wimlib,
        base: files.base().is_file(),
        powershell: powershell(),
        engine: state.share.root().join("Engine").join("Start-Rdt.ps1").is_file(),
        publish: files.publish.clone(),
        publish_variable: files.variable.clone(),
    }
}

fn settings(share: &Path) -> Settings {
    let read = ensure_plain(share, Path::new(SETTINGS)).and_then(|()| fs::read(share.join(SETTINGS)));
    read.ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The driver folders an admin can choose, relative with `/`.
fn driver_folders(share: &Path) -> Vec<String> {
    fn below(share: &Path, relative: String, depth: usize, out: &mut Vec<String>) {
        if depth == 0 {
            out.push(relative);
            return;
        }
        for entry in fs::read_dir(share.join(&relative)).into_iter().flatten().flatten() {
            let folder = fs::symlink_metadata(entry.path())
                .is_ok_and(|meta| meta.is_dir() && !rdt_share::mutation::is_link(&meta));
            let name = entry.file_name().to_string_lossy().into_owned();
            if folder && !name.starts_with('.') {
                below(share, format!("{relative}/{name}"), depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    for (folder, depth) in DRIVER_FOLDERS {
        below(share, folder.into(), depth, &mut out);
    }
    out.sort();
    out
}

/// Make good at the start of the server what a crash cut off while it published.
pub(crate) fn recover(state: &AppState) {
    if let Some(root) = Files::of(state).publish.filter(|_| !state.read_only) {
        if let Err(error) = boot_publish::recover(&root) {
            eprintln!("WARN boot images in {}: {error}", root.display());
        }
    }
}

/// Why the schedule or the page Jobs cannot start a build.
pub(crate) fn problem(state: &AppState) -> Option<String> {
    let settings = settings(state.share.root());
    let files = Files::of(state);
    plan::steps(&facts(state, &settings, &files), &settings, false)
        .err()
        .map(|missing| missing.join(" "))
}

// ----- the job -----------------------------------------------------------------

/// Runs DISM and the others for a job: output in its log, and a cancel ends them. What cleans up runs to its end.
struct JobRunner<'a> {
    run: &'a Run,
    label: String,
}

impl JobRunner<'_> {
    fn program(&self, invocation: &Invocation, ends: bool) -> io::Result<()> {
        self.run.log(&format!(
            "{} {}",
            invocation.program.display(),
            invocation.args.join(" ")
        ));
        let mut command = Command::new(&invocation.program);
        self.run
            .program(command.args(&invocation.args), &self.label, ends)
            .map(drop)
            .map_err(|error| {
                let name = invocation.program.file_name().unwrap_or_default().to_string_lossy();
                io::Error::other(format!("{name}: {error}"))
            })
    }
}

impl Runner for JobRunner<'_> {
    fn run(&self, invocation: &Invocation) -> io::Result<()> {
        self.run.check().map_err(io::Error::other)?;
        self.program(invocation, true)
    }

    fn run_cleanup(&self, invocation: &Invocation) -> io::Result<()> {
        self.program(invocation, false)
    }
}

struct Build<'a> {
    run: &'a Run,
    share: PathBuf,
    settings: Settings,
    files: Files,
    adk: Adk,
    powershell: PathBuf,
}

pub(crate) fn build(run: &Run) -> Result<String, String> {
    let share = run.state.share.root().to_path_buf();
    let settings = settings(&share);
    let files = Files::of(&run.state);
    let facts = facts(&run.state, &settings, &files);
    let steps = plan::steps(&facts, &settings, run.items.iter().any(|item| item == NEW_BASE))
        .map_err(|missing| missing.join(" "))?;
    let build = Build {
        run,
        share,
        settings,
        files,
        adk: adk().ok_or("the Windows ADK was not found")?,
        powershell: facts.powershell.ok_or("PowerShell 7 was not found")?,
    };
    build
        .files
        .own()
        .map_err(|e| format!("{}: {e}", build.files.folder.display()))?;
    rdt_share::passwords::private_dir_outside(&build.files.folder, &crate::shares::folders(&run.state))
        .map_err(|e| format!("the folder for boot images, {}: {e}", build.files.folder.display()))?;
    let result = build.all(&steps);
    // It holds the account of the share.
    let _ = fs::remove_dir_all(build.files.work());
    result
}

impl Build<'_> {
    fn all(&self, steps: &[Step]) -> Result<String, String> {
        self.clear()?;
        for (at, step) in steps.iter().enumerate() {
            self.run.check()?;
            let label = format!("{} of {}: {}", at + 1, steps.len(), step.text());
            self.run.log(&label);
            self.run.progress(&label, 0, 0);
            let runner = JobRunner {
                run: self.run,
                label: format!("{label}. "),
            };
            self.step(*step, &runner).map_err(|e| format!("{}: {e}", step.text()))?;
        }
        let size = fs::metadata(self.files.image()).map_or(0, |meta| meta.len());
        let published = steps.contains(&Step::Publish);
        Ok(format!(
            "Boot image of {} MB {}",
            size / 1_048_576,
            if published {
                "built and published"
            } else {
                "built, not published"
            }
        ))
    }

    /// A build that was cut off can leave an image mounted, and its folder cannot be used again before that ends.
    fn clear(&self) -> Result<(), String> {
        let work = self.files.work();
        if work.join("mount").is_dir() {
            self.run.log("clearing up after a build that did not finish");
            let runner = JobRunner {
                run: self.run,
                label: String::new(),
            };
            let discard = Invocation {
                program: self.adk.dism(),
                args: vec![
                    "/Unmount-Wim".into(),
                    format!("/MountDir:{}", work.join("mount").display()),
                    "/Discard".into(),
                ],
            };
            let _ = runner.run_cleanup(&discard);
        }
        match fs::remove_dir_all(&work) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!(
                "{} cannot be emptied: {error}. Restart the server's computer, or run dism /Cleanup-Mountpoints there, and build again",
                work.display()
            )),
            _ => fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display())),
        }
    }

    fn step(&self, step: Step, runner: &JobRunner) -> io::Result<()> {
        match step {
            Step::Base => {
                let scratch = Some(self.settings.scratch);
                let plan = boot::plan_litertouch_wim(&self.adk, &self.files.work(), &self.files.base(), &[], scratch);
                boot::execute_plan(&plan, None, runner)
            }
            Step::Dism => self.image(None, runner),
            Step::Wimlib => self.image(Some(Overlay::Wimlib), runner),
            Step::Docker => self.image(Some(Overlay::Docker), runner),
            Step::Stage => self.stage(),
            Step::Iso => self.iso(runner),
            Step::Publish => self.publish(),
        }
    }

    /// Copy what goes into the image, so that nobody has to wait with saving until DISM is done.
    fn content(&self) -> io::Result<PathBuf> {
        let copy = self.files.work().join("share");
        let _lock = ShareLock::acquire_source(&self.share)?;
        for folder in ["Scripts", "Tools"] {
            ensure_plain(&self.share, Path::new(folder))?;
            if self.share.join(folder).is_dir() {
                rdt_share::share::copy_tree(&self.share.join(folder), &copy.join(folder))?;
            }
        }
        ensure_plain(&self.share, Path::new("Engine"))?;
        rdt_share::share::copy_engine(&self.share.join("Engine"), &copy.join("Engine"))?;
        let bootstrap = Path::new("Control/Bootstrap.ini");
        ensure_plain(&self.share, bootstrap)?;
        fs::create_dir_all(copy.join("Control"))?;
        if self.share.join(bootstrap).is_file() {
            rdt_share::share::copy_file(self.share.join(bootstrap), copy.join(bootstrap))?;
        }
        Ok(copy)
    }

    fn drivers(&self) -> io::Result<Vec<PathBuf>> {
        let known = driver_folders(&self.share);
        self.settings
            .drivers
            .iter()
            .map(|folder| {
                if !known.contains(folder) {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("the driver folder {folder} is gone: choose the drivers again"),
                    ));
                }
                ensure_plain(&self.share, Path::new(folder))?;
                Ok(self.share.join(folder))
            })
            .collect()
    }

    fn image(&self, overlay: Option<Overlay>, runner: &JobRunner) -> io::Result<()> {
        let share = self.content()?;
        let templates = config::path("RDT_BOOT_TEMPLATES").unwrap_or_else(|| self.share.join("Templates"));
        let engine = share.join("Engine");
        let content = MountContent {
            deploy_dir: &share,
            templates: &templates,
            platform: Platform::X64,
            engine_dir: Some(&engine),
            powershell_dir: Some(&self.powershell),
            slim: self.settings.slim,
        };
        let (base, image, work) = (self.files.base(), self.files.image(), self.files.work());
        if let Some(tool) = overlay {
            boot::build_wim_from_base(&base, &image, &work, content, tool, runner)?;
        } else {
            let folders = self.drivers()?;
            let whole: &[PathBuf] = if self.settings.slim { &[] } else { &folders };
            let mut plan = boot::plan_litertouch_wim(&self.adk, &work, &image, whole, Some(self.settings.scratch));
            // The packages are in the base already.
            plan.winpe_source = base;
            plan.image_ops
                .retain(|step| !step.args.iter().any(|arg| arg == "/Add-Package"));
            if self.settings.slim && !folders.is_empty() {
                let found = boot_slim::drivers(&folders, Platform::X64)?;
                self.run.log(&format!(
                    "{} drivers for network, storage and keyboard",
                    found.infs.len()
                ));
                for (class, count) in &found.skipped {
                    self.run.log(&format!("left out: {count} of class {class}"));
                }
                plan.image_ops
                    .extend(boot_slim::driver_steps(&self.adk, &plan.mount_dir, &found.infs));
            }
            boot::execute_plan(&plan, Some(content), runner)?;
        }
        match boot_size::report(&image) {
            Ok(report) => boot_size::lines(&report).iter().for_each(|line| self.run.log(line)),
            Err(error) => self.run.log(&format!("no size report: {error}")),
        }
        Ok(())
    }

    fn stage(&self) -> io::Result<()> {
        let (content, image) = (self.files.content(), self.files.image());
        fs::create_dir_all(&content)?;
        boot::stage_media_boot(&self.adk, &image, &content)?;
        match pxe_loader::stage_media(&content, &image, self.settings.ca())? {
            Ok(place) => self.run.log(&format!(
                "boot manager signed by Windows UEFI CA 2023: found in {place}"
            )),
            Err(why) => self
                .run
                .log(&format!("no boot manager signed by Windows UEFI CA 2023: {why}")),
        }
        Ok(())
    }

    fn iso(&self, runner: &JobRunner) -> io::Result<()> {
        let staged = self.files.work().join("image.iso");
        let step = boot::plan_iso(
            &self.adk,
            &self.files.content(),
            &staged,
            true,
            self.settings.prompt,
            self.settings.ca(),
        );
        runner.run(&step)?;
        rdt_share::share::make_writable(&self.files.iso())?;
        fs::rename(staged, self.files.iso())?;
        self.run.log(&format!("ISO: {}", self.files.iso().display()));
        Ok(())
    }

    fn publish(&self) -> io::Result<()> {
        let root = self.files.publish.as_ref();
        let root = root.ok_or_else(|| io::Error::other("no folder to publish to"))?;
        let version = Version {
            built: crate::jobs::now(),
            note: match (self.settings.drivers.len(), self.settings.slim) {
                (0, false) => "no added drivers".into(),
                (0, true) => "slim, no added drivers".into(),
                (count, slim) => format!("{}{count} driver folders", if slim { "slim, " } else { "" }),
            },
            report: boot_size::report(&self.files.image()).ok(),
            files: Vec::new(),
        };
        boot_publish::publish(root, version, |next| {
            pxe::stage_root(&self.files.content(), &self.files.image(), next).map(drop)
        })?;
        self.run.log(&format!("published in {}", root.display()));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
