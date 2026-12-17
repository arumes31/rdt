//! Network boot (PXE) of the LiteTouch boot image without WDS.
//!
//! A TFTP/HTTP root is staged from a media tree's boot files and served by
//! dnsmasq in proxyDHCP mode (next to the existing DHCP server) inside a
//! Docker container on a Linux host with host networking.
//!
//! Two boot paths:
//! - signed (default): the firmware loads Microsoft's signed `bootmgfw.efi`
//!   over TFTP, which reads `\Boot\BCD`, `boot.sdi` and the boot WIM over TFTP
//!   itself. Works with Secure Boot on; TFTP makes the WIM transfer slow.
//! - iPXE: the firmware loads `snponly.efi`, which fetches `wimboot` and the
//!   boot files over HTTP. Fast, but iPXE/wimboot are not Microsoft-signed,
//!   so Secure Boot must be off.

use std::fs;
use std::io;
use std::path::Path;

/// Docker image tag `rdt pxe serve` builds and runs.
pub const IMAGE: &str = "rdt-pxe";

/// Dockerfile of the server image: dnsmasq (proxyDHCP + TFTP), iPXE's EFI
/// binaries, wimboot and busybox httpd.
pub const DOCKERFILE: &str = r#"FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends dnsmasq ipxe busybox ca-certificates curl \
 && curl -fsSL -o /usr/lib/ipxe/wimboot https://github.com/ipxe/wimboot/releases/download/v2.9.0/wimboot \
 && echo '5f067ccdc4d084d5bf77b6c853bd0f8402dfc2b4cd1b103d358993ae97fae8e3  /usr/lib/ipxe/wimboot' | sha256sum -c - \
 && apt-get purge -y curl && apt-get autoremove -y && rm -rf /var/lib/apt/lists/*
# iPXE binaries and wimboot come from the image, the rest from the staged root.
CMD ["/bin/sh", "-c", "cp /usr/lib/ipxe/snponly.efi /usr/lib/ipxe/ipxe.efi /usr/lib/ipxe/wimboot /srv/pxe/ && busybox httpd -p 80 -h /srv/pxe && exec dnsmasq --keep-in-foreground --log-facility=- --conf-file=/srv/pxe/dnsmasq.conf"]
"#;

/// Copy the boot files of a media `Content` tree (after `rdt boot stage`) and
/// the boot WIM into `root`, all lower-case because dnsmasq's `tftp-lowercase`
/// folds the mixed-case, backslashed names bootmgr asks for.
pub fn stage_root(content: &Path, boot_wim: &Path, root: &Path) -> io::Result<u64> {
    let files: [(&Path, String); 4] = [
        (&content.join("EFI/Boot/bootx64.efi"), "bootmgfw.efi".into()),
        (&content.join("Boot/BCD"), "boot/bcd".into()),
        (&content.join("Boot/boot.sdi"), "boot/boot.sdi".into()),
        (boot_wim, "sources/boot.wim".into()),
    ];
    let mut count = 0;
    for (src, rel) in files {
        if !src.is_file() {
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
    // Optional, but a network-booted bootmgr asks for its fonts, resources
    // (bootres.dll) and messages under \EFI\Microsoft\Boot and \<lang>\.
    count += copy_lowercase(&content.join("EFI/Microsoft/Boot"), &root.join("efi/microsoft/boot"))?;
    if let Ok(langs) = fs::read_dir(content.join("EFI/Boot")) {
        for lang in langs.flatten() {
            let mui = lang.path().join("bootx64.efi.mui");
            if mui.is_file() {
                let dir = root.join(lang.file_name().to_string_lossy().to_lowercase());
                fs::create_dir_all(&dir)?;
                crate::share::copy_file(&mui, dir.join("bootmgfw.efi.mui"))?;
                count += 1;
            }
        }
    }
    Ok(count)
}

/// Copy a tree with lower-cased names; a missing source copies nothing.
fn copy_lowercase(src: &Path, dest: &Path) -> io::Result<u64> {
    let Ok(entries) = fs::read_dir(src) else { return Ok(0) };
    fs::create_dir_all(dest)?;
    let mut count = 0;
    for entry in entries {
        let entry = entry?;
        let target = dest.join(entry.file_name().to_string_lossy().to_lowercase());
        if entry.path().is_dir() {
            count += copy_lowercase(&entry.path(), &target)?;
        } else {
            crate::share::copy_file(entry.path(), target)?;
            count += 1;
        }
    }
    Ok(count)
}

/// dnsmasq configuration: proxyDHCP for `server`'s subnet, TFTP, and the
/// boot file per path. `interface` limits it to one NIC.
pub fn dnsmasq_conf(server: &str, interface: Option<&str>, ipxe: bool) -> String {
    let mut c = String::from("port=0\nlog-dhcp\nenable-tftp\ntftp-root=/srv/pxe\ntftp-lowercase\n");
    if let Some(i) = interface {
        c.push_str(&format!("interface={i}\nbind-interfaces\n"));
    }
    // Proxy mode: the site DHCP server keeps handing out addresses.
    c.push_str(&format!("dhcp-range={server},proxy\n"));
    c.push_str("dhcp-match=set:efi64,option:client-arch,7\ndhcp-match=set:efi64,option:client-arch,9\n");
    if ipxe {
        // iPXE asks again with user class iPXE: hand it the HTTP script. Proxy
        // mode answers only from pxe-service (dhcp-boot is not used there).
        c.push_str("dhcp-userclass=set:ipxe,iPXE\n");
        c.push_str(&format!(
            "pxe-service=tag:ipxe,x86-64_EFI,\"RDT\",http://{server}/boot.ipxe\npxe-service=tag:!ipxe,x86-64_EFI,\"RDT (iPXE)\",snponly.efi\n"
        ));
    } else {
        c.push_str("pxe-service=x86-64_EFI,\"RDT\",bootmgfw.efi\n");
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

/// Write `dnsmasq.conf` (and `boot.ipxe`) into a staged root.
pub fn write_config(root: &Path, server: &str, interface: Option<&str>, ipxe: bool) -> io::Result<()> {
    fs::write(root.join("dnsmasq.conf"), dnsmasq_conf(server, interface, ipxe))?;
    if ipxe {
        fs::write(root.join("boot.ipxe"), ipxe_script(server))?;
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
        let c = dnsmasq_conf("10.0.0.5", Some("eth0"), false);
        assert!(c.contains("dhcp-range=10.0.0.5,proxy"));
        assert!(c.contains("pxe-service=x86-64_EFI,\"RDT\",bootmgfw.efi"));
        assert!(c.contains("interface=eth0"));
        assert!(c.contains("tftp-lowercase"));
        assert!(!c.contains("ipxe"));
    }

    #[test]
    fn ipxe_path_breaks_the_loop_by_user_class() {
        let c = dnsmasq_conf("10.0.0.5", None, true);
        assert!(c.contains("pxe-service=tag:ipxe,x86-64_EFI,\"RDT\",http://10.0.0.5/boot.ipxe"));
        assert!(c.contains("tag:!ipxe,x86-64_EFI"));
        assert!(!c.contains("interface="));
        let s = ipxe_script("10.0.0.5");
        assert!(s.starts_with("#!ipxe\nkernel http://10.0.0.5/wimboot"));
        assert!(s.contains("boot.wim boot.wim"));
    }

    #[test]
    fn stage_root_lowercases_and_requires_boot_files() {
        let tmp = std::env::temp_dir().join(format!("rdt-pxe-{}", std::process::id()));
        let content = tmp.join("Content");
        let root = tmp.join("root");
        let wim = tmp.join("LiteTouchPE_x64.wim");
        assert!(stage_root(&content, &wim, &root).is_err());
        for f in [
            "EFI/Boot/bootx64.efi",
            "EFI/Boot/en-US/bootx64.efi.mui",
            "EFI/Microsoft/Boot/Fonts/SEGMONO_BOOT.TTF",
            "Boot/BCD",
            "Boot/boot.sdi",
        ] {
            let p = content.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        fs::write(&wim, "wim").unwrap();
        assert_eq!(stage_root(&content, &wim, &root).unwrap(), 6);
        assert!(root.join("bootmgfw.efi").is_file());
        assert!(root.join("boot/bcd").is_file());
        assert!(root.join("efi/microsoft/boot/fonts/segmono_boot.ttf").is_file());
        assert!(root.join("en-us/bootmgfw.efi.mui").is_file());
        assert_eq!(fs::read_to_string(root.join("sources/boot.wim")).unwrap(), "wim");
        assert!(docker_run_args("/srv/x").contains(&"/srv/x:/srv/pxe".to_string()));
        fs::remove_dir_all(tmp).unwrap();
    }
}
