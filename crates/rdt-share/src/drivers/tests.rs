use super::*;
use std::cell::RefCell;

const SHA_DD: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
const SHA_EE: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const SHA_CC: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_AA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const CATALOG: &str = "\u{feff}\n<ModelList version=\"1.0\">\n\
 <Model name=\"ThinkCentre M715Q\" arch=\"AMD\"><Types><Type>10M4</Type></Types>\n\
  <SCCM os=\"win10\" version=\"*\" date=\"2018-04-30\" crc=\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\">https://x/m715q.exe</SCCM></Model>\n\
 <Model name=\"ThinkPad X1 Carbon 10TH Gen\" arch=\"Intel\"><Types><Type>21CB</Type><Type>21CC</Type></Types>\n\
  <BIOS version=\"1.58\" crc=\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\">https://x/bios.exe</BIOS>\n\
  <SCCM os=\"win10\" version=\"22H2\" date=\"2024-03-27\" crc=\"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\">https://x/w10_22h2.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"22H2\" date=\"2023-10-03\" crc=\"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd\">https://x/w11_22.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"24H2\" date=\"2024-07-17\" crc=\"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\">https://x/w11_24.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"25H2\" date=\"2025-12-23\" crc=\"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\">https://x/w11_25.exe</SCCM>\n\
  <HSA os=\"win11\" version=\"22H2\" crc=\"0000000000000000000000000000000000000000000000000000000000000000\">https://x/hsa.exe</HSA>\n\
 </Model>\n</ModelList>\n";

#[test]
fn finds_the_packs_of_a_machine_type() {
    let packs = lenovo_packs(CATALOG, "21cc").unwrap();
    assert_eq!(packs.len(), 4, "SCCM packs only, no BIOS/HSA: {packs:?}");
    assert!(packs.iter().all(|p| p.model == "ThinkPad X1 Carbon 10TH Gen"));
    assert_eq!(packs[2].url, "https://x/w11_24.exe");
    assert_eq!(packs[2].sha256, SHA_EE);
    assert!(lenovo_packs(CATALOG, "9999").unwrap().is_empty());
}

#[test]
fn selects_the_release_or_the_closest_older_one() {
    let packs = lenovo_packs(CATALOG, "21CB").unwrap();
    assert_eq!(select_pack(&packs, "win11", "24H2").unwrap().release, "24H2");
    assert_eq!(select_pack(&packs, "win11", "23H2").unwrap().release, "22H2");
    assert_eq!(select_pack(&packs, "win11", "26H1").unwrap().release, "25H2");
    // older than every pack: take the oldest one rather than nothing
    assert_eq!(select_pack(&packs, "win11", "21H2").unwrap().release, "22H2");
    assert_eq!(
        select_pack(&packs, "win10", "22H2").unwrap().url,
        "https://x/w10_22h2.exe"
    );
    let m715q = lenovo_packs(CATALOG, "10M4").unwrap();
    assert!(select_pack(&m715q, "win11", "24H2").is_none(), "no win11 pack");
    assert_eq!(select_pack(&m715q, "win10", "22H2").unwrap().release, "*");
}

#[test]
fn release_keys_order_both_naming_schemes() {
    assert!(release_key("1809") < release_key("2004"));
    assert!(release_key("2004") < release_key("20H2"));
    assert!(release_key("21H1") < release_key("21H2"));
    assert_eq!(release_key("*"), 0);
}

struct Recording(RefCell<Vec<Invocation>>);
impl Runner for Recording {
    fn run(&self, invocation: &Invocation) -> io::Result<()> {
        if let Some(path) = invocation.args.iter().find_map(|arg| arg.strip_suffix(":/out")) {
            fs::write(Path::new(path).join("test.inf"), "[Version]")?;
        }
        self.0.borrow_mut().push(invocation.clone());
        Ok(())
    }
}

#[test]
fn driver_payload_pool_shares_only_identical_files_across_models() {
    let temp = tempfile::tempdir().unwrap();
    let share = temp.path();
    let first = share.join("DriverPacks/Lenovo/21AA/network.inf");
    let second = share.join("DriverPacks/Lenovo/21BB/net/info.inf");
    let different = share.join("DriverPacks/Lenovo/21CC/network.inf");
    for (path, bytes) in [(&first, "first"), (&second, "first"), (&different, "other")] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        let hash = payload_hash(path).unwrap();
        let checked = check_payloads(share, [&hash].into_iter());
        link_driver_payload(share, path, &hash, &checked).unwrap();
    }
    fs::write(&first, "shared").unwrap();
    assert_eq!(fs::read_to_string(&second).unwrap(), "shared");
    assert_eq!(fs::read_to_string(&different).unwrap(), "other");

    // A payload leaves the pool with the last pack that uses it.
    let pool = share.join("DriverPacks/.rdt-payloads/sha256");
    let pooled = || {
        fs::read_dir(&pool)
            .unwrap()
            .map(|folder| fs::read_dir(folder.unwrap().path()).unwrap().count())
            .sum::<usize>()
    };
    for (gone, left) in [(&first, 2), (&second, 1), (&different, 0)] {
        fs::remove_file(gone).unwrap();
        prune_payloads(share);
        assert_eq!(pooled(), left, "{}", gone.display());
    }

    // A pool file that changed after it was checked is not used.
    let hash = {
        fs::write(&first, "first").unwrap();
        payload_hash(&first).unwrap()
    };
    link_driver_payload(share, &first, &hash, &Default::default()).unwrap();
    let checked = check_payloads(share, [&hash].into_iter());
    assert_eq!(checked.len(), 1);
    fs::write(&first, "damaged").unwrap();
    fs::write(&second, "first").unwrap();
    link_driver_payload(share, &second, &hash, &checked).unwrap();
    assert_eq!(fs::read_to_string(&second).unwrap(), "first");
}

#[test]
fn fetch_unpacks_into_the_model_folder_and_records_the_pack() {
    let tmp = tempfile::tempdir().unwrap();
    let share = tmp.path().join("share");
    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let catalog = tmp.path().join("catalog.xml");
    fs::write(&catalog, CATALOG).unwrap();

    let runner = Recording(RefCell::new(Vec::new()));
    let fetched = fetch(
        Vendor::Lenovo,
        &share,
        &work,
        "21cb",
        "win11",
        "24H2",
        Some(&catalog),
        &runner,
    )
    .unwrap();
    assert_eq!(fetched.dest, share.join("DriverPacks").join("Lenovo").join("21CB"));
    let calls = runner.0.into_inner();
    assert_eq!(calls.len(), 2, "build + unpack, no catalog download");
    let script = calls[1].args.last().unwrap();
    assert!(
        script
            .contains("curl --proto '=https' --proto-redir '=https' -fsSL -o /work/pack.exe -- 'https://x/w11_24.exe'"),
        "{script}"
    );
    assert!(
        script.contains(&format!("printf '%s  /work/pack.exe\\n' '{SHA_EE}' | sha256sum -c -")),
        "{script}"
    );
    assert!(script.contains("trap 'rm -rf /work/x /work/pack.exe' EXIT"), "{script}");
    assert!(
        script.contains("chown -R \"$owner\" /out; chmod -R u+rwX /out"),
        "{script}"
    );
    assert!(
        calls[1]
            .args
            .iter()
            .any(|a| a.contains("DriverPacks/Lenovo/.rdt-pack-") && a.ends_with(":/out")),
        "{:?}",
        calls[1].args
    );
    let record = fs::read_to_string(fetched.dest.join("DriverPack.txt")).unwrap();
    assert!(record.contains("Release=24H2"));
}

// Real entries from DriverPackCatalog.xml (descriptions trimmed).
const DELL: &str = "<DriverPackManifest baseLocation=\"downloads.dell.com\">\n\
  <DriverPackage format=\"exe\" hashMD5=\"CBDE\" size=\"627277824\" dateTime=\"2026-12-07T23:43:58\" dellVersion=\"A02\" path=\"FOLDER15180980M/1/P316265-7D86W_Win11_1.0_A02.exe\" releaseID=\"7D86W\" type=\"win\">\n\
    <Name><Display lang=\"en\"><![CDATA[P316265-7D86W_Win11_1.0_A02.exe]]></Display></Name>\n\
    <SupportedOperatingSystems>\n\
      <OperatingSystem osCode=\"Windows11\" osVendor=\"Microsoft\" osArch=\"x64\" osType=\"client\"><Display lang=\"en\"><![CDATA[ Windows 11 x64 ]]></Display></OperatingSystem>\n\
    </SupportedOperatingSystems>\n\
    <SupportedSystems>\n\
      <Brand key=\"4\" prefix=\"DP\"><Model systemID=\"0E2A\" name=\"Dell Pro 3 16 P316265\" rtsDate=\"2026-05-27T16:00:00\"/></Brand>\n\
      <Brand key=\"4\" prefix=\"DP\"><Model systemID=\"0E5E\" name=\"Dell Pro 3 16 P316265\" rtsDate=\"2026-05-27T16:00:00\"/></Brand>\n\
    </SupportedSystems>\n\
    <Cryptography>\n\
      <Hash algorithm=\"MD5\">CBDE9CE96B213B99D5EA9524341BB296</Hash>\n\
      <Hash algorithm=\"SHA256\">ACAA37008895DB1196A8A224A95CC55D3FBA8C627F3813C7807873DC4B6227BA</Hash>\n\
    </Cryptography>\n\
    <DriverPackMetadataInfo><Size>1</Size><Cryptography><Hash algorithm=\"SHA256\">81C975BD</Hash></Cryptography></DriverPackMetadataInfo>\n\
  </DriverPackage>\n\
  <DriverPackage format=\"cab\" dateTime=\"2025-01-02T00:00:00\" path=\"FOLDER1/1/Latitude-5455-21T49_Win11_1.0_A00.cab\" type=\"win\">\n\
    <SupportedOperatingSystems>\n\
      <OperatingSystem osCode=\"Windows11\" osArch=\"ARM64\"></OperatingSystem>\n\
      <OperatingSystem osCode=\"Windows10\" osArch=\"x64\"></OperatingSystem>\n\
    </SupportedOperatingSystems>\n\
    <SupportedSystems><Brand><Model systemID=\"0E2A\" name=\"Old Pack\"></Model></Brand></SupportedSystems>\n\
    <Cryptography><Hash algorithm=\"SHA256\">AB</Hash></Cryptography>\n\
  </DriverPackage>\n\
</DriverPackManifest>\n";

// Real entries from HPClientDriverPackCatalog.xml.
const HP: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<NewDataSet>\n\
<HPClientDriverPackCatalog SchemaVersion=\"1.0.0.0\">\n<SoftPaqList>\n\
  <SoftPaq><Id>sp142807</Id><Name>HP ProBook 4x5 G7 Windows 11 Driver Pack</Name><DateReleased>9/27/2022 12:00:00 AM</DateReleased>\n\
    <Url>https://ftp.hp.com/pub/softpaq/sp142501-143000/sp142807.exe</Url><MD5>X</MD5>\n\
    <SHA256>89692D165C4A886BD4E23DA26A7739B21BE28A5DBDEBE06EAC46482B3797B31C</SHA256></SoftPaq>\n\
  <SoftPaq><Id>sp1</Id><Name>W10</Name><DateReleased>1/2/2021 12:00:00 AM</DateReleased><Url>https://x/sp1.exe</Url><SHA256>AA</SHA256></SoftPaq>\n\
</SoftPaqList>\n<ProductOSDriverPackList>\n\
  <ProductOSDriverPack><SystemId>8861,8A8E</SystemId><SystemName>HP ProBook 445 G7</SystemName><OSName>Windows 11 64-bit, 22H2</OSName><SoftPaqId>sp142807</SoftPaqId></ProductOSDriverPack>\n\
  <ProductOSDriverPack><SystemId>8a8e</SystemId><SystemName>HP ProBook 445 G7</SystemName><OSName>Windows 10 64-bit, 21H2</OSName><SoftPaqId>sp1</SoftPaqId></ProductOSDriverPack>\n\
  <ProductOSDriverPack><SystemId>8A8E</SystemId><SystemName>HP ProBook 445 G7</SystemName><OSName>Windows 11 IoT Enterprise 24H2 LTSC, 64-bit</OSName><SoftPaqId>sp1</SoftPaqId></ProductOSDriverPack>\n\
  <ProductOSDriverPack><SystemId>8B7C</SystemId><SystemName>Other</SystemName><OSName>Windows 11 64-bit, 24H2</OSName><SoftPaqId>sp1</SoftPaqId></ProductOSDriverPack>\n\
</ProductOSDriverPackList>\n</HPClientDriverPackCatalog>\n</NewDataSet>\n";

#[test]
fn finds_dell_packs_by_sku() {
    let packs = dell_packs(DELL, "0e5e").unwrap();
    assert_eq!(packs.len(), 1, "{packs:?}");
    let p = &packs[0];
    assert_eq!(p.model, "Dell Pro 3 16 P316265");
    assert_eq!(
        (p.os.as_str(), p.release.as_str(), p.date.as_str()),
        ("win11", "*", "2026-12-07")
    );
    assert_eq!(
        p.url,
        "https://downloads.dell.com/FOLDER15180980M/1/P316265-7D86W_Win11_1.0_A02.exe"
    );
    assert_eq!(
        p.sha256, "acaa37008895db1196a8a224a95cc55d3fba8c627f3813c7807873dc4b6227ba",
        "not the metadata hash"
    );
    // 0E2A also has an older pack: x64 Windows 10 only (the ARM64 OS is skipped)
    let packs = dell_packs(DELL, "0E2A").unwrap();
    assert_eq!(packs.len(), 2);
    assert_eq!(select_pack(&packs, "win11", "24H2").unwrap().date, "2026-12-07");
    assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().sha256, "ab");
    assert!(dell_packs(DELL, "FFFF").unwrap().is_empty());
}

#[test]
fn finds_hp_packs_by_product() {
    let packs = hp_packs(HP, "8a8e").unwrap();
    assert_eq!(packs.len(), 2, "IoT entries skipped: {packs:?}");
    let w11 = select_pack(&packs, "win11", "24H2").unwrap();
    assert_eq!((w11.release.as_str(), w11.date.as_str()), ("22H2", "2022-09-27"));
    assert_eq!(w11.url, "https://ftp.hp.com/pub/softpaq/sp142501-143000/sp142807.exe");
    assert_eq!(
        w11.sha256,
        "89692d165c4a886bd4e23da26a7739b21be28a5dbdebe06eac46482b3797b31c"
    );
    assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().url, "https://x/sp1.exe");
    assert_eq!(hp_packs(HP, "8861").unwrap().len(), 1);
    assert!(hp_packs(HP, "9999").unwrap().is_empty());
    let amp = HP
        .replace("https://x/sp1.exe", "https://x/a?b=1&amp;c=&#50;")
        .replace("HP ProBook 445 G7", "HP ProBook &amp; Elite");
    let packs = hp_packs(&amp, "8a8e").unwrap();
    assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().url, "https://x/a?b=1&c=2");
    assert_eq!(packs[0].model, "HP ProBook & Elite");
}

#[test]
fn unpacks_each_vendor_format_with_its_tool() {
    let p = |url: &str| DriverPack {
        url: url.into(),
        sha256: "ab".into(),
        ..lenovo_packs(CATALOG, "21CB").unwrap()[0].clone()
    };
    let script = |v, url| {
        plan_pack_fetch(v, Path::new("d"), Path::new("w"), &p(url), Path::new("o"))[1]
            .args
            .last()
            .unwrap()
            .clone()
    };
    assert!(script(Vendor::Lenovo, "https://x/a.exe").contains("innoextract"));
    assert!(script(Vendor::Dell, "https://x/a.CAB").contains("cabextract -q -d /work/x"));
    assert!(script(Vendor::Dell, "https://x/a.exe").contains("7z x"));
    assert!(script(Vendor::Hp, "https://x/sp1.exe").contains("7z x"));
    // A flat Lenovo pack has no subfolder: copy /work/x, never the container root.
    let lenovo = script(Vendor::Lenovo, "https://x/a.exe");
    let guard = lenovo.find("[ -n \"$src\" ] || src=/work/x").unwrap();
    assert!(guard < lenovo.find("cp -a").unwrap());
    for v in [Vendor::Lenovo, Vendor::Dell, Vendor::Hp] {
        let s = script(v, "https://x/a.exe");
        assert!(s.contains("-mindepth 1 -maxdepth 1 -exec cp -a -t /out/"));
        assert!(s.find("ls -A \"$src\" | grep -q .").unwrap() < s.find("cp -a").unwrap());
    }
    let dl = download(Path::new("w"), HP_CATALOG_URL, "HPClientDriverPackCatalog.cab");
    assert!(dl
        .args
        .last()
        .unwrap()
        .contains("cabextract -q -d /work /work/HPClientDriverPackCatalog.cab"));
}

#[test]
fn rejects_model_keys_that_leave_the_vendor_folder() {
    for key in ["..", "../..", "21/B", "21\\B", "21CB/..", "", "21CB1"] {
        assert!(pack_dir(Path::new("s"), "Lenovo", key).is_err(), "{key}");
    }
    assert!(pack_dir(Path::new("s"), "Lenovo", "21cb")
        .unwrap()
        .ends_with("DriverPacks/Lenovo/21CB"));

    // A hostile Models.txt line is reported and never reaches Docker.
    let tmp = tempfile::tempdir().unwrap();
    let share = tmp.path().join("share");
    fs::create_dir_all(share.join("DriverPacks")).unwrap();
    fs::write(
        share.join("DriverPacks").join("Models.txt"),
        "Lenovo ../..
",
    )
    .unwrap();
    let catalog = tmp.path().join("catalog.xml");
    fs::write(&catalog, CATALOG).unwrap();
    let runner = Recording(RefCell::new(Vec::new()));
    let report = sync(
        &share,
        tmp.path(),
        "win11",
        "24H2",
        &[(Vendor::Lenovo, catalog)],
        &runner,
    );
    assert!(
        matches!(report.as_slice(), [(Vendor::Lenovo, key, SyncOutcome::Failed(_))] if key == "../.."),
        "{report:?}"
    );
    assert!(runner.0.into_inner().is_empty());
}

#[test]
fn quotes_shell_words() {
    assert_eq!(sh_quote("a'b"), r"'a'\''b'");
}

#[test]
fn sync_updates_changed_packs_and_adds_listed_models() {
    let tmp = tempfile::tempdir().unwrap();
    let share = tmp.path().join("share");
    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let catalog = tmp.path().join("catalog.xml");
    fs::write(&catalog, CATALOG).unwrap();
    // 21CB is on an old pack, 10M4 has no win11 pack, 21CC is listed but not downloaded yet
    let old = share.join("DriverPacks").join("Lenovo").join("21CB");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("DriverPack.txt"), format!("SHA256={SHA_DD}\r\n")).unwrap();
    fs::create_dir_all(share.join("DriverPacks").join("Lenovo").join("10M4")).unwrap();
    fs::write(
        share.join("DriverPacks").join("Models.txt"),
        "# new models\nlenovo 21cc\nAcme 1234\n",
    )
    .unwrap();

    let runner = Recording(RefCell::new(Vec::new()));
    let catalogs = [(Vendor::Lenovo, catalog.clone())];
    let report = sync(&share, &work, "win11", "24H2", &catalogs, &runner);
    let outcome = |key: &str| {
        report
            .iter()
            .find(|(_, k, _)| k == key)
            .map(|(_, _, o)| o.clone())
            .unwrap()
    };
    assert!(
        matches!(outcome("21CB"), SyncOutcome::Updated(p) if p.release == "24H2"),
        "{report:?}"
    );
    assert!(matches!(outcome("21CC"), SyncOutcome::Added(_)), "{report:?}");
    assert!(matches!(outcome("10M4"), SyncOutcome::Failed(_)), "{report:?}");
    assert_eq!(report.len(), 3, "unknown makes are ignored: {report:?}");
    assert_eq!(
        runner.0.borrow().iter().filter(|c| c.args[0] == "build").count(),
        1,
        "drivertools image is built once per sync"
    );

    // a second run finds both packs current and downloads nothing
    let again = Recording(RefCell::new(Vec::new()));
    let report = sync(&share, &work, "win11", "24H2", &catalogs, &again);
    assert!(
        report
            .iter()
            .filter(|(_, k, _)| k != "10M4")
            .all(|(_, _, o)| *o == SyncOutcome::Unchanged),
        "{report:?}"
    );
    assert!(again.0.into_inner().is_empty());
}

#[test]
fn empty_extraction_keeps_the_previous_pack() {
    struct Empty;
    impl Runner for Empty {
        fn run(&self, _: &Invocation) -> io::Result<()> {
            Ok(())
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let dest = pack_dir(tmp.path(), "Lenovo", "21CB").unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("prior.inf"), b"keep").unwrap();
    let pack = lenovo_packs(CATALOG, "21CB").unwrap().remove(0);
    let mut built = false;
    assert!(install(Vendor::Lenovo, tmp.path(), tmp.path(), "21CB", pack, &Empty, &mut built).is_err());
    assert_eq!(fs::read(dest.join("prior.inf")).unwrap(), b"keep");
}

#[test]
fn dell_self_closing_metadata_and_empty_path_are_handled() {
    let xml = r#"<DriverPackManifest>
      <DriverPackage path="" dateTime="2025-01-01T00:00:00">
        <SupportedOperatingSystems><OperatingSystem osCode="Windows11" osArch="x64"/></SupportedOperatingSystems>
        <SupportedSystems><Brand><Model systemID="0E2A" name="Empty"/></Brand></SupportedSystems>
        <Cryptography><Hash algorithm="SHA256">00</Hash></Cryptography>
      </DriverPackage>
      <DriverPackage path="a.exe" dateTime="2025-01-01T00:00:00">
        <SupportedOperatingSystems><OperatingSystem osCode="Windows11" osArch="x64"/></SupportedOperatingSystems>
        <SupportedSystems><Brand><Model systemID="0E2A" name="First"/></Brand></SupportedSystems>
        <DriverPackMetadataInfo/>
        <Cryptography><Hash algorithm="SHA256"/></Cryptography>
      </DriverPackage>
      <DriverPackage path="b.exe" dateTime="2026-01-01T00:00:00">
        <SupportedOperatingSystems><OperatingSystem osCode="Windows11" osArch="x64"/></SupportedOperatingSystems>
        <SupportedSystems><Brand><Model systemID="0E2A" name="Second"/></Brand></SupportedSystems>
        <Cryptography><Hash algorithm="SHA256">DEAD</Hash></Cryptography>
      </DriverPackage>
    </DriverPackManifest>"#;
    let packs = dell_packs(xml, "0E2A").unwrap();
    assert_eq!(packs.len(), 2);
    assert_eq!(packs[0].sha256, "");
    assert_eq!(packs[1].sha256, "dead");
}

#[test]
fn rejects_non_https_and_bad_sha_and_decodes_lenovo_entities() {
    let tmp = tempfile::tempdir().unwrap();
    let mut built = false;
    struct Fail;
    impl Runner for Fail {
        fn run(&self, _: &Invocation) -> io::Result<()> {
            panic!("must not run docker")
        }
    }
    let bad_url = DriverPack {
        model: "X".into(),
        os: "win11".into(),
        release: "24H2".into(),
        date: "2025-01-01".into(),
        url: "http://x/a.exe".into(),
        sha256: SHA_AA.into(),
    };
    assert!(install(
        Vendor::Lenovo,
        tmp.path(),
        tmp.path(),
        "21CB",
        bad_url,
        &Fail,
        &mut built
    )
    .is_err());
    let bad_sha = DriverPack {
        url: "https://x/a.exe".into(),
        sha256: "short".into(),
        ..lenovo_packs(CATALOG, "21CB").unwrap().remove(0)
    };
    assert!(install(
        Vendor::Lenovo,
        tmp.path(),
        tmp.path(),
        "21CB",
        bad_sha,
        &Fail,
        &mut built
    )
    .is_err());

    let amp = CATALOG
        .replace("https://x/w11_24.exe", "https://x/a?b=1&amp;c=&#50;")
        .replace("ThinkPad X1 Carbon 10TH Gen", "ThinkPad &amp; X1");
    let packs = lenovo_packs(&amp, "21CB").unwrap();
    assert_eq!(packs[2].url, "https://x/a?b=1&c=2");
    assert_eq!(packs[2].model, "ThinkPad & X1");
    let _ = SHA_CC;
}

#[test]
fn sync_recovers_previous_pack_before_reading_sha() {
    let tmp = tempfile::tempdir().unwrap();
    let share = tmp.path().join("share");
    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let catalog = tmp.path().join("catalog.xml");
    fs::write(&catalog, CATALOG).unwrap();
    let prev = share.join("DriverPacks/Lenovo/.rdt-pack-previous-21CB");
    fs::create_dir_all(&prev).unwrap();
    fs::write(prev.join("DriverPack.txt"), format!("SHA256={SHA_EE}\r\n")).unwrap();
    struct Fail;
    impl Runner for Fail {
        fn run(&self, _: &Invocation) -> io::Result<()> {
            panic!("should recover current pack and skip download")
        }
    }
    let report = sync(&share, &work, "win11", "24H2", &[(Vendor::Lenovo, catalog)], &Fail);
    assert_eq!(report, vec![(Vendor::Lenovo, "21CB".into(), SyncOutcome::Unchanged)]);
    assert!(share.join("DriverPacks/Lenovo/21CB/DriverPack.txt").is_file());
}
