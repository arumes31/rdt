use std::fs;
use std::process::Command;

#[test]
fn native_serve_prefers_a_complete_http_set_unless_forced_to_tftp() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    let root = dir.path().join("root");
    let wim = media.join("boot.wim");
    for name in ["EFI/Boot/bootx64.efi", "EFI/Microsoft/Boot/BCD", "Boot/boot.sdi"] {
        let file = media.join("Content").join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, name).unwrap();
    }
    fs::write(&wim, "image").unwrap();
    let stage = |extra: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_rdt"))
            .args(["pxe", "serve"])
            .arg(&media)
            .arg(&root)
            .arg("--boot-wim")
            .arg(&wim)
            .args(["--server", "127.0.0.1", "--no-run"])
            .args(extra)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        String::from_utf8(result.stdout).unwrap()
    };
    assert!(stage(&[]).contains("signed bootmgr"));
    fs::create_dir_all(root.join("uefi")).unwrap();
    for file in ["uefi/snponly-shim.efi", "uefi/snponly.efi", "wimboot"] {
        fs::write(root.join(file), file).unwrap();
    }
    assert!(stage(&[]).contains("signed iPXE with TFTP fallback"));
    assert!(stage(&["--tftp-only"]).contains("signed bootmgr"));
    fs::write(root.join("wimboot"), []).unwrap();
    assert!(stage(&[]).contains("signed bootmgr"));
}
