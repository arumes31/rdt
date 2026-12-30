//! Network boot (PXE) of the LiteTouch boot image without WDS.
//!
//! A TFTP/HTTP root is staged from a media tree's boot files. DHCP/proxyDHCP
//! (and optional HTTP for `--ipxe`) run in dnsmasq/busybox inside a Docker
//! container on a Linux host with host networking, while [`crate::pxe_tftp`]
//! serves TFTP natively with RFC 7440 `windowsize` support.
//!
//! Native serve prefers signed iPXE over HTTP when its boot files are present.
//! This module stages the Windows fallback and generates Docker configurations:
//! - Windows TFTP: the firmware loads Microsoft's signed `bootmgfw.efi`
//!   over TFTP, which reads `\Boot\BCD`, `boot.sdi` and the boot WIM over TFTP
//!   itself. Works with Secure Boot on; the staged BCD tunes
//!   `ramdisktftpblocksize` and `ramdisktftpwindowsize` via [`crate::pxe_bcd`].
//! - Docker `--ipxe`: the firmware loads `snponly.efi`, which fetches `wimboot` and the
//!   boot files over HTTP. Fast, but iPXE/wimboot are not Microsoft-signed,
//!   so Secure Boot must be off.

use std::fs;
use std::io;
use std::path::Path;

use crate::boot::SecureBootCa;
use crate::pxe_loader::{self, file_name, Choice};

/// Errors of a receive that say nothing about the socket: nothing came in time, a packet larger than the buffer, or
/// on Windows an earlier answer whose PC no longer listens. Any PC can cause them, so a server must go on.
pub(crate) fn passing(error: &io::Error) -> bool {
    let too_large = match std::env::consts::OS {
        "windows" => 10040,
        "linux" => 90,
        _ => 40,
    };
    // WSAENETRESET has no kind of its own.
    let reset = cfg!(windows) && error.raw_os_error() == Some(10052);
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::Interrupted
            | io::ErrorKind::ConnectionReset
    ) || reset
        || error.raw_os_error() == Some(too_large)
}

/// Docker image tag `rdt pxe serve` builds and runs.
pub const IMAGE: &str = "rdt-pxe";

/// Dockerfile of the server image: dnsmasq (proxyDHCP), iPXE's EFI
/// binaries, wimboot and busybox httpd.
pub const DOCKERFILE: &str = r#"FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends dnsmasq ipxe busybox ca-certificates curl \
 && curl -fsSL -o /usr/lib/ipxe/wimboot https://github.com/ipxe/wimboot/releases/download/v2.9.0/wimboot \
 && echo '5f067ccdc4d084d5bf77b6c853bd0f8402dfc2b4cd1b103d358993ae97fae8e3  /usr/lib/ipxe/wimboot' | sha256sum -c - \
 && apt-get purge -y curl && apt-get autoremove -y && rm -rf /var/lib/apt/lists/*
# iPXE binaries and wimboot come from the image, the rest from the staged root.
CMD ["/bin/sh", "-c", "cp /usr/lib/ipxe/snponly.efi /usr/lib/ipxe/ipxe.efi /usr/lib/ipxe/wimboot /srv/pxe/ && { [ ! -f /srv/pxe/boot.ipxe ] || busybox httpd -p 80 -h /srv/pxe; } && exec dnsmasq --keep-in-foreground --log-facility=- --conf-file=/srv/pxe/dnsmasq.conf"]
"#;

/// Copy the boot files of a media `Content` tree (after `rdt boot stage`) and
/// the boot WIM into `root`, all lower-case so [`crate::pxe_tftp`] resolves
/// the mixed-case, backslashed names bootmgr asks for.
pub fn stage_root(content: &Path, boot_wim: &Path, root: &Path) -> io::Result<u64> {
    let files: [(&Path, String); 4] = [
        (&pxe_loader::media_loader(content), pxe_loader::LOADER.into()),
        // UEFI bootmgfw.efi reads \Boot\BCD over TFTP and requires winload.efi;
        // Boot/BCD targets BIOS winload.exe and fails with 0xc0000225 under UEFI.
        (&content.join("EFI/Microsoft/Boot/BCD"), "boot/bcd".into()),
        (&content.join("Boot/boot.sdi"), "boot/boot.sdi".into()),
        (boot_wim, "sources/boot.wim".into()),
    ];
    let mut count = 0;
    for (src, rel) in files {
        let meta = fs::symlink_metadata(src).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{} missing (run `rdt boot stage` first)", src.display()),
                )
            } else {
                e
            }
        })?;
        if crate::mutation::is_link(&meta) {
            return Err(io::Error::other(format!("linked boot file {}", src.display())));
        }
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} missing (run `rdt boot stage` first)", src.display()),
            ));
        }
        let dest = root.join(rel);
        fs::create_dir_all(dest.parent().unwrap_or(root))?;
        crate::share::copy_file(src, &dest)?;
        count += 1;
    }
    count += pxe_loader::stage_root(content, root)?;
    // Patch the staged UEFI BCD (never the source media tree) so bootmgfw.efi
    // negotiates larger blocks and RFC 7440 windowing against pxe_tftp.
    let staged_bcd = root.join("boot/bcd");
    let raw_bcd = fs::read(&staged_bcd)?;
    if let Some(patched) = crate::pxe_bcd::patch_tftp_options(
        &raw_bcd,
        crate::pxe_bcd::DEFAULT_TFTP_BLOCKSIZE,
        crate::pxe_bcd::DEFAULT_TFTP_WINDOWSIZE,
    )? {
        crate::mutation::write_atomic(&staged_bcd, &patched)?;
    }
    // Optional, but a network-booted bootmgr asks for its fonts, resources
    // (bootres.dll) and messages under \EFI\Microsoft\Boot and \<lang>\.
    count += copy_lowercase(&content.join("EFI/Microsoft/Boot"), &root.join("efi/microsoft/boot"))?;
    let efi_boot = content.join("EFI/Boot");
    if let Ok(langs) = fs::read_dir(&efi_boot) {
        for lang in langs {
            let lang = lang?;
            let lang_path = lang.path();
            if crate::mutation::is_link(&fs::symlink_metadata(&lang_path)?) {
                return Err(io::Error::other(format!(
                    "linked boot directory {}",
                    lang_path.display()
                )));
            }
            let mui = lang_path.join("bootx64.efi.mui");
            if let Ok(meta) = fs::symlink_metadata(&mui) {
                if crate::mutation::is_link(&meta) {
                    return Err(io::Error::other(format!("linked boot file {}", mui.display())));
                }
                if meta.is_file() {
                    let dir = root.join(lang.file_name().to_string_lossy().to_lowercase());
                    fs::create_dir_all(&dir)?;
                    crate::share::copy_file(&mui, dir.join("bootmgfw.efi.mui"))?;
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

/// Copy a tree with lower-cased names; a missing source copies nothing.
fn copy_lowercase(src: &Path, dest: &Path) -> io::Result<u64> {
    match fs::symlink_metadata(src) {
        Ok(meta) if crate::mutation::is_link(&meta) => {
            return Err(io::Error::other(format!("linked boot directory {}", src.display())));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    }
    let entries = fs::read_dir(src)?;
    fs::create_dir_all(dest)?;
    let mut count = 0;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if crate::mutation::is_link(&meta) {
            return Err(io::Error::other(format!("linked boot entry {}", path.display())));
        }
        let target = dest.join(entry.file_name().to_string_lossy().to_lowercase());
        if meta.is_dir() {
            count += copy_lowercase(&path, &target)?;
        } else if meta.is_file() {
            crate::share::copy_file(&path, target)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Whether this can be the name of a network interface: it ends up in configuration files and scripts.
pub fn valid_interface(name: &str) -> bool {
    let valid = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-');
    (1..=15).contains(&name.len()) && !name.starts_with('-') && name.bytes().all(valid)
}

/// Reject values that could inject dnsmasq directives or malformed URLs into PXE config.
pub fn validate_target(server: &str, interface: Option<&str>) -> io::Result<()> {
    if server.parse::<std::net::Ipv4Addr>().is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid PXE server IPv4 address '{server}'"),
        ));
    }
    if let Some(iface) = interface {
        if !valid_interface(iface) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid PXE interface name '{iface}'"),
            ));
        }
    }
    Ok(())
}

/// dnsmasq configuration: proxyDHCP for `server`'s subnet and the boot file per
/// path (TFTP is served separately by [`crate::pxe_tftp`]). `interface` limits
/// it to one NIC, and `choice` tells who gets which signed boot manager.
pub fn dnsmasq_conf(server: &str, interface: Option<&str>, ipxe: bool, choice: &Choice) -> String {
    // dhcp-no-override keeps dnsmasq from overloading the BOOTP `file`/`sname`
    // header fields for DHCP options; Microsoft's bootmgfw.efi reads the boot
    // filename from the BOOTP header and fails with 0xc0000225 if it is empty.
    let mut c = String::from("port=0\nlog-dhcp\ndhcp-no-override\n");
    if let Some(i) = interface {
        c.push_str(&format!("interface={i}\nbind-interfaces\n"));
    }
    // Proxy mode: the site DHCP server keeps handing out addresses.
    c.push_str(&format!("dhcp-range={server},proxy\n"));
    c.push_str("dhcp-match=set:efi64,option:client-arch,7\ndhcp-match=set:efi64,option:client-arch,9\n");
    if ipxe {
        // iPXE asks again with user class iPXE: hand it the HTTP script. Proxy
        // mode answers only from pxe-service (dhcp-boot is not used there).
        // Emit both BC_EFI (arch 7, used by EDK2/OpenVMM/Hyper-V) and x86-64_EFI (arch 9).
        c.push_str("dhcp-userclass=set:ipxe,iPXE\n");
        for kind in ["BC_EFI", "x86-64_EFI"] {
            c.push_str(&format!(
                "pxe-service=tag:ipxe,{kind},\"RDT\",http://{server}/boot.ipxe\npxe-service=tag:!ipxe,{kind},\"RDT (iPXE)\",snponly.efi\n"
            ));
        }
    } else {
        let usual = file_name(choice.default);
        let others: Vec<(&String, &SecureBootCa)> =
            choice.macs.iter().filter(|(_, ca)| **ca != choice.default).collect();
        for (mac, _) in &others {
            c.push_str(&format!("dhcp-mac=set:other-ca,{mac}\n"));
        }
        for kind in ["BC_EFI", "x86-64_EFI"] {
            if let Some((_, ca)) = others.first() {
                c.push_str(&format!(
                    "pxe-service=tag:other-ca,{kind},\"RDT\",{}\n",
                    file_name(**ca)
                ));
                c.push_str(&format!("pxe-service=tag:!other-ca,{kind},\"RDT\",{usual}\n"));
            } else {
                c.push_str(&format!("pxe-service={kind},\"RDT\",{usual}\n"));
            }
        }
    }
    c
}

/// iPXE script: wimboot loads the signed boot manager, BCD and WIM over HTTP.
pub fn ipxe_script(server: &str) -> String {
    format!(
        "#!ipxe\nkernel http://{server}/wimboot gui\n\
         initrd http://{server}/bootmgfw.efi bootmgfw.efi\n\
         initrd http://{server}/boot/bcd BCD\n\
         initrd http://{server}/boot/boot.sdi boot.sdi\n\
         initrd http://{server}/sources/boot.wim boot.wim\n\
         boot\n"
    )
}

/// Write `dnsmasq.conf` (and `boot.ipxe`, or remove a stale one) into a staged root.
pub fn write_config(root: &Path, server: &str, interface: Option<&str>, ipxe: bool) -> io::Result<()> {
    validate_target(server, interface)?;
    let loaders = pxe_loader::Loaders {
        root: Some(root.to_path_buf()),
        default: None,
    };
    crate::mutation::write_atomic(
        &root.join("dnsmasq.conf"),
        dnsmasq_conf(server, interface, ipxe, &loaders.choice()).as_bytes(),
    )?;
    let boot_ipxe = root.join("boot.ipxe");
    if ipxe {
        crate::mutation::write_atomic(&boot_ipxe, ipxe_script(server).as_bytes())?;
    } else if let Err(error) = fs::remove_file(boot_ipxe) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    Ok(())
}

/// `docker run` arguments. Host networking is required: proxyDHCP answers
/// broadcasts on the clients' layer-2 segment, which Docker's NAT (and Docker
/// Desktop's VM) never sees.
pub fn docker_run_args(root: &str) -> Vec<String> {
    [
        "run",
        "--rm",
        "--name",
        "rdt-pxe",
        "--network",
        "host",
        "--cap-add",
        "NET_ADMIN",
        "--cap-add",
        "NET_BIND_SERVICE",
        "-v",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([format!("{root}:/srv/pxe"), IMAGE.to_string()])
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_path_serves_bootmgfw_by_proxy_dhcp() {
        let c = dnsmasq_conf("10.0.0.5", Some("eth0"), false, &Choice::default());
        assert!(c.contains("dhcp-range=10.0.0.5,proxy"));
        assert!(c.contains("pxe-service=BC_EFI,\"RDT\",bootmgfw.efi"));
        assert!(c.contains("pxe-service=x86-64_EFI,\"RDT\",bootmgfw.efi"));
        assert!(c.contains("interface=eth0"));
        assert!(!c.contains("enable-tftp"));
        assert!(c.contains("dhcp-no-override"));
        assert!(!c.contains("ipxe"));
        assert!(!c.contains("2023") && !c.contains("dhcp-mac"));

        let choice = Choice::parse("default=2023\n52:54:00:12:34:56=2011\n52:54:00:12:34:57=2023").unwrap();
        let c = dnsmasq_conf("10.0.0.5", None, false, &choice);
        assert!(c.contains("dhcp-mac=set:other-ca,52:54:00:12:34:56\n") && !c.contains("34:57"));
        assert!(c.contains("pxe-service=tag:other-ca,BC_EFI,\"RDT\",bootmgfw.efi\n"));
        assert!(c.contains("pxe-service=tag:!other-ca,BC_EFI,\"RDT\",bootmgfw-2023.efi\n"));
    }

    #[test]
    fn ipxe_path_breaks_the_loop_by_user_class() {
        let c = dnsmasq_conf("10.0.0.5", None, true, &Choice::default());
        assert!(c.contains("pxe-service=tag:ipxe,BC_EFI,\"RDT\",http://10.0.0.5/boot.ipxe"));
        assert!(c.contains("pxe-service=tag:ipxe,x86-64_EFI,\"RDT\",http://10.0.0.5/boot.ipxe"));
        assert!(c.contains("tag:!ipxe,BC_EFI"));
        assert!(c.contains("tag:!ipxe,x86-64_EFI"));
        assert!(!c.contains("interface="));
        let s = ipxe_script("10.0.0.5");
        assert!(s.starts_with("#!ipxe\nkernel http://10.0.0.5/wimboot"));
        assert!(s.contains("boot.wim boot.wim"));
    }

    #[test]
    fn stage_root_lowercases_and_requires_boot_files() {
        let tmp = tempfile::tempdir().unwrap();
        let content = tmp.path().join("Content");
        let root = tmp.path().join("root");
        let wim = tmp.path().join("LiteTouchPE_x64.wim");
        assert!(stage_root(&content, &wim, &root).is_err());
        for (f, body) in [
            ("EFI/Boot/bootx64.efi", "efi"),
            ("EFI/Boot/en-US/bootx64.efi.mui", "mui"),
            ("EFI/Microsoft/Boot/BCD", "uefi-bcd"),
            ("EFI/Microsoft/Boot/Fonts/SEGMONO_BOOT.TTF", "font"),
            ("Boot/BCD", "bios-bcd"),
            ("Boot/boot.sdi", "sdi"),
        ] {
            let p = content.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        fs::write(&wim, "wim").unwrap();
        assert_eq!(stage_root(&content, &wim, &root).unwrap(), 7);
        assert!(root.join("bootmgfw.efi").is_file());
        assert_eq!(fs::read_to_string(root.join("boot/bcd")).unwrap(), "uefi-bcd");
        assert!(root.join("efi/microsoft/boot/fonts/segmono_boot.ttf").is_file());
        assert!(root.join("en-us/bootmgfw.efi.mui").is_file());
        assert_eq!(fs::read_to_string(root.join("sources/boot.wim")).unwrap(), "wim");
        assert!(docker_run_args("/srv/x").contains(&"/srv/x:/srv/pxe".to_string()));
    }

    #[test]
    fn write_config_validates_inputs_and_clears_stale_ipxe() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(write_config(tmp.path(), "10.0.0.5\nscript", None, false).is_err());
        assert!(write_config(tmp.path(), "10.0.0.5", Some("eth0\nfoo"), false).is_err());
        write_config(tmp.path(), "10.0.0.5", Some("eth0"), true).unwrap();
        assert!(tmp.path().join("boot.ipxe").is_file());
        write_config(tmp.path(), "10.0.0.5", Some("eth0"), false).unwrap();
        assert!(!tmp.path().join("boot.ipxe").exists());
    }
}
