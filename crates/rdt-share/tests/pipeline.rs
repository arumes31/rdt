//! Integration tests for the share/media pipeline on synthetic legacy shares.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rdt_core::profile::Profile;
use rdt_share::{boot, content, media, share};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Unique temp dir that removes itself on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("rdt-share-{}-{}-{}", std::process::id(), label, n));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let full = self.0.join(rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, bytes).unwrap();
    }

    fn exists(&self, rel: &str) -> bool {
        self.0.join(rel).exists()
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.0.join(rel)).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PROFILES: &str = r#"<selectionProfiles>
  <selectionProfile guid="{8d3df1e2-7c59-4a0b-9f5f-2f0f0b7c1a11}" enable="True">
    <Name>Media</Name>
    <Comments>test</Comments>
    <ReadOnly>False</ReadOnly>
    <Definition>&lt;SelectionProfile&gt;&lt;Include path="Applications" /&gt;&lt;Exclude path="Applications\Studio\Audio" /&gt;&lt;Include path="Applications\Studio\Audio\Mix" /&gt;&lt;Include path="Operating Systems\x86" /&gt;&lt;/SelectionProfile&gt;</Definition>
  </selectionProfile>
</selectionProfiles>"#;

fn media_profile() -> Profile {
    Profile::parse_all(PROFILES).unwrap().remove(0)
}

/// A share with rules, scripts, tools, boot media and catalog content.
fn sample_share() -> TempDir {
    let share = TempDir::new("share");
    share.write("Control/CustomSettings.ini", b"[Settings]\nPriority=Default\n");
    share.write("Control/Settings.xml", b"<Settings />");
    share.write("Control/Bootstrap.ini", b"[Settings]\nPriority=Default\n");
    share.write("Control/TaskSequences.xml", b"<tss />");
    share.write("Control/Machines.xml", b"<machines />");
    share.write("DriverPacks/Lenovo/21CB/Audio/a.inf", b"[Version]");
    share.write("Control/W11/TS.xml", b"<sequence />");
    share.write("Scripts/LiteTouch.vbs", b"' engine");
    share.write("Scripts/Autorun.inf", b"[AutoRun]");
    share.write("Tools/x64/tool.exe", b"MZ");
    share.write("Engine/Rdt.psm1", b"# ps7 engine");
    share.write("Applications/Studio/App/setup.exe", b"app");
    share.write("Applications/Studio/Audio/ledger.exe", b"excluded");
    share.write("Applications/Studio/Audio/Mix/pay.exe", b"re-included");
    share.write("Applications/Other/readme.txt", b"other");
    share.write("Operating Systems/x86/os.wim", b"x86");
    share.write("Operating Systems/amd64/os.wim", b"amd64");
    share.write("Packages/pkg.cab", b"pkg");
    share.write("Task Sequences/TS/ts.xml", b"<sequence />");
    share.write("Boot/LiteTouchPE_x64.wim", b"wim");
    share.write("Boot/LiteTouchPE_x64.iso", b"iso");
    share
}

#[test]
fn replicate_honours_profile_and_keeps_reincluded_descendant() {
    let share = sample_share();
    let dest = TempDir::new("content");
    let stats = content::replicate(share.path(), dest.path(), &media_profile()).unwrap();

    assert_eq!(stats.files, 4);
    assert!(dest.exists("Applications/Studio/App/setup.exe"));
    assert!(!dest.exists("Applications/Studio/Audio/ledger.exe"));
    assert!(dest.exists("Applications/Studio/Audio/Mix/pay.exe"));
    assert!(dest.exists("Applications/Other/readme.txt"));
    assert!(dest.exists("Operating Systems/x86/os.wim"));
    assert!(!dest.exists("Operating Systems/amd64/os.wim"));
    assert!(!dest.exists("Packages/pkg.cab"));
    assert!(!dest.exists("Task Sequences/TS/ts.xml"));
}

#[test]
fn replicate_refuses_destination_inside_share() {
    let share = sample_share();
    let err = content::replicate(share.path(), &share.path().join("Media"), &media_profile()).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn update_share_seeds_skeleton_and_keeps_control_edits() {
    let templates = TempDir::new("templates");
    templates.write("Distribution/Scripts/LiteTouch.vbs", b"engine");
    templates.write("Distribution/Tools/x64/tool.exe", b"MZ");
    templates.write("Bootstrap.ini", b"bootstrap-template");
    templates.write("CustomSettings.ini", b"custom-template");
    templates.write("Settings.xml", b"<Settings />");
    templates.write("SelectionProfiles.xml", PROFILES.as_bytes());
    templates.write("Unattend_x64.xml", b"<unattend />");

    let share = TempDir::new("fresh-share");
    share.write("Control/CustomSettings.ini", b"operator-rules");

    let result = share::update_share(share.path(), templates.path()).unwrap();

    assert_eq!(result.scripts.files, 1);
    assert_eq!(result.tools.files, 1);
    assert_eq!(share.read("Control/CustomSettings.ini"), "operator-rules");
    assert_eq!(share.read("Control/Bootstrap.ini"), "bootstrap-template");
    assert_eq!(share.read("Control/SelectionProfiles.xml"), PROFILES);
    assert!(share.exists("Scripts/LiteTouch.vbs"));
    assert!(share.exists("Tools/x64/tool.exe"));
    assert!(share.exists("Boot"));
    assert_eq!(share.read("Templates/Unattend_x64.xml"), "<unattend />");
    for dir in share::CONTENT_DIRS {
        assert!(share.exists(dir), "missing content dir {dir}");
    }
}

#[test]
fn update_media_builds_content_tree() {
    let share = sample_share();
    let media = TempDir::new("media");

    let result = media::update_media(share.path(), media.path(), &media_profile()).unwrap();

    assert_eq!(result.profile, "Media");
    assert_eq!(result.boot_images, 1);
    assert_eq!(result.content.files, 4);

    assert!(media.exists("Content/Deploy/Control/Bootstrap.ini"));
    assert!(media
        .read("Content/Deploy/Control/Bootstrap.ini")
        .contains("Priority=Default"));
    assert!(media.exists("Content/Deploy/Control/CustomSettings.ini"));
    assert!(media.exists("Content/Deploy/Control/Settings.xml"));
    assert!(media.exists("Content/Deploy/Scripts/LiteTouch.vbs"));
    assert!(media.exists("Content/Deploy/Tools/x64/tool.exe"));
    assert!(media.exists("Content/Deploy/Engine/Rdt.psm1"));
    assert!(media.exists("Content/Deploy/Boot/LiteTouchPE_x64.wim"));
    assert!(!media.exists("Content/Deploy/Boot/LiteTouchPE_x64.iso"));
    assert!(media.exists("Content/Deploy/Applications/Studio/App/setup.exe"));
    assert!(!media.exists("Content/Deploy/Applications/Studio/Audio/ledger.exe"));
    assert!(media.exists("Content/Deploy/Applications/Studio/Audio/Mix/pay.exe"));
    assert!(!media.exists("Content/Deploy/Operating Systems/amd64/os.wim"));
    assert!(media.exists("Content/autorun.inf"));
    assert!(media.exists("Content/Deploy/Scripts/Media.tag"));
    assert!(media.exists("Content/Deploy/Control/TaskSequences.xml"));
    assert!(media.exists("Content/Deploy/Control/W11/TS.xml"));
    assert_eq!(media.read("Content/Deploy/Control/Machines.xml"), "<machines />");
    assert!(media.exists("Content/Deploy/DriverPacks/Lenovo/21CB/Audio/a.inf"));
}

#[test]
fn install_engine_replaces_engine_and_skips_tests() {
    let share = TempDir::new("engine-share");
    let engine = TempDir::new("engine");
    engine.write("Rdt.psm1", b"module");
    engine.write("Start-Rdt.ps1", b"entry");
    engine.write("tests/Rdt.Tests.ps1", b"tests");

    let stats = share::install_engine(share.path(), engine.path()).unwrap();

    assert_eq!(stats.files, 2);
    assert!(share.exists("Engine/Rdt.psm1"));
    assert!(share.exists("Engine/Start-Rdt.ps1"));
    assert!(!share.exists("Engine/tests/Rdt.Tests.ps1"));
}

#[test]
fn boot_mount_installs_ps7_engine_and_launcher() {
    let root = TempDir::new("boot-mount");
    root.write("templates/winpeshl.ini", b"[LaunchApps]\r\nlegacy.exe");
    root.write("templates/Unattend_PE_x64.xml", b"<unattend />");
    root.write("deploy/Control/Bootstrap.ini", b"[Settings]");
    root.write("deploy/Scripts/LiteTouch.vbs", b"legacy");
    root.write("deploy/Tools/x64/BDDRUN.exe", b"MZ");
    root.write("engine/Rdt.psm1", b"module");
    root.write("engine/Start-Rdt.ps1", b"entry");
    root.write("engine/tests/Rdt.Tests.ps1", b"tests");
    root.write("ps/pwsh.exe", b"MZ");

    let mount = root.path().join("mount");
    boot::deploy_into_mount(
        &mount,
        &root.path().join("deploy"),
        &root.path().join("templates"),
        rdt_share::settings::Platform::X64,
        Some(&root.path().join("engine")),
        Some(&root.path().join("ps")),
    )
    .unwrap();

    assert!(mount.join("Deploy/Engine/Start-Rdt.ps1").is_file());
    assert!(!mount.join("Deploy/Engine/tests/Rdt.Tests.ps1").exists());
    assert!(mount.join("Deploy/PowerShell/pwsh.exe").is_file());
    assert!(mount.join("Windows/system32/BDDRUN.exe").is_file());
    assert!(mount.join("Unattend.xml").is_file());
    let winpeshl = fs::read_to_string(mount.join("Windows/system32/winpeshl.ini")).unwrap();
    assert!(winpeshl.contains("pwsh.exe"));
    assert!(winpeshl.contains("Start-Rdt.ps1"));
    assert!(!winpeshl.contains("legacy.exe"));
}

#[test]
fn update_media_preserves_media_specific_rules() {
    let share = sample_share();
    let media = TempDir::new("media-rules");
    media.write("Content/Deploy/Control/Bootstrap.ini", b"media-bootstrap");
    media.write("Content/Deploy/Control/CustomSettings.ini", b"media-rules");
    media.write("Content/Deploy/Control/Settings.xml", b"media-settings");

    media::update_media(share.path(), media.path(), &media_profile()).unwrap();

    assert_eq!(media.read("Content/Deploy/Control/Bootstrap.ini"), "media-bootstrap");
    assert_eq!(media.read("Content/Deploy/Control/CustomSettings.ini"), "media-rules");
    assert_eq!(media.read("Content/Deploy/Control/Settings.xml"), "media-settings");
}

#[test]
fn copy_tree_replaces_read_only_files() {
    let root = TempDir::new("readonly-copy");
    root.write("src/install.wim", b"new");
    root.write("dest/install.wim", b"old");
    let dest = root.path().join("dest").join("install.wim");
    let mut perms = std::fs::metadata(&dest).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&dest, perms).unwrap();

    share::copy_tree(&root.path().join("src"), &root.path().join("dest")).unwrap();

    assert_eq!(root.read("dest/install.wim"), "new");
}
