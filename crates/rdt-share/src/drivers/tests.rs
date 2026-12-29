use super::payloads::{check_payloads, link_driver_payload, payload_hash};
use super::*;
use crate::boot::Invocation;
use std::cell::RefCell;

const SHA_DD: &str = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
/// Of the bytes every download of [`Fake`] gives.
pub(super) const SHA_EE: &str = "4862f447f2c7f272fa2f4aaf89dadb3b1ac09105bd5864f8d1a0c9452bb0a226";
const SHA_CC: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const SHA_AA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(super) const CATALOG: &str = "\u{feff}\n<ModelList version=\"1.0\">\n\
 <Model name=\"ThinkCentre M715Q\" arch=\"AMD\"><Types><Type>10M4</Type></Types>\n\
  <SCCM os=\"win10\" version=\"*\" date=\"2018-04-30\" crc=\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\">https://x/m715q.exe</SCCM></Model>\n\
 <Model name=\"ThinkPad X1 Carbon 10TH Gen\" arch=\"Intel\"><Types><Type>21CB</Type><Type>21CC</Type></Types>\n\
  <BIOS version=\"1.58\" crc=\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\">https://x/bios.exe</BIOS>\n\
  <SCCM os=\"win10\" version=\"22H2\" date=\"2024-03-27\" crc=\"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\">https://x/w10_22h2.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"22H2\" date=\"2023-10-03\" crc=\"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd\">https://x/w11_22.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"24H2\" date=\"2024-07-17\" crc=\"4862f447f2c7f272fa2f4aaf89dadb3b1ac09105bd5864f8d1a0c9452bb0a226\">https://x/w11_24.exe</SCCM>\n\
  <SCCM os=\"win11\" version=\"25H2\" date=\"2025-12-23\" crc=\"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\">https://x/w11_25.exe</SCCM>\n\
  <HSA os=\"win11\" version=\"22H2\" crc=\"0000000000000000000000000000000000000000000000000000000000000000\">https://x/hsa.exe</HSA>\n\
 </Model>\n</ModelList>\n";

#[test]
fn finds_the_packs_of_a_machine_type() {
    let packs = Vendor::Lenovo.packs(CATALOG, "21cc").unwrap();
    assert_eq!(packs.len(), 4, "SCCM packs only, no BIOS/HSA: {packs:?}");
    assert!(packs.iter().all(|p| p.model == "ThinkPad X1 Carbon 10TH Gen"));
    assert_eq!(packs[2].url, "https://x/w11_24.exe");
    assert_eq!(packs[2].sha256, SHA_EE);
    assert!(Vendor::Lenovo.packs(CATALOG, "9999").unwrap().is_empty());
}

#[test]
fn selects_the_release_or_the_closest_older_one() {
    let packs = Vendor::Lenovo.packs(CATALOG, "21CB").unwrap();
    assert_eq!(select_pack(&packs, "win11", "24H2").unwrap().release, "24H2");
    assert_eq!(select_pack(&packs, "win11", "23H2").unwrap().release, "22H2");
    assert_eq!(select_pack(&packs, "win11", "26H1").unwrap().release, "25H2");
    // older than every pack: take the oldest one rather than nothing
    assert_eq!(select_pack(&packs, "win11", "21H2").unwrap().release, "22H2");
    assert_eq!(
        select_pack(&packs, "win10", "22H2").unwrap().url,
        "https://x/w10_22h2.exe"
    );
    let m715q = Vendor::Lenovo.packs(CATALOG, "10M4").unwrap();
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

/// Plays the computer: every download is `pack`, and a program that unpacks writes one driver.
#[derive(Default)]
pub(super) struct Fake {
    pub programs: Vec<&'static str>,
    pub docker: bool,
    pub windows: bool,
    pub signer: Option<String>,
    pub calls: RefCell<Vec<Invocation>>,
    pub downloads: RefCell<Vec<String>>,
    pub said: RefCell<Vec<String>>,
    /// These programs end with success but unpack nothing.
    pub empty: Vec<&'static str>,
    /// Path of the driver in the pack.
    pub driver: Option<String>,
}

impl Fake {
    pub fn with(programs: &[&'static str], docker: bool, windows: bool) -> Self {
        Fake {
            programs: programs.to_vec(),
            docker,
            windows,
            ..Fake::default()
        }
    }
}

impl Host for Fake {
    fn windows(&self) -> bool {
        self.windows
    }
    fn cancelled(&self) -> bool {
        false
    }
    fn say(&self, line: &str) {
        self.said.borrow_mut().push(line.into());
    }
    fn find(&self, program: &str) -> Option<PathBuf> {
        self.programs.contains(&program).then(|| program.into())
    }
    fn drive_root(&self, _: &Path) -> Option<PathBuf> {
        None
    }
    fn docker(&self) -> bool {
        self.docker
    }
    fn download(&self, url: &str, hosts: Option<&[&str]>, dest: &Path) -> io::Result<()> {
        assert!(
            hosts.is_none_or(|hosts| tools::host_allowed(url, hosts)),
            "{url} is not the vendor's"
        );
        self.downloads.borrow_mut().push(url.into());
        fs::write(dest, "pack")
    }
    fn signer(&self, _: &Path) -> io::Result<String> {
        self.signer.clone().ok_or_else(|| io::Error::other("not signed"))
    }
    fn run(&self, invocation: &Invocation) -> io::Result<()> {
        self.calls.borrow_mut().push(invocation.clone());
        let program = invocation.program.to_string_lossy();
        if self.empty.iter().any(|name| *name == program) || invocation.args[0] == "build" {
            return Ok(());
        }
        let out = invocation.args.iter().find_map(|arg| {
            arg.strip_suffix(":/out")
                .or(arg.strip_prefix("/DIR="))
                .or(arg.strip_prefix("/e="))
                .or(arg.strip_prefix("-o"))
        });
        let out = Path::new(out.or(invocation.args.iter().map(String::as_str).nth(2)).unwrap());
        let driver = out.join(self.driver.as_deref().unwrap_or("test.inf"));
        fs::create_dir_all(driver.parent().unwrap())?;
        fs::write(driver, "[Version]")?;
        if let Some(count) = invocation.args.iter().find_map(|arg| arg.strip_suffix(":/count")) {
            fs::write(count, "1\n")?;
        }
        Ok(())
    }
}

fn options(catalog: &Path) -> Options {
    Options {
        catalogs: vec![(Vendor::Lenovo, catalog.into())],
        ..Options::default()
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
        prune_payloads(share, || crate::mutation::ShareLock::acquire(share));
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

    let host = Fake::with(&[], true, false);
    let fetched = fetch(Vendor::Lenovo, &share, &work, "21cb", &options(&catalog), &host).unwrap();
    assert_eq!(fetched.dest, share.join("DriverPacks").join("Lenovo").join("21CB"));
    assert_eq!(fetched.unpacked, "Docker");
    assert_eq!(
        *host.downloads.borrow(),
        ["https://x/w11_24.exe"],
        "no catalog download"
    );
    let calls = host.calls.into_inner();
    assert_eq!(calls.len(), 2, "build + unpack");
    assert!(fetched.dest.join("test.inf").is_file());
    let record = record(&fetched.dest).unwrap();
    assert_eq!((record.release.as_str(), record.sha256.as_str()), ("24H2", SHA_EE));
    assert_eq!((record.files, record.bytes, record.unpacked.as_str()), (1, 9, "Docker"));
    assert_eq!(
        fs::read_dir(&work).unwrap().count(),
        0,
        "the work folder is empty again"
    );
    assert_eq!(fs::read_dir(fetched.dest.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn a_file_with_a_long_path_arrives_and_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let share = tmp.path().join("share");
    let catalog = tmp.path().join("catalog.xml");
    fs::write(&catalog, CATALOG).unwrap();
    fs::create_dir_all(share.join("Control")).unwrap();
    fs::write(
        share.join("Control/Bootstrap.ini"),
        "[Default]\nDeployRoot=\\\\deploy.example.com\\Deploy$\n",
    )
    .unwrap();
    let long = format!("{0}/{0}/{0}/test.inf", "network-adapter-example-".repeat(3));
    let host = Fake {
        driver: Some(long.clone()),
        ..Fake::with(&["innoextract"], false, true)
    };
    // The real programs work below the root of a drive; here the work folder is as deep as it is.
    let fetched = fetch(Vendor::Lenovo, &share, tmp.path(), "21CB", &options(&catalog), &host).unwrap();
    // innoextract's own top folder is gone.
    let (_, inside) = long.split_once('/').unwrap();
    let file = fetched.dest.join(inside);
    assert_eq!(fs::read_to_string(&file).unwrap(), "[Version]");
    let host = Fake {
        driver: Some(format!("a/{}", long.replace("test.inf", &"b".repeat(80)) + ".inf")),
        ..Fake::with(&[], true, false)
    };
    let fetched = fetch(Vendor::Lenovo, &share, tmp.path(), "21CB", &options(&catalog), &host).unwrap();
    assert_eq!(fetched.warnings.len(), 1);
    assert!(
        fetched.warnings[0].contains(r"below \\deploy.example.com\Deploy$"),
        "{:?}",
        fetched.warnings
    );
    assert_eq!(record(&fetched.dest).unwrap().warnings, fetched.warnings);
    // The files of the pool, the removal and the next update manage the length, too.
    fetch(Vendor::Lenovo, &share, tmp.path(), "21CB", &options(&catalog), &host).unwrap();
    let aside = remove(&share, Vendor::Lenovo, "21cb").unwrap();
    clear_away(&share, &aside).unwrap();
    assert!(!fetched.dest.exists());
    assert_eq!(fs::read_dir(share.join("DriverPacks/Lenovo")).unwrap().count(), 0);
    assert!(remove(&share, Vendor::Lenovo, "21CB").is_err());
}

#[test]
fn the_next_way_is_tried_when_one_unpacks_no_driver() {
    let tmp = tempfile::tempdir().unwrap();
    let catalog = tmp.path().join("catalog.xml");
    fs::write(
        &catalog,
        DELL.replace(
            "ACAA37008895DB1196A8A224A95CC55D3FBA8C627F3813C7807873DC4B6227BA",
            SHA_EE,
        ),
    )
    .unwrap();
    let options = Options {
        catalogs: vec![(Vendor::Dell, catalog)],
        ..Options::default()
    };
    let host = Fake {
        empty: vec!["7z"],
        signer: Some("Dell Technologies Inc.".into()),
        ..Fake::with(&["7z"], false, true)
    };
    let fetched = fetch(Vendor::Dell, tmp.path(), tmp.path(), "0E5E", &options, &host).unwrap();
    assert_eq!(fetched.unpacked, "Dell's own extraction, signature checked");
    assert!(
        host.said.borrow().iter().any(|line| line.contains("7-Zip failed")),
        "{:?}",
        host.said
    );

    // Nothing left to try: the error names each way.
    let host = Fake { signer: None, ..host };
    let error = fetch(Vendor::Dell, tmp.path(), tmp.path(), "0E5E", &options, &host)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("7-Zip: driver pack contains no") && error.contains("not signed"),
        "{error}"
    );
}

#[test]
fn a_download_that_does_not_match_the_catalog_is_never_unpacked() {
    let tmp = tempfile::tempdir().unwrap();
    let catalog = tmp.path().join("catalog.xml");
    fs::write(&catalog, CATALOG.replace(SHA_EE, SHA_DD)).unwrap();
    let host = Fake::with(&["innoextract"], true, true);
    let error = fetch(
        Vendor::Lenovo,
        tmp.path(),
        tmp.path(),
        "21CB",
        &options(&catalog),
        &host,
    )
    .unwrap_err();
    assert!(error.to_string().contains("does not match the catalog"), "{error}");
    assert!(host.calls.borrow().is_empty());
}

#[test]
fn a_catalog_is_downloaded_once_unpacked_and_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let options = Options {
        keep_catalogs: Some(keep.clone()),
        ..Options::default()
    };
    let host = Fake {
        // expand.exe names the only file of a cab after the cab.
        driver: Some("DriverPackCatalog.cab".into()),
        ..Fake::with(&["expand"], false, true)
    };
    let done = refresh_catalogs(&[Vendor::Dell, Vendor::Lenovo], tmp.path(), &options, &host);
    assert!(done.iter().all(|(_, result)| result.is_ok()), "{done:?}");
    assert_eq!(*host.downloads.borrow(), [DELL_CATALOG_URL, LENOVO_CATALOG_URL]);
    assert_eq!(fs::read_to_string(keep.join("Dell.xml")).unwrap(), "[Version]");
    assert_eq!(fs::read_to_string(keep.join("Lenovo.xml")).unwrap(), "pack");
}

// Real entries from DriverPackCatalog.xml (descriptions trimmed).
pub(super) const DELL: &str = "<DriverPackManifest baseLocation=\"downloads.dell.com\">\n\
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
    let packs = Vendor::Dell.packs(DELL, "0e5e").unwrap();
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
    let packs = Vendor::Dell.packs(DELL, "0E2A").unwrap();
    assert_eq!(packs.len(), 2);
    assert_eq!(select_pack(&packs, "win11", "24H2").unwrap().date, "2026-12-07");
    assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().sha256, "ab");
    assert!(Vendor::Dell.packs(DELL, "FFFF").unwrap().is_empty());
}

#[test]
fn finds_hp_packs_by_product() {
    let packs = Vendor::Hp.packs(HP, "8a8e").unwrap();
    assert_eq!(packs.len(), 2, "IoT entries skipped: {packs:?}");
    let w11 = select_pack(&packs, "win11", "24H2").unwrap();
    assert_eq!((w11.release.as_str(), w11.date.as_str()), ("22H2", "2022-09-27"));
    assert_eq!(w11.url, "https://ftp.hp.com/pub/softpaq/sp142501-143000/sp142807.exe");
    assert_eq!(
        w11.sha256,
        "89692d165c4a886bd4e23da26a7739b21be28a5dbdebe06eac46482b3797b31c"
    );
    assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().url, "https://x/sp1.exe");
    assert_eq!(Vendor::Hp.packs(HP, "8861").unwrap().len(), 1);
    assert!(Vendor::Hp.packs(HP, "9999").unwrap().is_empty());
    let amp = HP
        .replace("https://x/sp1.exe", "https://x/a?b=1&amp;c=&#50;")
        .replace("HP ProBook 445 G7", "HP ProBook &amp; Elite");
    let packs = Vendor::Hp.packs(&amp, "8a8e").unwrap();
    assert_eq!(select_pack(&packs, "win10", "22H2").unwrap().url, "https://x/a?b=1&c=2");
    assert_eq!(packs[0].model, "HP ProBook & Elite");
}

#[test]
fn rejects_model_keys_that_leave_the_vendor_folder() {
    for key in ["..", "../..", "21/B", "21\\B", "21CB/..", "", "21CB1"] {
        assert!(pack_dir(Path::new("s"), "Lenovo", key).is_err(), "{key}");
    }
    assert!(pack_dir(Path::new("s"), "Lenovo", "21cb")
        .unwrap()
        .ends_with("DriverPacks/Lenovo/21CB"));

    // A hostile Models.txt line is reported and never reaches a program.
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
    let host = Fake::with(&["innoextract"], true, true);
    let report = sync(&share, tmp.path(), &options(&catalog), &host).unwrap();
    assert!(
        matches!(report.as_slice(), [(Vendor::Lenovo, key, SyncOutcome::Failed(_))] if key == "../.."),
        "{report:?}"
    );
    assert!(host.downloads.borrow().is_empty() && host.calls.borrow().is_empty());
}

#[test]
fn an_edit_of_the_queue_keeps_its_encoding_and_an_unreadable_one_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let share = tmp.path();
    let file = share.join("DriverPacks/Models.txt");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let utf16 = |text: &str| -> Vec<u8> {
        let units = std::iter::once(0xFEFF).chain(text.encode_utf16());
        units.flat_map(u16::to_le_bytes).collect()
    };
    for (before, after) in [
        // Windows-1252, UTF-8 with a mark, UTF-16.
        (
            b"# B\xFCro\nLenovo 21CB\n".to_vec(),
            b"# B\xFCro\nLenovo 21CB\nHP 8B41\n".to_vec(),
        ),
        (
            "\u{feff}Lenovo 21CB\n# Büro\n".into(),
            "\u{feff}Lenovo 21CB\n# Büro\nHP 8B41\n".into(),
        ),
        (utf16("# Büro\nLenovo 21CB\n"), utf16("# Büro\nLenovo 21CB\nHP 8B41\n")),
    ] {
        fs::write(&file, before).unwrap();
        assert_eq!(sync_models(share).unwrap(), [(Vendor::Lenovo, "21CB".to_string())]);
        edit_models(share, |text| format!("{text}HP 8B41\n")).unwrap();
        assert_eq!(fs::read(&file).unwrap(), after);
    }
    fs::write(&file, [0xFF, 0xFE, 0x41]).unwrap();
    assert!(edit_models(share, |_| "HP 8B41\n".into()).is_err());
    assert!(sync_models(share).is_err() && fs::read(&file).unwrap().len() == 3);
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

    let host = Fake::with(&["innoextract"], false, true);
    let report = sync(&share, &work, &options(&catalog), &host).unwrap();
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
    assert_eq!(host.downloads.borrow().len(), 2);

    // a second run finds both packs current and downloads nothing
    let again = Fake::default();
    let report = sync(&share, &work, &options(&catalog), &again).unwrap();
    assert!(
        report
            .iter()
            .filter(|(_, k, _)| k != "10M4")
            .all(|(_, _, o)| *o == SyncOutcome::Unchanged),
        "{report:?}"
    );
    assert!(again.downloads.borrow().is_empty());
}

#[test]
fn empty_extraction_keeps_the_previous_pack() {
    let tmp = tempfile::tempdir().unwrap();
    let dest = pack_dir(tmp.path(), "Lenovo", "21CB").unwrap();
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("prior.inf"), b"keep").unwrap();
    let pack = Vendor::Lenovo.packs(CATALOG, "21CB").unwrap().remove(0);
    let pack = DriverPack {
        sha256: SHA_EE.into(),
        url: "https://download.lenovo.com/pack.exe".into(),
        ..pack
    };
    let host = Fake {
        empty: vec!["innoextract"],
        ..Fake::with(&["innoextract"], false, false)
    };
    assert!(install(
        Vendor::Lenovo,
        tmp.path(),
        tmp.path(),
        "21CB",
        pack,
        &Options::default(),
        &host
    )
    .is_err());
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
    let packs = Vendor::Dell.packs(xml, "0E2A").unwrap();
    assert_eq!(packs.len(), 2);
    assert_eq!(packs[0].sha256, "");
    assert_eq!(packs[1].sha256, "dead");
}

#[test]
fn rejects_non_https_and_bad_sha_and_decodes_lenovo_entities() {
    let tmp = tempfile::tempdir().unwrap();
    let host = Fake::with(&["innoextract"], true, true);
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
        &Options::default(),
        &host
    )
    .is_err());
    let bad_sha = DriverPack {
        url: "https://x/a.exe".into(),
        sha256: "short".into(),
        ..Vendor::Lenovo.packs(CATALOG, "21CB").unwrap().remove(0)
    };
    assert!(install(
        Vendor::Lenovo,
        tmp.path(),
        tmp.path(),
        "21CB",
        bad_sha,
        &Options::default(),
        &host
    )
    .is_err());

    assert!(host.downloads.borrow().is_empty());

    let amp = CATALOG
        .replace("https://x/w11_24.exe", "https://x/a?b=1&amp;c=&#50;")
        .replace("ThinkPad X1 Carbon 10TH Gen", "ThinkPad &amp; X1");
    let packs = Vendor::Lenovo.packs(&amp, "21CB").unwrap();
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
    // No program and no Docker: a download would fail.
    let host = Fake::default();
    let report = sync(&share, &work, &options(&catalog), &host).unwrap();
    assert!(host.downloads.borrow().is_empty());
    assert_eq!(report, vec![(Vendor::Lenovo, "21CB".into(), SyncOutcome::Unchanged)]);
    assert!(share.join("DriverPacks/Lenovo/21CB/DriverPack.txt").is_file());
}
