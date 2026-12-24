use super::super::mdt::tests::shares;
use super::super::testing::{seed, APP, IMAGE};
use super::*;

fn read(path: PathBuf) -> String {
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn everything_comes_over_once_and_a_second_run_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    let watch = Watch::default();
    let done = import(&old, &new, &Selection::default(), &watch).unwrap();
    assert_eq!(done.done["applications"], ["Tool", "Suite", "Lost"]);
    assert_eq!(done.done["sequences"], ["Windows 11"]);
    assert_eq!(done.done["drivers"], ["2 driver(s)"]);
    assert_eq!(done.done["rules"], ["CustomSettings.ini"]);
    assert_eq!(done.skipped.len(), 1, "{:?}", done.skipped);
    assert!(done.skipped[0].contains("Bootstrap.from-mdt.ini"));
    assert_eq!((done.copied_files, done.reused_files), (6, 0));
    assert!(old.join("Applications/Tool/setup.exe").exists(), "copied, not moved");
    for path in [
        "Applications/Tool/setup.exe",
        "Operating Systems/W11/install.wim",
        "Out-of-Box Drivers/Net/e1/e1.inf",
        "Scripts/Own.wsf",
        "Control/W11/Unattend.xml",
    ] {
        assert!(new.join(path).is_file(), "{path}");
    }
    assert!(!new.join("Scripts/ZTIGather.wsf").exists() && !new.join("Boot").exists());
    assert!(read(new.join("Control/W11/TS.xml")).contains(r"%DEPLOYROOT%\Tools\a.exe"));
    assert!(read(new.join("Control/CustomSettings.ini")).contains("\r\n;SLShare="));
    assert!(read(new.join("Control/Bootstrap.ini")).contains("deploy01"));
    assert!(read(new.join("Control/Applications.xml")).contains("<Extra>kept</Extra>"));
    assert!(new.join(done.report.replace('\\', "/")).is_file());

    let catalog = Catalog::load(&new).unwrap();
    assert!(catalog.broken.is_empty());
    assert!(catalog.has(Kind::Application, APP) && catalog.has(Kind::System, IMAGE) && catalog.has_sequence("W11"));
    assert_eq!(catalog.groups(Kind::Driver).len(), 2);
    assert!(catalog.profile("WinPE").is_some());

    let again = import(&old, &new, &Selection::default(), &watch).unwrap();
    assert_eq!(again.copied_files, 0);
    assert!(!again.done.contains_key("applications") && again.skipped.iter().any(|s| s.contains("already")));
    let replaced = Selection {
        replace: true,
        ..Selection::default()
    };
    let again = import(&old, &new, &replaced, &watch).unwrap();
    assert_eq!((again.copied_files, again.reused_files), (0, 6));
    assert_eq!(Catalog::load(&new).unwrap().items(Kind::Application).len(), 3);
    assert_eq!(Catalog::load(&new).unwrap().groups(Kind::Driver)[1].members.len(), 1);
}

#[test]
fn a_choice_brings_what_it_needs_and_leaves_foreign_folders_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    seed(
        &new,
        &[
            (
                "Control/Applications.xml",
                "<applications>\r\n  <application guid=\"{b1}\"><Name>Other</Name><Source>.\\Applications\\Lost</Source></application>\r\n</applications>",
            ),
            ("Control/DriverGroups.xml", r#"<groups><group guid="{g1}"><Name>Other</Name></group></groups>"#),
        ],
    );
    let watch = Watch::default();
    let choice = Selection {
        items: vec!["sequence:W11".into(), "application:a3".into(), "drivers:WinPE".into()],
        ..Selection::default()
    };
    let done = import(&old, &new, &choice, &watch).unwrap();
    assert_eq!(done.done["applications"], ["Tool"]);
    assert_eq!(
        done.added,
        [
            "Tool (needed by Windows 11 (W11))",
            "Windows (needed by Windows 11 (W11))"
        ]
    );
    assert!(
        done.skipped
            .iter()
            .any(|s| s.contains("'Lost'") && s.contains("belongs to 'Other'")),
        "{:?}",
        done.skipped
    );
    assert_eq!(read(new.join("Applications/Tool/setup.exe")), "MZ");
    assert!(!new.join("Out-of-Box Drivers/Disk").exists() && !done.done.contains_key("rules"));
    let catalog = Catalog::load(&new).unwrap();
    assert_eq!(catalog.items(Kind::Application).len(), 2);
    let groups = catalog.groups(Kind::Driver);
    assert_eq!(
        (groups[1].name.as_str(), groups[1].members.as_slice()),
        (r"WinPE\Net", ["d1".to_string()].as_slice())
    );
    assert_ne!(groups[1].guid, "g1", "a folder of another name keeps its GUID");

    for wrong in [
        Selection {
            kinds: vec!["everything".into()],
            ..Selection::default()
        },
        Selection {
            items: vec!["application:none".into()],
            ..Selection::default()
        },
    ] {
        assert_eq!(
            import(&old, &new, &wrong, &watch).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

/// The catalogs are written long after they were read.
#[test]
fn what_somebody_makes_during_the_copy_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    let big = File::create(old.join("Applications/Tool/big.bin")).unwrap();
    big.set_len(256 << 20).unwrap();
    drop(big);
    let watch = Watch::default();
    let done = std::thread::scope(|scope| {
        let done = scope.spawn(|| import(&old, &new, &Selection::default(), &watch));
        while watch.progress().step != "Copying" {
            std::thread::yield_now();
        }
        seed(
            &new,
            &[
                ("Control/W11/TS.xml", "<sequence name=\"mine\"/>"),
                (
                    "Control/TaskSequences.xml",
                    r#"<tss><ts guid="{mine}"><Name>Mine</Name><ID>w11</ID></ts></tss>"#,
                ),
                ("Control/CustomSettings.ini", "[Default]\nMine=1\n"),
            ],
        );
        assert_eq!(watch.progress().step, "Copying", "still in time");
        done.join().unwrap().unwrap()
    });
    assert!(read(new.join("Control/W11/TS.xml")).contains("mine"));
    assert!(read(new.join("Control/CustomSettings.ini")).contains("Mine=1"));
    assert!(!read(new.join("Control/TaskSequences.xml")).contains("{4}"));
    assert!(
        done.skipped.iter().any(|s| s.contains("another task sequence")),
        "{:?}",
        done.skipped
    );
}

/// Two files that differ only in case make a share on Linux unusable.
#[test]
fn a_replaced_file_keeps_its_letter_case() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    seed(
        &new,
        &[
            ("Control/customsettings.ini", "[Default]\n"),
            ("Control/w11/ts.xml", "<sequence/>"),
        ],
    );
    let replace = Selection {
        replace: true,
        ..Selection::default()
    };
    import(&old, &new, &replace, &Watch::default()).unwrap();
    assert!(read(new.join("Control/customsettings.ini")).contains("TaskSequenceID=W11"));
    assert!(read(new.join("Control/w11/ts.xml")).contains("%DEPLOYROOT%"));
    assert!(Catalog::load(&new).unwrap().broken.is_empty());
}

#[test]
fn files_of_the_new_share_are_replaced_only_on_request() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    seed(&old, &[("$OEM$/$1/a.txt", "theirs"), ("$OEM$/$1/b.txt", "theirs")]);
    // No catalog of the new share names these.
    seed(
        &new,
        &[("Applications/Tool/setup.exe", "mine"), ("$OEM$/$1/a.txt", "mine")],
    );
    let watch = Watch::default();
    let done = import(&old, &new, &Selection::default(), &watch).unwrap();
    assert_eq!(read(new.join("Applications/Tool/setup.exe")), "mine");
    assert_eq!(read(new.join("$OEM$/$1/a.txt")), "mine");
    assert_eq!(read(new.join("$OEM$/$1/b.txt")), "theirs");
    assert_eq!(done.done["applications"], ["Suite", "Lost"]);
    for part in [
        r"'Tool': the new share has another Applications\Tool\setup.exe",
        r"$OEM$\$1\a.txt: ",
    ] {
        assert!(
            done.skipped.iter().any(|s| s.contains(part)),
            "{part}: {:?}",
            done.skipped
        );
    }

    let replace = Selection {
        replace: true,
        ..Selection::default()
    };
    import(&old, &new, &replace, &watch).unwrap();
    assert_eq!(read(new.join("Applications/Tool/setup.exe")), "MZ");
    assert_eq!(read(new.join("$OEM$/$1/a.txt")), "theirs");

    // The same GUID, but the folder belongs to something else here.
    let apps = format!(
        r#"<applications><application guid="{APP}"><Name>Tool</Name><Source>.\Applications\Moved</Source></application><application guid="{{b1}}"><Name>Other</Name><Source>.\Applications\Tool</Source></application></applications>"#
    );
    seed(
        &new,
        &[
            ("Control/Applications.xml", &apps),
            ("Applications/Tool/setup.exe", "mine"),
        ],
    );
    let done = import(&old, &new, &replace, &watch).unwrap();
    assert_eq!(read(new.join("Applications/Tool/setup.exe")), "mine");
    assert!(
        done.skipped
            .iter()
            .any(|s| s.contains("'Tool'") && s.contains("belongs to 'Other'")),
        "{:?}",
        done.skipped
    );
}

#[test]
fn editions_of_one_image_can_come_one_after_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    let edition = |guid: &str, index: u32| {
        format!(
            r#"<os guid="{guid}"><Name>W{index}</Name><Source>.\Operating Systems\W11</Source><ImageFile>.\Operating Systems\W11\install.wim</ImageFile><ImageIndex>{index}</ImageIndex></os>"#
        )
    };
    let both = format!("<oss>{}{}</oss>", edition(IMAGE, 1), edition("{e2}", 2));
    seed(&old, &[("Control/OperatingSystems.xml", &both)]);
    for (id, replace) in [(key(IMAGE), false), ("e2".into(), false), (key(IMAGE), true)] {
        let choice = Selection {
            items: vec![format!("system:{id}")],
            replace,
            ..Selection::default()
        };
        let done = import(&old, &new, &choice, &Watch::default()).unwrap();
        assert_eq!(done.skipped, Vec::<String>::new());
    }
    assert_eq!(Catalog::load(&new).unwrap().items(Kind::System).len(), 2);
}

#[test]
fn passwords_of_the_old_share_go_to_the_store_or_stay_away() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    let answer = "<unattend><AdministratorPassword><Value>sample-value</Value></AdministratorPassword></unattend>";
    let rules = "[Settings]\r\nPriority=Default\r\n[Default]\r\nAdminPassword=sample-value\r\n;OldPassword=sample-value\r\nUserPassword=sample-value\r\n";
    seed(
        &old,
        &[
            ("Control/CustomSettings.ini", rules),
            ("Control/Bootstrap.ini", rules),
            ("Control/W11/Unattend.xml", answer),
            ("Control/W11/Copy of Unattend.xml", answer),
            ("Control/W11/notes.txt", "AdminPassword=sample-value"),
            ("Control/W11/plain.txt", "nothing"),
        ],
    );
    let everywhere = |share: &Path| {
        let inventory = super::super::walk::walk(share, &Watch::default(), None).unwrap();
        let files = inventory.entries.into_iter().filter(|e| !e.dir);
        files
            .filter(|e| String::from_utf8_lossy(&fs::read(share.join(&e.path)).unwrap()).contains("sample-value"))
            .map(|e| e.path)
            .collect::<Vec<_>>()
    };
    // Without the store the rules in use keep their passwords. A copy that nothing reads does not.
    import(&old, &new, &Selection::default(), &Watch::default()).unwrap();
    assert!(everywhere(&new).contains(&"Control/CustomSettings.ini".to_string()));
    assert!(new.join("Control/Bootstrap.from-mdt.ini").is_file());
    assert!(!everywhere(&new).iter().any(|path| path.contains("from-mdt")));

    fs::remove_dir_all(&new).unwrap();
    seed(
        &new,
        &[(
            "Control/Bootstrap.ini",
            "[Default]\r\nDeployRoot=\\\\deploy01\\Deploy$\r\n",
        )],
    );
    let folder = dir.path().join("passwords");
    let mut store = Store::create(&new, &folder).unwrap();
    let changes = store.collect().unwrap();
    let changes: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
    store.publish(|| write_control(&new, &changes)).unwrap();
    let choice = Selection {
        passwords: Some(folder.clone()),
        ..Selection::default()
    };
    let done = import(&old, &new, &choice, &Watch::default()).unwrap();
    assert_eq!(everywhere(&new), Vec::<String>::new());
    assert!(new.join("Control/W11/plain.txt").is_file() && !new.join("Control/W11/notes.txt").exists());
    assert!(
        done.skipped.iter().any(|s| s.contains("Copy of Unattend.xml")),
        "{:?}",
        done.skipped
    );
    let stored = Store::open(&new, &folder).unwrap().unwrap().list().unwrap();
    assert_eq!(stored.iter().filter(|p| p.stored).count(), 4, "{stored:?}");
}

#[test]
fn a_cancelled_copy_leaves_the_catalogs_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = shares(dir.path());
    let watch = Watch::default();
    let both = mdt::open(&old, &new, "", &watch).unwrap();
    watch.cancel();
    let items: Vec<&Item> = both.old.items(Kind::Application).iter().collect();
    let taken = BTreeMap::from([(Kind::Application, items)]);
    let error = copy_content(
        &both,
        &taken,
        &BTreeSet::new(),
        &Selection::default(),
        &watch,
        &mut Imported::default(),
    );
    assert_eq!(error.unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert!(!new.join("Applications").exists() && !new.join("Control/Applications.xml").exists());
}
