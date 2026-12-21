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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            templates.path().join("Bootstrap.ini"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }

    let share = TempDir::new("fresh-share");
    share.write("Control/CustomSettings.ini", b"operator-rules");

    let result = share::update_share(share.path(), templates.path()).unwrap();

    assert_eq!(result.scripts.files, 1);
    assert_eq!(result.tools.files, 1);
    assert_eq!(share.read("Control/CustomSettings.ini"), "operator-rules");
    assert_eq!(share.read("Control/Bootstrap.ini"), "bootstrap-template");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::metadata(share.path().join("Control/Bootstrap.ini"))
            .unwrap()
            .permissions();
        assert_eq!(permissions.mode() & 0o777, 0o600);
    }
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
    assert!(!media.exists("Content/Deploy/Control/W11/TS.xml"));
    assert_eq!(media.read("Content/Deploy/Control/Machines.xml"), "<machines />");
    assert!(media.exists("Content/Deploy/DriverPacks/Lenovo/21CB/Audio/a.inf"));
}

#[test]
fn refresh_removes_only_published_support_files() {
    let share = sample_share();
    let media = TempDir::new("support");
    for path in [
        "Control/.rdt-atomic-test",
        "Engine/.rdt-import-old/mod.ps1",
        "DriverPacks/.rdt-pack-old/a.inf",
    ] {
        share.write(path, b"incomplete");
    }
    media::update_media(share.path(), media.path(), &media_profile()).unwrap();
    for path in [
        "Control/.rdt-atomic-test",
        "Engine/.rdt-import-old/mod.ps1",
        "DriverPacks/.rdt-pack-old/a.inf",
    ] {
        assert!(!media.exists(&format!("Content/Deploy/{path}")));
    }
    media.write("Content/Deploy/Engine/local.ps1", b"custom");
    fs::remove_file(share.path().join("Engine/Rdt.psm1")).unwrap();
    fs::remove_file(share.path().join("DriverPacks/Lenovo/21CB/Audio/a.inf")).unwrap();
    media::update_media(share.path(), media.path(), &media_profile()).unwrap();
    assert!(!media.exists("Content/Deploy/DriverPacks/Lenovo/21CB/Audio/a.inf"));
    assert!(!media.exists("Content/Deploy/Engine/Rdt.psm1"));
    assert!(media.exists("Content/Deploy/Engine/local.ps1"));
}

#[test]
fn media_catalogs_sequence_references_and_stale_payload_follow_the_profile() {
    let share = sample_share();
    let media = TempDir::new("scope");
    share.write(
        "Control/Applications.xml",
        br#"<applications><application guid="{yes}"><Source>.\Applications\Studio\App</Source></application><application guid="{no}"><Source>.\Applications\Studio\Audio</Source></application><application guid="{bundle}"><Source>.\Applications\Bundle</Source><Dependency>{no}</Dependency></application></applications>"#,
    );
    share.write(
        "Control/ApplicationGroups.xml",
        br#"<applicationGroups><group guid="{folder}"><Member>{yes}</Member><Member>{no}</Member></group></applicationGroups>"#,
    );
    share.write(
        "Control/OperatingSystems.xml",
        br#"<operatingSystems><os guid="{x86}"><ImageFile>.\Operating Systems\x86\os.wim</ImageFile></os><os guid="{x64}"><ImageFile>.\Operating Systems\amd64\os.wim</ImageFile></os></operatingSystems>"#,
    );
    share.write(
        "Control/TaskSequences.xml",
        br#"<taskSequences><ts><ID>W11</ID></ts><ts><ID>WIDE</ID></ts><ts><ID>OUTSIDE</ID></ts></taskSequences>"#,
    );
    share.write(
        "Control/W11/TS.xml",
        br#"<sequence><variable name="OSGUID">{x86}</variable><group disable="True"><step><variable name="OSGUID">{x64}</variable></step></group><step disable="true"><variable name="ApplicationGUID">{no}</variable></step></sequence>"#,
    );
    share.write(
        "Control/WIDE/TS.xml",
        br#"<sequence><variable name="OSGUID">{x64}</variable></sequence>"#,
    );
    share.write("Control/OUTSIDE/TS.xml", b"<sequence/>");
    share.write("Control/OUTSIDE/Unattend.xml", b"<unattend/>");
    share.write(
        "Applications/Studio/App/old.exe",
        b"removed from source after first export",
    );
    share.write(
        "Control/Machines.xml",
        br#"<machines>
  <machine guid="{a}"><SerialNumber>PC-A</SerialNumber><variables>
    <variable name="TaskSequenceID">wide</variable><variable name="ApplicationProfile">{bundle}</variable>
    <variable name="MandatoryApplications">{yes};{no}</variable>
    <variable name="MandatoryApplications001">{missing}</variable><variable name="MandatoryApplications002">{yes}</variable>
    <variable name="Applications001">{no}</variable><variable name="Applications002">{yes}</variable>
    <variable name="OSDComputerName">FIELD-A</variable>
  </variables><applications><application>{YES}</application><application>{no}</application></applications></machine>
  <machine guid="{b}"><SerialNumber>PC-B</SerialNumber><variables>
    <variable name="TaskSequenceID">w11</variable>
  </variables></machine>
</machines>"#,
    );
    let mut broad = media_profile();
    broad.entries.extend(
        rdt_core::profile::parse_definition(
            r#"<SelectionProfile><Include path="Task Sequences"/><Include path="Operating Systems\amd64"/></SelectionProfile>"#,
        )
        .unwrap(),
    );
    media::update_media(share.path(), media.path(), &broad).unwrap();
    assert!(media.exists("Content/Deploy/Control/WIDE/TS.xml"));
    assert!(media.exists("Content/Deploy/Control/OUTSIDE/Unattend.xml"));
    assert!(media.exists("Content/Deploy/Operating Systems/amd64/os.wim"));
    fs::remove_file(share.path().join("Applications/Studio/App/old.exe")).unwrap();
    media.write("Content/Deploy/Control/OfficeRules/settings.ini", b"operator settings");
    media.write("Content/Deploy/Control/OUTSIDE/notes.txt", b"operator notes");
    media.write("Content/Deploy/Applications/Studio/App/notes.txt", b"operator notes");
    let mut profile = media_profile();
    profile.entries.extend(
        rdt_core::profile::parse_definition(
            r#"<SelectionProfile><Include path="Task Sequences"/><Exclude path="Task Sequences\OUTSIDE"/></SelectionProfile>"#,
        )
        .unwrap(),
    );

    let result = media::update_media(share.path(), media.path(), &profile).unwrap();
    let apps = media.read("Content/Deploy/Control/Applications.xml");
    assert!(apps.contains("{yes}"));
    assert!(!apps.contains("{no}") && !apps.contains("{bundle}"));
    let groups = media.read("Content/Deploy/Control/ApplicationGroups.xml");
    assert!(groups.contains("{yes}") && !groups.contains("{no}"));
    let os = media.read("Content/Deploy/Control/OperatingSystems.xml");
    assert!(os.contains("{x86}") && !os.contains("{x64}"));
    let ts = media.read("Content/Deploy/Control/TaskSequences.xml");
    assert!(ts.contains("W11") && !ts.contains("WIDE") && !ts.contains("OUTSIDE"));
    assert!(media.exists("Content/Deploy/Control/W11/TS.xml"));
    assert!(!media.exists("Content/Deploy/Control/WIDE"));
    assert!(!media.exists("Content/Deploy/Control/OUTSIDE/TS.xml"));
    assert!(!media.exists("Content/Deploy/Control/OUTSIDE/Unattend.xml"));
    assert!(!media.exists("Content/Deploy/Operating Systems/amd64"));
    assert!(!media.exists("Content/Deploy/Applications/Studio/App/old.exe"));
    assert_eq!(
        media.read("Content/Deploy/Control/OfficeRules/settings.ini"),
        "operator settings"
    );
    assert_eq!(media.read("Content/Deploy/Control/OUTSIDE/notes.txt"), "operator notes");
    assert_eq!(
        media.read("Content/Deploy/Applications/Studio/App/notes.txt"),
        "operator notes"
    );
    let machines = media.read("Content/Deploy/Control/Machines.xml");
    assert!(machines.contains("PC-A") && machines.contains("FIELD-A"));
    assert!(machines.contains(r#"<variable name="TaskSequenceID">w11</variable>"#));
    assert!(machines.contains(r#"<variable name="MandatoryApplications">{yes}</variable>"#));
    assert!(machines.contains(r#"<variable name="MandatoryApplications001">{yes}</variable>"#));
    assert!(machines.contains(r#"<variable name="Applications001">{yes}</variable>"#));
    assert!(machines.contains("<application>{YES}</application>"));
    assert!(!machines.contains("wide") && !machines.contains("{bundle}") && !machines.contains("{no}"));
    assert!(result.warnings.iter().any(|message| message.contains("WIDE")));
    for id in ["{no}", "{missing}"] {
        assert!(result
            .warnings
            .iter()
            .any(|message| message.contains("machine '{a}'") && message.contains(id)));
    }
}

#[test]
fn legacy_media_cleanup_only_removes_catalogued_files() {
    let share = sample_share();
    let media = TempDir::new("legacy-media");
    media.write(
        "Content/Deploy/Control/TaskSequences.xml",
        br#"<tss><ts><ID>RETIRED</ID></ts></tss>"#,
    );
    media.write(
        "Content/Deploy/Control/OperatingSystems.xml",
        br#"<operatingSystems><os><ImageFile>.\Operating Systems\old\os.wim</ImageFile></os></operatingSystems>"#,
    );
    media.write("Content/Deploy/Control/RETIRED/TS.xml", b"<sequence/>");
    media.write("Content/Deploy/Control/RETIRED/document.txt", b"operator notes");
    media.write("Content/Deploy/Control/OfficeRules/settings.ini", b"operator settings");
    media.write("Content/Deploy/Operating Systems/old/os.wim", b"retired image");
    media.write("Content/Deploy/Operating Systems/old/notes.txt", b"operator notes");

    media::update_media(share.path(), media.path(), &media_profile()).unwrap();

    assert!(!media.exists("Content/Deploy/Control/RETIRED/TS.xml"));
    assert!(!media.exists("Content/Deploy/Control/OperatingSystems.xml"));
    assert!(!media.exists("Content/Deploy/Operating Systems/old/os.wim"));
    assert!(media.exists("Content/Deploy/Control/RETIRED/document.txt"));
    assert!(media.exists("Content/Deploy/Control/OfficeRules/settings.ini"));
    assert!(media.exists("Content/Deploy/Operating Systems/old/notes.txt"));
}

#[test]
fn media_waits_for_the_source_and_recovers_before_loading_the_named_profile() {
    use std::sync::mpsc;
    use std::time::Duration;

    let share = sample_share();
    let media_dir = TempDir::new("locked-media");
    let lock = rdt_share::mutation::ShareLock::acquire(share.path()).unwrap();
    let (started, ready) = mpsc::channel();
    let (finished, result) = mpsc::channel();
    let (source, destination) = (share.path().to_path_buf(), media_dir.path().to_path_buf());
    // Not scoped: a worker still blocked after the timeout must not keep the test waiting.
    let worker = std::thread::spawn(move || {
        started.send(()).unwrap();
        let update = media::update_media_profile(&source, &destination, "Media");
        finished.send(update).unwrap();
    });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    let prior = result.recv_timeout(Duration::from_millis(100));
    share.write(".rdt-state/control/0", PROFILES.as_bytes());
    share.write(
        ".rdt-state/control/ready.json",
        br#"[{"path":"Control/SelectionProfiles.xml","replace":true}]"#,
    );
    drop(lock);
    assert!(matches!(prior, Err(mpsc::RecvTimeoutError::Timeout)));
    assert_eq!(
        result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().profile,
        "Media"
    );
    worker.join().unwrap();
    assert!(share.exists("Control/SelectionProfiles.xml"));
    assert!(!share.exists(".rdt-state/control"));
    assert!(media_dir.exists("Content/Deploy/Applications/Studio/App/setup.exe"));
}

#[test]
fn a_bounded_lock_wait_reports_the_share_busy_instead_of_hanging() {
    use rdt_share::mutation::ShareLock;
    use std::time::{Duration, Instant};

    let share = sample_share();
    let held = ShareLock::acquire(share.path()).unwrap();
    let started = Instant::now();
    let error = ShareLock::acquire_within(share.path(), Duration::from_millis(200))
        .err()
        .expect("a held lock times out");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(error.to_string().contains("share busy"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(held);
    assert!(ShareLock::acquire_within(share.path(), Duration::from_millis(200)).is_ok());
}

#[test]
fn media_reads_an_initialized_source_without_write_access_to_its_lock() {
    let share = sample_share();
    let media_dir = TempDir::new("readonly-source-media");
    drop(rdt_share::mutation::ShareLock::acquire(share.path()).unwrap());
    let lock = share.path().join(".rdt-state/write.lock");
    let writable = fs::metadata(&lock).unwrap().permissions();
    let mut readable = writable.clone();
    readable.set_readonly(true);
    fs::set_permissions(&lock, readable).unwrap();
    share.write(".rdt-state/control/0", b"unprepared transaction");

    let result = media::update_media(share.path(), media_dir.path(), &media_profile());

    fs::set_permissions(lock, writable).unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert!(share.exists(".rdt-state/control/0"));
    assert!(media_dir.exists("Content/Deploy/Applications/Studio/App/setup.exe"));
}

#[test]
fn media_skips_staged_control_replacements_of_an_unfinished_source_transaction() {
    let share = sample_share();
    let media_dir = TempDir::new("unfinished-source-transaction");
    drop(rdt_share::mutation::ShareLock::acquire(share.path()).unwrap());
    share.write(".rdt-state/control/preparing.json", b"[]");
    share.write("Control/.rdt-atomic-catalog", b"partially written catalog");
    share.write("Applications/Studio/App/.rdt-atomic-setup", b"partially written file");

    media::update_media(share.path(), media_dir.path(), &media_profile()).unwrap();

    assert!(media_dir.exists("Content/Deploy/Applications/Studio/App/setup.exe"));
    assert!(!media_dir.exists("Content/Deploy/Control/.rdt-atomic-catalog"));
    assert!(!media_dir.exists("Content/Deploy/Applications/Studio/App/.rdt-atomic-setup"));
    assert!(share.exists(".rdt-state/control/preparing.json"));
}

#[test]
fn invalid_media_manifest_cannot_remove_an_operator_file() {
    let share = sample_share();
    let media_dir = TempDir::new("invalid-media-manifest");
    media_dir.write("Content/Deploy/Control/OfficeRules/settings.ini", b"operator settings");
    media_dir.write(
        ".rdt-media-files.json",
        br#"["Content/Deploy/Applications/../Control/OfficeRules/settings.ini"]"#,
    );

    let error = media::update_media(share.path(), media_dir.path(), &media_profile()).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(
        media_dir.read("Content/Deploy/Control/OfficeRules/settings.ini"),
        "operator settings"
    );
    assert!(media::require_complete(media_dir.path()).is_ok());
}

#[test]
fn unfinished_media_reuses_completed_files_and_replaces_wrong_same_size_files() {
    let share = sample_share();
    let media = TempDir::new("resume");
    media.write(".rdt-media-incomplete", b"resume");
    media.write(".rdt-media-work/0", b"partially copied");
    let verified = "Content/Deploy/Applications/Studio/App/setup.exe";
    let wrong = "Content/Deploy/Operating Systems/x86/os.wim";
    media.write(verified, b"app");
    media.write(wrong, b"bad");
    let stamp = fs::metadata(media.path().join(verified)).unwrap().modified().unwrap();
    assert!(media::require_complete(media.path()).is_err());
    let result = media::update_media(share.path(), media.path(), &media_profile()).unwrap();
    assert!(result.reused_files >= 1);
    assert_eq!(
        fs::metadata(media.path().join(verified)).unwrap().modified().unwrap(),
        stamp
    );
    assert_eq!(media.read(wrong), "x86");
    assert!(!media.exists(".rdt-media-work"));
    assert!(media::require_complete(media.path()).is_ok());
}

#[test]
fn narrower_media_retry_removes_a_replacement_only_if_it_was_published() {
    let share = sample_share();
    let media_dir = TempDir::new("recover-replacements");
    let published = "Content/Deploy/Applications/Studio/App/setup.exe";
    let operator_file = "Content/Deploy/Applications/Studio/App/operator.exe";
    media_dir.write(published, b"published replacement");
    media_dir.write(operator_file, b"operator's original file");
    media_dir.write(".rdt-media-files.json", b"[]");
    media_dir.write(".rdt-media-incomplete", b"resume");
    media_dir.write(
        ".rdt-media-work/replacements.json",
        format!(r#"["{published}","{operator_file}"]"#).as_bytes(),
    );
    media_dir.write(".rdt-media-work/1", b"unpublished replacement");
    let mut profile = media_profile();
    profile.entries.extend(
        rdt_core::profile::parse_definition(
            r#"<SelectionProfile><Exclude path="Applications\Studio\App"/></SelectionProfile>"#,
        )
        .unwrap(),
    );

    media::update_media(share.path(), media_dir.path(), &profile).unwrap();

    assert!(!media_dir.exists(published));
    assert_eq!(media_dir.read(operator_file), "operator's original file");
    assert!(media::require_complete(media_dir.path()).is_ok());
}

#[test]
fn narrower_media_retry_reads_publication_from_the_journaled_stages() {
    let share = sample_share();
    let media_dir = TempDir::new("recover-stages");
    let app = "Content/Deploy/Applications/Studio/App";
    let published = format!("{app}/setup.exe");
    let operator_file = format!("{app}/operator.exe");
    media_dir.write(&published, b"published replacement");
    media_dir.write(&operator_file, b"operator's original file");
    media_dir.write(&format!("{app}/.rdt-media-stage-1"), b"unpublished replacement");
    media_dir.write(".rdt-media-files.json", b"[]");
    media_dir.write(".rdt-media-incomplete", b"resume");
    media_dir.write(
        ".rdt-media-work/replacements.json",
        format!(r#"["{published}","{operator_file}"]"#).as_bytes(),
    );
    media_dir.write(
        ".rdt-media-work/stages.json",
        format!(r#"["{app}/.rdt-media-stage-0","{app}/.rdt-media-stage-1"]"#).as_bytes(),
    );
    let mut profile = media_profile();
    profile.entries.extend(
        rdt_core::profile::parse_definition(
            r#"<SelectionProfile><Exclude path="Applications\Studio\App"/></SelectionProfile>"#,
        )
        .unwrap(),
    );

    media::update_media(share.path(), media_dir.path(), &profile).unwrap();

    assert!(!media_dir.exists(&published));
    assert_eq!(media_dir.read(&operator_file), "operator's original file");
    assert!(!media_dir.exists(&format!("{app}/.rdt-media-stage-1")));
    assert!(media::require_complete(media_dir.path()).is_ok());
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
