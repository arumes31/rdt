//! Copies of a share that keeps its passwords on the server: they must work without that server.
//! One test, in a program of its own: it sets RDT_PASSWORDS_DIR for the whole process.

use std::fs;
use std::path::Path;

use rdt_share::media::update_media_profile;
use rdt_share::mutation::write_control;
use rdt_share::passwords::{Store, MARKER};
use rdt_share::sync::{sync_share, SyncOptions};

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn media_and_branch_shares_carry_the_passwords_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let (share, folder) = (dir.path().join("share"), dir.path().join("passwords"));
    std::env::set_var("RDT_PASSWORDS_DIR", &folder);
    write(
        &share,
        "Control/CustomSettings.ini",
        "[Default]\r\nAdminPassword=Example-1\r\n",
    );
    write(
        &share,
        "Control/Machines.xml",
        "<machines><machine guid=\"{A}\"><SerialNumber>S-1</SerialNumber><variables><variable name=\"BDEPin\">1234</variable></variables></machine></machines>",
    );
    write(
        &share,
        "Control/SelectionProfiles.xml",
        "<selectionProfiles><selectionProfile guid=\"{P}\" enable=\"True\"><Name>Everything</Name><Definition>&lt;SelectionProfile&gt;&lt;Include path=\"Applications\" /&gt;&lt;/SelectionProfile&gt;</Definition></selectionProfile></selectionProfiles>",
    );
    write(&share, "Scripts/a.txt", "x");
    write(&share, "Tools/a.txt", "x");
    let mut store = Store::create(&share, &folder).unwrap();
    let changes = store.collect().unwrap();
    let refs: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
    store.publish(|| write_control(&share, &refs)).unwrap();
    let blank = |name: &str| {
        let text = fs::read_to_string(share.join(name)).unwrap();
        !text.contains("Example-1") && !text.contains("1234")
    };
    assert!(blank("Control/CustomSettings.ini") && share.join(MARKER).is_file());

    let media = dir.path().join("media");
    let done = update_media_profile(&share, &media, "Everything").unwrap();
    assert!(
        done.warnings.iter().any(|w| w.contains("passwords")),
        "{:?}",
        done.warnings
    );
    let read = |root: &Path, name: &str| fs::read_to_string(root.join(name)).unwrap();
    let deploy = media.join("Content/Deploy");
    assert!(read(&deploy, "Control/CustomSettings.ini").contains("AdminPassword=Example-1"));
    assert!(read(&deploy, "Control/Machines.xml").contains(">1234<") && !deploy.join(MARKER).exists());

    let branch = dir.path().join("branch");
    sync_share(&share, &branch, &SyncOptions::default()).unwrap();
    assert!(read(&branch, "Control/Machines.xml").contains(">1234<") && !branch.join(MARKER).exists());
    // Nothing changed: the next run copies nothing.
    let again = sync_share(
        &share,
        &branch,
        &SyncOptions {
            delete: true,
            ..SyncOptions::default()
        },
    )
    .unwrap();
    assert_eq!((again.copied_files, again.deleted_files), (0, 0));
    assert!(
        blank("Control/CustomSettings.ini") && blank("Control/Machines.xml"),
        "the share stays without passwords"
    );

    // On another computer the store is missing: an error, never media with empty passwords.
    std::env::set_var("RDT_PASSWORDS_DIR", dir.path().join("elsewhere"));
    let error = update_media_profile(&share, &dir.path().join("media2"), "Everything").unwrap_err();
    assert!(error.to_string().contains("on its server"), "{error}");
    assert!(sync_share(&share, &dir.path().join("branch2"), &SyncOptions::default()).is_err());
}
