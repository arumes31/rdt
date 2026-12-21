//! WinPE boot-image and ISO orchestration (legacy `UpdateBootImage` / media ISO).
//!
//! ADK execution is Windows-only, so plan building is pure and a [`Runner`]
//! seam keeps tests independent of DISM/oscdimg. Boot-file staging
//! ([`stage_media_boot`]) copies the ADK's prebuilt `Media` tree, whose BCD
//! stores RAM-disk boot `\sources\boot.wim`, into the ISO content root.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::settings::Platform;
use crate::share::{copy_tree, CopyStats};

/// A resolved ADK installation.
#[derive(Debug, Clone)]
pub struct Adk {
    pub root: PathBuf,
    pub platform: Platform,
}

impl Adk {
    pub fn from_root(root: &Path, platform: Platform) -> Self {
        Adk {
            root: root.to_path_buf(),
            platform,
        }
    }

    /// Find the installed ADK (`RDT_ADK_ROOT` wins, then the default
    /// `Windows Kits\10` location).
    pub fn discover(platform: Platform) -> Option<Self> {
        let root = std::env::var_os("RDT_ADK_ROOT").map(PathBuf::from).or_else(|| {
            let pf86 = std::env::var_os("ProgramFiles(x86)")?;
            let path = PathBuf::from(pf86)
                .join("Windows Kits")
                .join("10")
                .join("Assessment and Deployment Kit");
            path.is_dir().then_some(path)
        })?;
        let adk = Self::from_root(&root, platform);
        adk.dism().exists().then_some(adk)
    }

    /// DISM and oscdimg are host tools; on a 64-bit host they live under
    /// `amd64` even when building x86 WinPE.
    fn host_tools(&self) -> PathBuf {
        let dir = if cfg!(target_pointer_width = "64") {
            "amd64"
        } else {
            "x86"
        };
        self.root.join("Deployment Tools").join(dir)
    }

    pub fn dism(&self) -> PathBuf {
        self.host_tools().join("DISM").join("dism.exe")
    }

    pub fn oscdimg(&self) -> PathBuf {
        self.host_tools().join("Oscdimg").join("oscdimg.exe")
    }

    pub fn etfsboot(&self) -> PathBuf {
        self.host_tools().join("Oscdimg").join("etfsboot.com")
    }

    /// The El Torito UEFI boot image `oscdimg` writes: `prompt` keeps "Press
    /// any key to boot from CD or DVD", and `ca` picks the Secure Boot chain of
    /// its boot manager (the `_EX` images are signed by Windows UEFI CA 2023).
    pub fn efisys(&self, prompt: bool, ca: SecureBootCa) -> PathBuf {
        let name = format!(
            "efisys{}{}.bin",
            if prompt { "" } else { "_noprompt" },
            match ca {
                SecureBootCa::Pca2011 => "",
                SecureBootCa::Uefi2023 => "_EX",
            }
        );
        self.host_tools().join("Oscdimg").join(name)
    }

    /// The ADK's bootable WinPE media tree (`MakeWinPEMedia` copies it).
    pub fn media_dir(&self) -> PathBuf {
        self.root
            .join("Windows Preinstallation Environment")
            .join(self.platform.adk_dir())
            .join("Media")
    }

    pub fn winpe_wim(&self) -> PathBuf {
        self.root
            .join("Windows Preinstallation Environment")
            .join(self.platform.adk_dir())
            .join("en-us")
            .join("winpe.wim")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// WIM build steps in execution order. `mount` runs first, then optional
/// content is copied into `mount_dir`, then `image_ops`, `unmount`, `export`.
#[derive(Debug, Clone)]
pub struct BootPlan {
    pub winpe_source: PathBuf,
    pub boot_wim: PathBuf,
    pub mount_dir: PathBuf,
    pub dest_wim: PathBuf,
    pub mount: Invocation,
    pub image_ops: Vec<Invocation>,
    pub unmount: Invocation,
    pub export: Invocation,
}

/// Build the DISM plan for a LiteTouch WinPE image.
/// WinPE optional components the PS7 engine needs (the LiteTouch PE adds
/// the same set): WMI/CIM, .NET, scripting, storage and DISM cmdlets, and
/// BitLocker (manage-bde). Order matters: dependencies first.
pub const WINPE_COMPONENTS: [&str; 8] = [
    "WinPE-WMI",
    "WinPE-NetFX",
    "WinPE-Scripting",
    "WinPE-PowerShell",
    "WinPE-StorageWMI",
    "WinPE-DismCmdlets",
    "WinPE-EnhancedStorage",
    "WinPE-SecureStartup",
];

pub fn plan_litertouch_wim(
    adk: &Adk,
    work_dir: &Path,
    dest_wim: &Path,
    drivers: &[PathBuf],
    scratch_space: Option<u32>,
) -> BootPlan {
    let boot_wim = work_dir.join("boot.wim");
    let mount_dir = work_dir.join("mount");
    let mount_arg = format!("/MountDir:{}", mount_dir.display());
    let image_arg = format!("/Image:{}", mount_dir.display());

    let mut image_ops = Vec::new();
    if let Some(size) = scratch_space.filter(|s| *s > 0) {
        image_ops.push(Invocation {
            program: adk.dism(),
            args: vec![image_arg.clone(), format!("/Set-ScratchSpace:{size}")],
        });
    }
    for dir in drivers {
        image_ops.push(Invocation {
            program: adk.dism(),
            args: vec![
                image_arg.clone(),
                "/Add-Driver".into(),
                format!("/Driver:{}", dir.display()),
                "/Recurse".into(),
            ],
        });
    }

    let ocs = adk
        .root
        .join("Windows Preinstallation Environment")
        .join(adk.platform.adk_dir())
        .join("WinPE_OCs");
    for name in WINPE_COMPONENTS {
        for cab in [
            ocs.join(format!("{name}.cab")),
            ocs.join("en-us").join(format!("{name}_en-us.cab")),
        ] {
            image_ops.push(Invocation {
                program: adk.dism(),
                args: vec![
                    image_arg.clone(),
                    "/Add-Package".into(),
                    format!("/PackagePath:{}", cab.display()),
                ],
            });
        }
    }

    BootPlan {
        winpe_source: adk.winpe_wim(),
        boot_wim: boot_wim.clone(),
        mount_dir: mount_dir.clone(),
        dest_wim: dest_wim.to_path_buf(),
        mount: Invocation {
            program: adk.dism(),
            args: vec![
                "/Mount-Wim".into(),
                format!("/WimFile:{}", boot_wim.display()),
                "/Index:1".into(),
                mount_arg.clone(),
            ],
        },
        image_ops,
        unmount: Invocation {
            program: adk.dism(),
            args: vec!["/Unmount-Wim".into(), mount_arg, "/Commit".into()],
        },
        export: Invocation {
            program: adk.dism(),
            args: vec![
                "/Export-Image".into(),
                format!("/SourceImageFile:{}", boot_wim.display()),
                "/SourceIndex:1".into(),
                format!("/DestinationImageFile:{}", dest_wim.display()),
                "/Compress:max".into(),
            ],
        },
    }
}

/// The Microsoft CA whose signature the media's UEFI boot manager carries.
/// Firmware trusts the CAs in its Secure Boot db: Windows Production PCA 2011
/// on older machines (revoked once the 2023 update is applied), Windows UEFI
/// CA 2023 on new or updated ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecureBootCa {
    #[default]
    Pca2011,
    Uefi2023,
}

impl std::str::FromStr for SecureBootCa {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "2011" => Ok(Self::Pca2011),
            "2023" => Ok(Self::Uefi2023),
            other => Err(format!("unknown Secure Boot CA '{other}' (use 2011 or 2023)")),
        }
    }
}

/// Build the `oscdimg` invocation for an ISO. The caller must have prepared
/// `content_dir\Boot\bcd` (and `EFI\Microsoft\Boot\bcd` for UEFI) first.
/// `prompt` keeps UEFI's "Press any key to boot from CD or DVD"; without it
/// the media boots unattended (and a bootable disk must come first in the
/// firmware order, or the machine re-enters WinPE after the apply).
pub fn plan_iso(
    adk: &Adk,
    content_dir: &Path,
    iso_path: &Path,
    uefi: bool,
    prompt: bool,
    ca: SecureBootCa,
) -> Invocation {
    let mut args = vec!["-m".into(), "-o".into(), "-u2".into(), "-udfver102".into()];
    if uefi {
        args.push(format!(
            "-bootdata:2#p0,e,b{}#pEF,e,b{}",
            adk.etfsboot().display(),
            adk.efisys(prompt, ca).display()
        ));
    } else {
        args.push(format!("-b{}", adk.etfsboot().display()));
    }
    args.push(content_dir.display().to_string());
    args.push(iso_path.display().to_string());
    Invocation {
        program: adk.oscdimg(),
        args,
    }
}

/// Stage boot files into a media content tree like ADK `MakeWinPEMedia`:
/// the ADK `Media` tree (bootmgr, `Boot\BCD`, `EFI\...`) goes to the content
/// root and the boot image to `sources\boot.wim`, the RAM-disk image both
/// stock BCD stores already point at.
pub fn stage_media_boot(adk: &Adk, boot_wim: &Path, content_dir: &Path) -> io::Result<CopyStats> {
    let marker = stage_marker(content_dir);
    if marker.try_exists()? {
        fs::remove_file(&marker)?;
    }
    let mut stats = copy_tree(&adk.media_dir(), content_dir)?;
    let sources = content_dir.join("sources");
    fs::create_dir_all(&sources)?;
    stats.bytes += crate::share::copy_file(boot_wim, sources.join("boot.wim"))?;
    stats.files += 1;
    crate::mutation::write_atomic(&marker, &stage_digest(content_dir)?)?;
    Ok(stats)
}

fn stage_marker(content: &Path) -> PathBuf {
    content.parent().unwrap_or(content).join(".rdt-state/boot.sha256")
}

fn stage_digest(content: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buffer = vec![0; 1024 * 1024];
    for name in ["Boot/BCD", "EFI/Microsoft/Boot/BCD", "sources/boot.wim"] {
        let path = content.join(name);
        if name.starts_with("EFI") && !path.try_exists()? {
            continue;
        }
        let mut file = fs::File::open(&path)?;
        let len = file.metadata()?.len();
        if len == 0 {
            return Err(io::Error::other(format!("empty {}", path.display())));
        }
        hash.update(&len.to_le_bytes());
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
    }
    Ok(hash.finish().as_ref().to_vec())
}

pub fn verify_boot_stage(content: &Path, uefi: bool) -> io::Result<()> {
    if (uefi && !content.join("EFI/Microsoft/Boot/BCD").is_file())
        || fs::read(stage_marker(content))? != stage_digest(content)?
    {
        return Err(io::Error::other("boot files missing or changed since staging"));
    }
    Ok(())
}

/// Content copied into the mounted image between mount and unmount.
#[derive(Clone, Copy)]
pub struct MountContent<'a> {
    pub deploy_dir: &'a Path,
    pub templates: &'a Path,
    pub platform: Platform,
    /// PowerShell 7 target engine; installed to `Deploy\Engine`.
    pub engine_dir: Option<&'a Path>,
    /// Self-contained PowerShell 7 runtime; installed to `Deploy\PowerShell`.
    pub powershell_dir: Option<&'a Path>,
}

/// WinPE launcher that replaces the `bddrun.exe` bootstrap with the PS7
/// engine. `%SYSTEMDRIVE%` is `X:` in WinPE.
const WINPESHL_PS7: &str = "[LaunchApps]\r\n%SYSTEMDRIVE%\\Deploy\\PowerShell\\pwsh.exe,-NoLogo -NoProfile -ExecutionPolicy Bypass -File %SYSTEMDRIVE%\\Deploy\\Engine\\Start-Rdt.ps1 -Share %SYSTEMDRIVE%\\Deploy\r\n";

/// Copy the deployment boot layout into a mounted WinPE image, matching the legacy format's
/// `LiteTouchPE.xml`: Deploy scripts/tools/engine, Bootstrap.ini beside them,
/// the `winpeshl.ini` launcher, BDDRUN in System32, and the WinPE unattend.
pub fn deploy_into_mount(
    mount_dir: &Path,
    deploy_dir: &Path,
    templates: &Path,
    platform: Platform,
    engine_dir: Option<&Path>,
    powershell_dir: Option<&Path>,
) -> io::Result<()> {
    let scripts = deploy_dir.join("Scripts");
    let tools = deploy_dir.join("Tools");
    if scripts.is_dir() {
        copy_tree(&scripts, &mount_dir.join("Deploy").join("Scripts"))?;
    }
    if tools.is_dir() {
        copy_tree(&tools, &mount_dir.join("Deploy").join("Tools"))?;
    }
    if let Some(engine) = engine_dir {
        crate::share::copy_engine(engine, &mount_dir.join("Deploy").join("Engine"))?;
    }
    if let Some(powershell) = powershell_dir {
        copy_tree(powershell, &mount_dir.join("Deploy").join("PowerShell"))?;
    }
    copy_file_if_exists(
        &deploy_dir.join("Control").join("Bootstrap.ini"),
        &mount_dir.join("Deploy").join("Scripts").join("Bootstrap.ini"),
    )?;

    let winpeshl = mount_dir.join("Windows").join("system32").join("winpeshl.ini");
    if engine_dir.is_some() && powershell_dir.is_some() {
        if let Some(parent) = winpeshl.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&winpeshl, WINPESHL_PS7)?;
    } else {
        copy_file_if_exists(&templates.join("winpeshl.ini"), &winpeshl)?;
    }

    copy_file_if_exists(
        &templates.join(format!("Unattend_PE_{}.xml", platform.as_str())),
        &mount_dir.join("Unattend.xml"),
    )?;
    copy_file_if_exists(
        &tools.join(platform.as_str()).join("BDDRUN.exe"),
        &mount_dir.join("Windows").join("system32").join("BDDRUN.exe"),
    )?;
    Ok(())
}

/// Executes an [`Invocation`]. Tests substitute a recording runner.
pub trait Runner {
    fn run(&self, invocation: &Invocation) -> io::Result<()>;
    /// Runs clean-up that must happen even after the user cancelled (no cancel check).
    fn run_cleanup(&self, invocation: &Invocation) -> io::Result<()> {
        self.run(invocation)
    }
}

#[derive(Debug, Default)]
pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&self, invocation: &Invocation) -> io::Result<()> {
        crate::progress::check()?;
        self.run_cleanup(invocation)
    }

    fn run_cleanup(&self, invocation: &Invocation) -> io::Result<()> {
        let status = Command::new(&invocation.program).args(&invocation.args).status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "{} exited with {status}",
                invocation.program.display()
            )))
        }
    }
}

/// Run a WIM plan, copying the WinPE source first and deploying content while
/// the image is mounted.
pub fn execute_plan(plan: &BootPlan, content: Option<MountContent<'_>>, runner: &dyn Runner) -> io::Result<()> {
    if let Some(parent) = plan.boot_wim.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::share::copy_file(&plan.winpe_source, &plan.boot_wim)?;
    fs::create_dir_all(&plan.mount_dir)?;

    runner.run(&plan.mount)?;
    let mounted = (|| {
        if let Some(content) = content {
            deploy_into_mount(
                &plan.mount_dir,
                content.deploy_dir,
                content.templates,
                content.platform,
                content.engine_dir,
                content.powershell_dir,
            )?;
        }
        for invocation in &plan.image_ops {
            runner.run(invocation)?;
        }
        runner.run(&plan.unmount)
    })();
    if let Err(error) = mounted {
        // Never leave the image mounted: the next build would reuse a mounted work folder.
        let mut discard = plan.unmount.clone();
        for arg in &mut discard.args {
            if arg.eq_ignore_ascii_case("/Commit") {
                *arg = "/Discard".into();
            }
        }
        let result = match runner.run_cleanup(&discard) {
            Ok(()) => Err(error),
            Err(unmount) => Err(io::Error::new(
                error.kind(),
                format!(
                    "{error}; unmounting {} also failed: {unmount}",
                    plan.mount_dir.display()
                ),
            )),
        };
        let _ = fs::remove_file(&plan.boot_wim);
        return result;
    }
    let result = (|| {
        // DISM /Export-Image appends to an existing WIM, and WinPE boots index 1,
        // so a rebuild must replace the old image instead of adding a second one.
        let parent = plan
            .dest_wim
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let staging = tempfile::Builder::new().prefix(".rdt-wim-").tempdir_in(parent)?;
        let staged = staging.path().join("export.wim");
        let mut export = plan.export.clone();
        let destination_arg = export
            .args
            .iter_mut()
            .find(|arg| arg.starts_with("/DestinationImageFile:"))
            .ok_or_else(|| io::Error::other("WIM export plan has no destination"))?;
        *destination_arg = format!("/DestinationImageFile:{}", staged.display());
        runner.run(&export)?;
        fs::File::options().write(true).open(&staged)?.sync_all()?;
        crate::progress::check()?;
        crate::share::make_writable(&plan.dest_wim)?;
        fs::rename(staged, &plan.dest_wim)?;
        Ok(())
    })();
    // Remove work boot.wim even on error so Bootstrap.ini credentials do not linger.
    let _ = fs::remove_file(&plan.boot_wim);
    result
}

/// Docker image the unelevated boot image build runs wimlib in.
pub const WIMTOOLS_IMAGE: &str = "rdt-wimtools:1";
const WIMTOOLS_DOCKERFILE: &str = "FROM debian:stable-slim\n\
RUN apt-get update && apt-get install -y --no-install-recommends wimtools \
&& rm -rf /var/lib/apt/lists/*\n";

/// Docker's `-v` source: an absolute path (Docker takes a relative one as a
/// volume name) with forward slashes, which Docker Desktop takes on Windows too.
pub(crate) fn docker_volume(host: &Path, guest: &str) -> String {
    let raw = host.display().to_string();
    let text = if raw.starts_with(r"\\?\") {
        raw
    } else {
        std::path::absolute(host)
            .unwrap_or_else(|_| host.to_path_buf())
            .display()
            .to_string()
    };
    let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    };
    format!("{}:{guest}", stripped.replace('\\', "/"))
}

/// The `docker build` that provides [`WIMTOOLS_IMAGE`] (cached after the
/// first run) and the `docker run` that overlays `stage_dir` onto image 1 of
/// `dest_wim` with wimlib. WIM paths are case-insensitive on Windows, so the
/// overlay must be too, or `Windows\system32` would sit beside `System32`.
pub fn plan_docker_overlay(docker_dir: &Path, stage_dir: &Path, dest_wim: &Path) -> [Invocation; 2] {
    let out_dir = dest_wim
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = dest_wim
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = format!("/out/{}", crate::drivers::sh_quote(&name));
    let script = format!(
        "set -e; owner=$(stat -c '%u:%g' /out); \
wimlib-imagex update {target} 1 --command='add /stage /'; \
[ \"$owner\" = '0:0' ] || chown \"$owner\" {target}"
    );
    [
        Invocation {
            program: "docker".into(),
            args: vec![
                "build".into(),
                "-q".into(),
                "-t".into(),
                WIMTOOLS_IMAGE.into(),
                docker_dir.display().to_string(),
            ],
        },
        Invocation {
            program: "docker".into(),
            args: vec![
                "run".into(),
                "--rm".into(),
                "-e".into(),
                "WIMLIB_IMAGEX_IGNORE_CASE=1".into(),
                "-v".into(),
                docker_volume(out_dir, "/out"),
                "-v".into(),
                docker_volume(stage_dir, "/stage:ro"),
                WIMTOOLS_IMAGE.into(),
                "sh".into(),
                "-c".into(),
                script,
            ],
        },
    ]
}

/// Build a LiteTouch boot image without elevation: copy `base_wim` (WinPE
/// with its packages, made once by an elevated DISM build without content)
/// to `dest_wim` and overlay the share content with wimlib in Docker.
/// Drivers need DISM and are not supported here.
pub fn build_wim_in_docker(
    base_wim: &Path,
    dest_wim: &Path,
    work_dir: &Path,
    content: MountContent<'_>,
    runner: &dyn Runner,
) -> io::Result<()> {
    let stage = work_dir.join("stage");
    if stage.exists() {
        fs::remove_dir_all(&stage)?;
    }
    fs::create_dir_all(&stage)?;
    let result = (|| {
        deploy_into_mount(
            &stage,
            content.deploy_dir,
            content.templates,
            content.platform,
            content.engine_dir,
            content.powershell_dir,
        )?;
        let docker_dir = work_dir.join("docker");
        fs::create_dir_all(&docker_dir)?;
        fs::write(docker_dir.join("Dockerfile"), WIMTOOLS_DOCKERFILE)?;
        // Build into a staged copy next to the destination and publish it only when complete.
        let parent = dest_wim
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let staging = tempfile::Builder::new().prefix(".rdt-wim-").tempdir_in(parent)?;
        let staged = staging.path().join(
            dest_wim
                .file_name()
                .ok_or_else(|| io::Error::other("boot image path has no file name"))?,
        );
        crate::share::copy_file(base_wim, &staged)?;
        for invocation in plan_docker_overlay(&docker_dir, &stage, &staged) {
            runner.run(&invocation)?;
        }
        fs::File::options().write(true).open(&staged)?.sync_all()?;
        crate::progress::check()?;
        crate::share::make_writable(dest_wim)?;
        fs::rename(&staged, dest_wim)?;
        Ok(())
    })();
    // Remove staged share content (Bootstrap.ini credentials) regardless of outcome.
    let _ = fs::remove_dir_all(&stage);
    result
}

fn copy_file_if_exists(src: &Path, dest: &Path) -> io::Result<()> {
    if src.is_file() {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        crate::share::copy_file(src, dest)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adk() -> Adk {
        Adk::from_root(Path::new(r"C:\ADK"), Platform::X64)
    }

    #[test]
    fn wim_plan_orders_mount_scratch_drivers_unmount_export() {
        let plan = plan_litertouch_wim(
            &adk(),
            Path::new(r"C:\work"),
            Path::new(r"C:\out\LiteTouchPE_x64.wim"),
            &[PathBuf::from(r"C:\drv\net"), PathBuf::from(r"C:\drv\disk")],
            Some(64),
        );

        assert!(plan.mount.program.ends_with("dism.exe"));
        assert_eq!(plan.mount.args[0], "/Mount-Wim");
        assert!(plan.mount.args[1].contains("boot.wim"));
        assert_eq!(plan.mount.args[2], "/Index:1");
        assert!(plan.mount.args[3].starts_with("/MountDir:"));

        assert_eq!(plan.image_ops.len(), 3 + 2 * WINPE_COMPONENTS.len());
        assert!(Path::new(&plan.image_ops[3].args[2]).ends_with("WinPE_OCs/WinPE-WMI.cab"));
        assert!(Path::new(&plan.image_ops[4].args[2]).ends_with("WinPE_OCs/en-us/WinPE-WMI_en-us.cab"));
        assert_eq!(plan.image_ops[0].args[1], "/Set-ScratchSpace:64");
        assert_eq!(plan.image_ops[1].args[1], "/Add-Driver");
        assert!(plan.image_ops[1].args[2].ends_with(r"drv\net"));
        assert_eq!(plan.image_ops[2].args[2], "/Driver:C:\\drv\\disk");

        assert_eq!(plan.unmount.args[0], "/Unmount-Wim");
        assert_eq!(plan.unmount.args[2], "/Commit");
        assert_eq!(plan.export.args[0], "/Export-Image");
        assert_eq!(plan.export.args[4], "/Compress:max");
    }

    #[test]
    fn iso_plan_uses_etfsboot_and_optional_efi() {
        let bios = plan_iso(
            &adk(),
            Path::new(r"C:\media\Content"),
            Path::new(r"C:\media\out.iso"),
            false,
            true,
            SecureBootCa::Pca2011,
        );
        assert!(bios.program.ends_with("oscdimg.exe"));
        assert_eq!(&bios.args[..4], ["-m", "-o", "-u2", "-udfver102"]);
        assert!(bios.args[4].starts_with("-b"));
        assert!(bios.args[4].ends_with("etfsboot.com"));
        assert_eq!(bios.args[5], r"C:\media\Content");
        assert_eq!(bios.args[6], r"C:\media\out.iso");

        let uefi = plan_iso(
            &adk(),
            Path::new(r"C:\media\Content"),
            Path::new(r"C:\media\out.iso"),
            true,
            true,
            SecureBootCa::Pca2011,
        );
        assert!(uefi.args[4].starts_with("-bootdata:2#p0,e,b"));
        assert!(uefi.args[4].contains("#pEF,e,b"));
        assert!(uefi.args[4].ends_with("efisys.bin"));

        let unattended = plan_iso(
            &adk(),
            Path::new(r"C:\media\Content"),
            Path::new(r"C:\media\out.iso"),
            true,
            false,
            SecureBootCa::Pca2011,
        );
        assert!(unattended.args[4].ends_with("efisys_noprompt.bin"));

        let ca2023 = plan_iso(
            &adk(),
            Path::new(r"C:\media\Content"),
            Path::new(r"C:\media\out.iso"),
            true,
            false,
            SecureBootCa::Uefi2023,
        );
        assert!(ca2023.args[4].ends_with("efisys_noprompt_EX.bin"));
        assert_eq!("2023".parse(), Ok(SecureBootCa::Uefi2023));
        assert!("2019".parse::<SecureBootCa>().is_err());
    }

    struct RecordingRunner(std::cell::RefCell<Vec<Invocation>>);

    impl Runner for RecordingRunner {
        fn run(&self, invocation: &Invocation) -> io::Result<()> {
            self.0.borrow_mut().push(invocation.clone());
            if let Some(path) = invocation
                .args
                .iter()
                .find_map(|arg| arg.strip_prefix("/DestinationImageFile:"))
            {
                assert!(!Path::new(path).exists(), "DISM export appends to existing images");
                fs::write(path, b"new build")?;
            }
            Ok(())
        }
    }

    struct CancelExport;

    impl Runner for CancelExport {
        fn run(&self, invocation: &Invocation) -> io::Result<()> {
            if invocation.args[0] == "/Export-Image" {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
            }
            Ok(())
        }
    }

    struct FailAfterMount(std::cell::RefCell<Vec<Invocation>>);

    impl Runner for FailAfterMount {
        fn run(&self, invocation: &Invocation) -> io::Result<()> {
            if invocation.args[0] == "/Mount-Wim" {
                return Ok(());
            }
            Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"))
        }
        fn run_cleanup(&self, invocation: &Invocation) -> io::Result<()> {
            self.0.borrow_mut().push(invocation.clone());
            Ok(())
        }
    }

    #[test]
    fn a_failure_after_the_mount_discards_the_mounted_image() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let adk = Adk::from_root(&dir.join("adk"), Platform::X64);
        fs::create_dir_all(adk.winpe_wim().parent().unwrap()).unwrap();
        fs::write(adk.winpe_wim(), b"winpe").unwrap();
        let plan = plan_litertouch_wim(&adk, &dir.join("work"), &dir.join("out.wim"), &[], None);

        let runner = FailAfterMount(std::cell::RefCell::new(Vec::new()));
        let error = execute_plan(&plan, None, &runner).unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        let cleanup = runner.0.borrow();
        assert_eq!(cleanup.len(), 1);
        assert_eq!(cleanup[0].args[0], "/Unmount-Wim");
        assert_eq!(cleanup[0].args[2], "/Discard");
        assert!(!dir.join("out.wim").exists());
        assert!(!plan.boot_wim.exists());
    }

    #[test]
    fn an_interrupted_docker_build_keeps_the_published_image() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let deploy = dir.join("share");
        fs::create_dir_all(deploy.join("Control")).unwrap();
        let base = dir.join("base.wim");
        fs::write(&base, b"base image").unwrap();
        let dest = dir.join("out").join("LiteTouchPE_x64.wim");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"published").unwrap();
        let content = MountContent {
            deploy_dir: &deploy,
            templates: &dir.join("templates"),
            platform: Platform::X64,
            engine_dir: None,
            powershell_dir: None,
        };

        let runner = FailAfterMount(std::cell::RefCell::new(Vec::new()));
        assert!(build_wim_in_docker(&base, &dest, &dir.join("work"), content, &runner).is_err());

        assert_eq!(fs::read(&dest).unwrap(), b"published");
        assert!(!dir.join("work/stage").exists());
        assert_eq!(
            fs::read_dir(dest.parent().unwrap()).unwrap().count(),
            1,
            "no staged copy is left"
        );
    }

    struct InspectStageRunner {
        calls: std::cell::RefCell<Vec<Invocation>>,
        stage: PathBuf,
    }

    impl Runner for InspectStageRunner {
        fn run(&self, invocation: &Invocation) -> io::Result<()> {
            if invocation.args[0] == "run" {
                assert!(self.stage.join("Deploy/Engine/Start-Rdt.ps1").is_file());
                assert!(self.stage.join("Deploy/Scripts/Bootstrap.ini").is_file());
                assert!(self.stage.join("Windows/system32/winpeshl.ini").is_file());
            }
            self.calls.borrow_mut().push(invocation.clone());
            Ok(())
        }
    }

    #[test]
    fn docker_build_stages_content_over_a_copy_of_the_base() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let deploy = dir.join("share");
        fs::create_dir_all(deploy.join("Control")).unwrap();
        fs::write(deploy.join("Control").join("Bootstrap.ini"), "[Settings]").unwrap();
        let engine = dir.join("engine");
        let pwsh = dir.join("pwsh");
        fs::create_dir_all(&engine).unwrap();
        fs::create_dir_all(&pwsh).unwrap();
        fs::write(engine.join("Start-Rdt.ps1"), "#").unwrap();
        fs::write(pwsh.join("pwsh.exe"), "pe").unwrap();
        let base = dir.join("base.wim");
        fs::write(&base, b"base image").unwrap();
        let dest = dir.join("out").join("LiteTouchPE_x64.wim");
        let content = MountContent {
            deploy_dir: &deploy,
            templates: &dir.join("templates"),
            platform: Platform::X64,
            engine_dir: Some(&engine),
            powershell_dir: Some(&pwsh),
        };

        let stage = dir.join("work").join("stage");
        let runner = InspectStageRunner {
            calls: std::cell::RefCell::new(Vec::new()),
            stage: stage.clone(),
        };
        build_wim_in_docker(&base, &dest, &dir.join("work"), content, &runner).unwrap();

        assert_eq!(fs::read(&dest).unwrap(), b"base image");
        assert!(!stage.exists(), "stage cleaned up after build");
        assert!(dir.join("work/docker/Dockerfile").is_file());
        let calls = runner.calls.borrow();
        assert_eq!(calls[0].args[..4], ["build", "-q", "-t", WIMTOOLS_IMAGE]);
        let run = calls[1].args.join(" ");
        assert!(run.contains("WIMLIB_IMAGEX_IGNORE_CASE=1"));
        assert!(run.contains("/out/'LiteTouchPE_x64.wim' 1 --command='add /stage /'"));
        assert!(run.contains("chown \"$owner\""));
        assert!(!run.contains('\\'), "docker volumes use forward slashes: {run}");
    }

    #[test]
    fn docker_overlay_mounts_a_bare_file_name_by_absolute_path() {
        let [_, run] = plan_docker_overlay(Path::new("d"), Path::new("stage"), Path::new("boot.wim"));
        let cwd = std::env::current_dir()
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "/");
        assert!(run.args.contains(&format!("{cwd}:/out")), "{:?}", run.args);
        assert!(run.args.contains(&format!("{cwd}/stage:/stage:ro")), "{:?}", run.args);
        assert!(docker_volume(Path::new(r"\\?\C:\foo\bar"), "/out").starts_with("C:/foo/bar:"));
        assert!(docker_volume(Path::new(r"\\?\UNC\srv\share"), "/out").starts_with("//srv/share:"));
    }

    #[test]
    fn execute_plan_replaces_an_existing_boot_image() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let adk = Adk::from_root(&dir.join("adk"), Platform::X64);
        let source = adk.winpe_wim();
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, b"winpe").unwrap();
        let dest = dir.join("LiteTouchPE_x64.wim");
        fs::write(&dest, b"old build").unwrap();
        let plan = plan_litertouch_wim(&adk, &dir.join("work"), &dest, &[], None);

        let runner = RecordingRunner(std::cell::RefCell::new(Vec::new()));
        execute_plan(&plan, None, &runner).unwrap();

        assert_eq!(fs::read(&dest).unwrap(), b"new build");
        assert!(!plan.boot_wim.exists());
        assert_eq!(runner.0.borrow().last().unwrap().args[0], "/Export-Image");

        assert_eq!(
            execute_plan(&plan, None, &CancelExport).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(fs::read(&dest).unwrap(), b"new build");

        // DISM /Export-Image cannot create the destination folder itself.
        let nested = dir.join("new").join("base.wim");
        let plan = plan_litertouch_wim(&adk, &dir.join("work"), &nested, &[], None);
        execute_plan(&plan, None, &runner).unwrap();
        assert!(nested.parent().unwrap().is_dir());
    }

    #[test]
    fn stage_media_boot_copies_adk_media_and_boot_wim() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let adk = Adk::from_root(&dir.join("adk"), Platform::X64);
        let media = adk.media_dir();
        fs::create_dir_all(media.join("Boot")).unwrap();
        fs::create_dir_all(media.join("EFI").join("Boot")).unwrap();
        fs::write(media.join("Boot").join("BCD"), b"bcd").unwrap();
        fs::write(media.join("EFI").join("Boot").join("bootx64.efi"), b"efi").unwrap();
        fs::write(media.join("bootmgr"), b"mgr").unwrap();
        fs::write(dir.join("LiteTouchPE_x64.wim"), b"wim").unwrap();
        let content = dir.join("Content");

        stage_media_boot(&adk, &dir.join("LiteTouchPE_x64.wim"), &content).unwrap();

        assert!(content.join("Boot").join("BCD").is_file());
        assert!(content.join("EFI").join("Boot").join("bootx64.efi").is_file());
        assert!(content.join("bootmgr").is_file());
        assert_eq!(fs::read(content.join("sources").join("boot.wim")).unwrap(), b"wim");
        verify_boot_stage(&content, false).unwrap();
        fs::write(content.join("sources/boot.wim"), b"old").unwrap();
        assert!(verify_boot_stage(&content, false).is_err());
        assert!(stage_media_boot(&adk, &dir.join("missing.wim"), &content).is_err());
        assert!(!stage_marker(&content).exists());
    }
}
