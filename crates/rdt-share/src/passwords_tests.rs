use super::*;
use crate::mutation::write_control;

const RULES: &str = "[Settings]\r\nPriority=Default\r\n[Default]\r\nAdminPassword=Example-1\r\n;DomainAdminPassword=old\r\nEventToken=token-1\r\nSkipAdminPassword=YES\r\n[PC 1]\r\nBDEPin=1234\r\n";
const MACHINES: &str = "<machines><machine guid=\"{A}\"><variables><variable name=\"OSDComputerName\">PC-1</variable><variable name=\"AdminPassword\">a&amp;b</variable></variables></machine></machines>";
const ANSWERS: &str = "<unattend xmlns=\"urn:x\"><settings pass=\"specialize\"><component name=\"Join\"><Credentials><Password>two</Password></Credentials></component></settings><settings pass=\"oobeSystem\"><component name=\"Shell\"><AutoLogon><Password><Value>one</Value></Password></AutoLogon><AdministratorPassword><Value /></AdministratorPassword></component></settings></unattend>";

struct Lab {
    _dir: tempfile::TempDir,
    share: PathBuf,
    folder: PathBuf,
}

fn lab() -> Lab {
    let dir = tempfile::tempdir().unwrap();
    let (share, folder) = (dir.path().join("share"), dir.path().join("passwords"));
    std::fs::create_dir_all(share.join("Control/W11")).unwrap();
    let lab = Lab {
        _dir: dir,
        share,
        folder,
    };
    lab.write("Control/CustomSettings.ini", RULES.as_bytes());
    lab.write(
        "Control/Bootstrap.ini",
        b"[Default]\r\nUserPassword=share\r\nAdminPassword=boot\r\n",
    );
    lab.write("Control/Machines.xml", MACHINES.as_bytes());
    lab.write("Control/W11/Unattend.xml", ANSWERS.as_bytes());
    lab
}

impl Lab {
    fn write(&self, name: &str, data: &[u8]) {
        std::fs::write(self.share.join(name), data).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.share.join(name)).unwrap()
    }

    fn apply(&self, changes: &Changes) -> io::Result<()> {
        let changes: Vec<_> = changes.iter().map(|(p, d)| (p.as_path(), d.as_deref())).collect();
        write_control(&self.share, &changes)
    }

    fn turn_on(&self) -> Store {
        let mut store = Store::create(&self.share, &self.folder).unwrap();
        let changes = store.collect().unwrap();
        store.publish(|| self.apply(&changes)).unwrap();
        self.store()
    }

    fn store(&self) -> Store {
        Store::open(&self.share, &self.folder).unwrap().unwrap()
    }

    /// Write a file the way the console does.
    fn save(&self, name: &str, data: Option<&str>) {
        let mut store = self.store();
        let data = data.map(|d| d.as_bytes().to_vec());
        let changes = store.keep(vec![(self.share.join(name), data)]).unwrap();
        store.publish(|| self.apply(&changes)).unwrap();
    }

    fn all(&self) -> Vec<(String, String, String)> {
        let secrets = self.store().secrets(|_| true).unwrap();
        secrets.into_iter().map(|s| (s.section, s.name, s.value)).collect()
    }
}

fn row(section: &str, name: &str, value: &str) -> (String, String, String) {
    (section.into(), name.into(), value.into())
}

#[test]
fn passwords_leave_the_share_and_come_back_unchanged() {
    let lab = lab();
    let names = [
        "Control/CustomSettings.ini",
        "Control/Bootstrap.ini",
        "Control/Machines.xml",
        "Control/W11/Unattend.xml",
    ];
    let before: Vec<String> = names.iter().map(|name| lab.read(name)).collect();
    let store = lab.turn_on();
    let after: String = names.iter().map(|name| lab.read(name)).collect();
    for secret in ["Example-1", "old", "1234", "a&amp;b", ">two<", ">one<", "boot"] {
        assert!(!after.contains(secret), "a password is still readable");
    }
    // The PC needs these two before it can ask for the others.
    assert!(after.contains("EventToken=token-1") && after.contains("UserPassword=share"));
    assert!(!lab.read(MARKER).contains("Example-1"));
    assert_eq!(
        lab.all(),
        [
            row("bootstrap:Default", "AdminPassword", "boot"),
            row("Default", "AdminPassword", "Example-1"),
            row("PC 1", "BDEPin", "1234"),
            row("machine:{A}", "AdminPassword", "a&b"),
            row("answer:Control/W11/Unattend.xml", "0/3", "two"),
            row("answer:Control/W11/Unattend.xml", "1/3", "one"),
        ],
        "the commented-out password goes to no PC"
    );
    let shown = serde_json::to_string(&store.list().unwrap()).unwrap();
    assert!(shown.contains("PC-1 AdminPassword") && shown.contains("commented out") && !shown.contains("Example-1"));

    let changes = store.give_back().unwrap();
    lab.apply(&changes).unwrap();
    let back: Vec<String> = names.iter().map(|name| lab.read(name)).collect();
    assert_eq!(before, back);
    assert!(Store::open(&lab.share, &lab.folder).unwrap().is_none());
    let file = store.file().to_path_buf();
    store.delete().unwrap();
    assert!(!file.exists());
}

#[test]
fn an_edit_keeps_changes_and_forgets_passwords() {
    let lab = lab();
    lab.turn_on();
    let rules = lab.read("Control/CustomSettings.ini");
    // Empty means unchanged, a new value replaces the stored one and does not reach the file.
    lab.save(
        "Control/CustomSettings.ini",
        Some(&rules.replace("BDEPin=", "BDEPin=5678")),
    );
    assert!(!lab.read("Control/CustomSettings.ini").contains("5678"));
    assert!(
        lab.all().contains(&row("PC 1", "BDEPin", "5678"))
            && lab.all().contains(&row("Default", "AdminPassword", "Example-1"))
    );
    // A line that is gone takes its value with it.
    let shorter = rules.replace("AdminPassword=\r\n;", ";");
    assert_eq!(
        lab.store().lost("Control/CustomSettings.ini", &shorter).unwrap(),
        ["[default]adminpassword"]
    );
    lab.save("Control/CustomSettings.ini", Some(&shorter));
    lab.save("Control/CustomSettings.ini", Some(&rules));
    assert!(!lab.all().iter().any(|(section, ..)| section == "Default"));
    lab.save("Control/Machines.xml", None);
    assert!(!lab.read(MARKER).contains("machines") && !lab.all().iter().any(|(s, ..)| s.starts_with("machine:")));
}

#[test]
fn an_answer_file_edited_by_hand_keeps_its_passwords_in_their_places() {
    let lab = lab();
    lab.turn_on();
    // Another place before the others: their numbers move, their way does not.
    let edited = lab.read("Control/W11/Unattend.xml").replace(
        "<settings pass=\"specialize\">",
        "<settings pass=\"specialize\"><component name=\"New\"><Password></Password></component>",
    );
    lab.write("Control/W11/Unattend.xml", edited.as_bytes());
    let found = lab.all();
    assert!(
        found.contains(&row("answer:Control/W11/Unattend.xml", "1/4", "two"))
            && found.contains(&row("answer:Control/W11/Unattend.xml", "2/4", "one"))
    );
    let mut store = lab.store();
    let empty = store.list().unwrap();
    assert_eq!(empty.iter().filter(|p| p.file.ends_with("Unattend.xml")).count(), 2);
    let key = empty
        .iter()
        .find(|p| p.label.contains("AutoLogon"))
        .unwrap()
        .key
        .clone();
    store.set("Control/W11/Unattend.xml", &key, "new").unwrap();
    assert!(store.set("Control/W11/Unattend.xml", "nowhere", "x").is_err());
    assert!(store
        .set("Control/CustomSettings.ini", "[default]eventtoken", "x")
        .is_err());
    store.publish(|| Ok(())).unwrap();
    assert!(lab
        .all()
        .contains(&row("answer:Control/W11/Unattend.xml", "2/4", "new")));
    // An element without an end tag gets one.
    let text = String::from_utf8(
        lab.store()
            .fill("Control/W11/Unattend.xml", edited.clone().into_bytes())
            .unwrap(),
    )
    .unwrap();
    assert!(text.contains("<Value>new</Value>") && text.contains("<Value />"));
    let mut store = lab.store();
    let slot = "settings[oobesystem]/component[shell]/administratorpassword/value";
    store.set("Control/W11/Unattend.xml", slot, "<&").unwrap();
    let text = String::from_utf8(store.fill("Control/W11/Unattend.xml", edited.into_bytes()).unwrap()).unwrap();
    assert!(text.contains("<Value >&lt;&amp;</Value>"), "{text}");
}

#[test]
fn a_failed_write_changes_nothing() {
    let lab = lab();
    lab.turn_on();
    let before = lab.all();
    let mut store = lab.store();
    let rules = "[Default]\r\nAdminPassword=new\r\n";
    store
        .keep(vec![(lab.share.join("Control/CustomSettings.ini"), Some(rules.into()))])
        .unwrap();
    assert!(store.changed);
    let error = store.publish(|| Err(io::Error::other("disk full"))).unwrap_err();
    assert_eq!(error.to_string(), "disk full");
    assert_eq!(lab.all(), before);
}

/// The files as a journal that was cut off leaves them: staged and announced, but not replaced yet.
fn cut_off(lab: &Lab, changes: &Changes) -> io::Result<()> {
    let mut journal = Vec::new();
    for (path, data) in changes {
        let folder = path.parent().unwrap();
        let staged = format!(".rdt-atomic-{}", journal.len());
        std::fs::write(folder.join(&staged), data.as_ref().unwrap())?;
        journal.push(serde_json::json!({
            "path": relative(&lab.share, path).unwrap(),
            "replace": true,
            "staged": staged,
            "sha256": ring::digest::digest(&ring::digest::SHA256, data.as_ref().unwrap()).as_ref(),
        }));
    }
    let folder = lab.share.join(".rdt-state/control");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(folder.join("ready.json"), serde_json::to_vec(&journal)?)?;
    Err(io::Error::other("the file is in use"))
}

#[test]
fn a_write_that_is_finished_later_loses_no_password() {
    let expected = {
        let lab = lab();
        lab.turn_on();
        lab.all()
    };
    let lab = lab();
    let mut store = Store::create(&lab.share, &lab.folder).unwrap();
    let changes = store.collect().unwrap();
    store.publish(|| cut_off(&lab, &changes)).unwrap_err();
    drop(crate::mutation::ShareLock::acquire(&lab.share).unwrap());
    assert!(!lab.read("Control/CustomSettings.ini").contains("Example-1"));
    assert_eq!(lab.all(), expected);

    // The same for a new password in a share that has a store.
    let mut store = lab.store();
    let rules = RULES.replace("AdminPassword=Example-1", "AdminPassword=new");
    let path = lab.share.join("Control/CustomSettings.ini");
    let changes = store.keep(vec![(path, Some(rules.into()))]).unwrap();
    store.publish(|| cut_off(&lab, &changes)).unwrap_err();
    drop(crate::mutation::ShareLock::acquire(&lab.share).unwrap());
    assert!(lab.all().contains(&row("Default", "AdminPassword", "new")));
}

#[test]
fn a_write_that_replaced_a_part_of_the_files_loses_no_password() {
    let lab = lab();
    lab.turn_on();
    let mut store = lab.store();
    let old = lab.share.join("Task Sequences/OLD/Unattend.xml");
    let changes = store.keep(vec![(old.clone(), Some(ANSWERS.into()))]).unwrap();
    // As a restore does outside of Control: one file is there, the next one fails.
    let failed = store.publish(|| {
        std::fs::create_dir_all(old.parent().unwrap())?;
        std::fs::write(&old, changes[0].1.as_ref().unwrap())?;
        Err(io::Error::other("disk full"))
    });
    assert!(failed.is_err());
    let filled = lab
        .store()
        .fill("Task Sequences/OLD/Unattend.xml", std::fs::read(&old).unwrap())
        .unwrap();
    assert!(String::from_utf8(filled).unwrap().contains("<Password>two</Password>"));
}

#[test]
fn a_missing_store_and_a_folder_inside_the_share_are_errors() {
    let lab = lab();
    assert!(Store::create(&lab.share, &lab.share.join("Control/x")).is_err());
    let store = lab.turn_on();
    std::fs::remove_file(store.file()).unwrap();
    let error = Store::open(&lab.share, &lab.folder).err().unwrap().to_string();
    assert!(error.contains("on its server") && error.contains(".json"), "{error}");
    lab.write(MARKER, b"{\"version\":1,\"id\":\"../../x\",\"files\":[]}");
    assert!(Store::open(&lab.share, &lab.folder).is_err());
}

#[test]
fn a_utf16_file_stays_utf16() {
    let lab = lab();
    let text = "<?xml version=\"1.0\" encoding=\"utf-16\"?><unattend><Password>one</Password></unattend>";
    let bytes: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    lab.write("Control/W11/Unattend.xml", &bytes);
    let store = lab.turn_on();
    let blank = std::fs::read(lab.share.join("Control/W11/Unattend.xml")).unwrap();
    assert!(blank.starts_with(&[0xFF, 0xFE]) && decode_text(blank.clone()).unwrap().contains("<Password></Password>"));
    assert_eq!(store.fill("Control/W11/Unattend.xml", blank).unwrap(), bytes);
}

const ACCOUNTS: &str = "<unattend><LocalAccounts><LocalAccount><Password><Value>First-1</Value></Password><Name>one</Name></LocalAccount><LocalAccount><Password><Value>Second-2</Value></Password><Name>two</Name></LocalAccount></LocalAccounts></unattend>";
const ONLY_TWO: &str = "<unattend><LocalAccounts><LocalAccount><Password><Value></Value></Password><Name>two</Name></LocalAccount></LocalAccounts></unattend>";

#[test]
fn an_account_keeps_its_password_when_another_one_is_deleted() {
    let lab = lab();
    lab.write("Control/W11/Unattend.xml", ACCOUNTS.as_bytes());
    lab.turn_on();
    lab.write("Control/W11/Unattend.xml", ONLY_TWO.as_bytes());
    let answers = |lab: &Lab| -> Vec<String> {
        lab.all()
            .into_iter()
            .filter(|(s, ..)| s.starts_with(ANSWER))
            .map(|(.., v)| v)
            .collect()
    };
    assert_eq!(answers(&lab), ["Second-2"]);
    lab.save("Control/W11/Unattend.xml", Some(ONLY_TWO));
    assert_eq!(answers(&lab), ["Second-2"]);
}

#[test]
fn a_store_from_before_accounts_had_names_still_works() {
    let lab = lab();
    lab.write("Control/W11/Unattend.xml", ACCOUNTS.as_bytes());
    let file = lab.turn_on().file().to_path_buf();
    let text = std::fs::read_to_string(&file).unwrap();
    let old = text
        .replace("localaccount[one]/password/value", "localaccount/password/value")
        .replace("localaccount[two]/password/value", "localaccount/password/value#2");
    assert_ne!(old, text);
    std::fs::write(&file, old).unwrap();
    let values = |lab: &Lab| -> Vec<String> {
        lab.all()
            .into_iter()
            .filter(|(s, ..)| s.starts_with(ANSWER))
            .map(|(.., v)| v)
            .collect()
    };
    assert_eq!(values(&lab), ["First-1", "Second-2"]);
    let blank = lab.read("Control/W11/Unattend.xml");
    assert!(lab.store().lost("Control/W11/Unattend.xml", &blank).unwrap().is_empty());
    // Replacing one leaves the other, and a save brings the new keys.
    let key = lab
        .store()
        .list()
        .unwrap()
        .into_iter()
        .find(|p| p.label.contains("[two]"))
        .unwrap()
        .key;
    let mut store = lab.store();
    store.set("Control/W11/Unattend.xml", &key, "Third-3").unwrap();
    store.publish(|| Ok(())).unwrap();
    assert_eq!(values(&lab), ["First-1", "Third-3"]);
    lab.save("Control/W11/Unattend.xml", Some(&blank));
    assert_eq!(values(&lab), ["First-1", "Third-3"]);
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .contains("localaccount[one]/password/value"));
}

#[test]
fn a_private_folder_never_touches_a_share() {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join("share");
    std::fs::create_dir_all(share.join("Control")).unwrap();
    let shares = [share.clone(), dir.path().join("offline")];
    for bad in ["share", "share/Control", "share/new/deeper", ".", "new/../share"] {
        assert!(outside_shares(&dir.path().join(bad), &shares).is_err(), "{bad}");
    }
    for good in ["other", "share-2", "new/deeper"] {
        outside_shares(&dir.path().join(good), &shares).unwrap();
    }
    assert!(!share.join("new").exists() && !dir.path().join("new").exists());
}
