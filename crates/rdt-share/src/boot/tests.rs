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

/// A cancel that ends DISM while it mounts.
struct CancelMount(std::cell::RefCell<Vec<Invocation>>);

impl Runner for CancelMount {
    fn run(&self, invocation: &Invocation) -> io::Result<()> {
        assert_eq!(invocation.args[0], "/Mount-Wim", "nothing goes on after the cancel");
        Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
    }
    fn run_cleanup(&self, invocation: &Invocation) -> io::Result<()> {
        self.0.borrow_mut().push(invocation.clone());
        Err(io::Error::other("nothing is mounted"))
    }
}

#[test]
fn a_cancel_during_the_mount_discards_it_too() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let adk = Adk::from_root(&dir.join("adk"), Platform::X64);
    fs::create_dir_all(adk.winpe_wim().parent().unwrap()).unwrap();
    fs::write(adk.winpe_wim(), b"winpe").unwrap();
    let plan = plan_litertouch_wim(&adk, &dir.join("work"), &dir.join("out.wim"), &[], None);
    let runner = CancelMount(std::cell::RefCell::new(Vec::new()));
    let error = execute_plan(&plan, None, &runner).unwrap_err();
    assert_eq!(error.to_string(), "cancelled", "what failed first is what counts");
    assert_eq!(runner.0.borrow()[0].args[2], "/Discard");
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
        slim: false,
    };

    let runner = FailAfterMount(std::cell::RefCell::new(Vec::new()));
    assert!(build_wim_from_base(&base, &dest, &dir.join("work"), content, Overlay::Docker, &runner).is_err());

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
        slim: false,
    };

    let stage = dir.join("work").join("stage");
    let runner = InspectStageRunner {
        calls: std::cell::RefCell::new(Vec::new()),
        stage: stage.clone(),
    };
    build_wim_from_base(&base, &dest, &dir.join("work"), content, Overlay::Docker, &runner).unwrap();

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

#[test]
fn a_slim_image_is_packed_anew() {
    let (docker, stage, image) = (Path::new("d"), Path::new("/w/stage"), Path::new("/w/boot.wim"));
    let plain = overlay_steps(Overlay::Docker, docker, stage, image, false);
    assert_eq!(plain, plan_docker_overlay(docker, stage, image));
    let slim = overlay_steps(Overlay::Docker, docker, stage, image, true);
    let script = slim[1].args.last().unwrap();
    let (add, pack) = (
        script.find("add /stage /").unwrap(),
        script.find("optimize /out/").unwrap(),
    );
    let owner = script.find("chown").unwrap();
    assert!(add < pack && pack < owner, "{script}");
    let local = overlay_steps(Overlay::Wimlib, docker, stage, image, true);
    assert_eq!(local[0].args[0], "WIMLIB_IMAGEX_IGNORE_CASE=1");
    assert_eq!(
        local[1].args,
        ["optimize", "/w/boot.wim", "--recompress", "--compress=LZX"]
    );
}
