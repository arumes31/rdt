//! Only published boot files are available to preboot clients on the site LAN.
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::network::Network;
use crate::https::{Body, Handler, Response};
use rdt_share::pxe_loader::{file_name, Choice};
use rdt_share::pxe_tftp::resolve_path;
use serde_json::{json, Value};

const FILES: [&str; 6] = [
    "uefi/snponly-shim.efi",
    "uefi/snponly.efi",
    "wimboot",
    "boot/bcd",
    "boot/boot.sdi",
    "sources/boot.wim",
];

pub fn busy() -> bool {
    crate::https::BOOT_CONNECTIONS.load(std::sync::atomic::Ordering::Relaxed) != 0
}

pub fn complete(root: &Path) -> bool {
    FILES.iter().all(|name| {
        resolve_path(root, name)
            .and_then(std::fs::metadata)
            .is_ok_and(|m| m.len() > 0)
    })
}

fn script(address: Ipv4Addr) -> Vec<u8> {
    format!(
        r#"#!ipxe
echo RDT - loading Windows PE over HTTP
set base http://{address}:8081
kernel ${{base}}/wimboot || kernel tftp://{address}/wimboot || goto failed
initrd ${{base}}/boot/bcd BCD || initrd tftp://{address}/boot/bcd BCD || goto failed
initrd ${{base}}/boot/boot.sdi boot.sdi || initrd tftp://{address}/boot/boot.sdi boot.sdi || goto failed
echo Downloading boot.wim
initrd ${{base}}/sources/boot.wim boot.wim || initrd tftp://{address}/sources/boot.wim boot.wim || goto failed
echo Download complete - starting Windows PE
boot || goto failed
:failed
echo Windows PE boot failed
prompt Press a key to return to firmware
exit
"#
    )
    .into_bytes()
}

pub fn handler(root: PathBuf, network: Network) -> Arc<Handler> {
    Arc::new(move |request| {
        if !matches!(request.peer, IpAddr::V4(ip) if network.contains(ip))
            || !matches!(request.method.as_str(), "GET" | "HEAD")
        {
            return Response::empty(403);
        }
        let name = request.path.strip_prefix('/').unwrap_or("");
        if name == "boot.ipxe" {
            return Response {
                status: 200,
                kind: "text/plain",
                body: Body::Bytes(script(network.address)),
            };
        }
        if !FILES.contains(&name) {
            return Response::empty(404);
        }
        let Ok(file) = resolve_path(&root, name).and_then(std::fs::File::open) else {
            return Response::empty(404);
        };
        let Ok(meta) = file.metadata() else {
            return Response::empty(500);
        };
        let kind = if name.ends_with(".efi") {
            "application/efi"
        } else {
            "application/octet-stream"
        };
        Response {
            status: 200,
            kind,
            body: Body::File(file, 0, meta.len()),
        }
    })
}

/// MAC-specific Windows loader choices take precedence over the default shim.
pub fn classes(address: Ipv4Addr, choice: &Choice) -> Value {
    let base = format!("http://{address}:8081");
    let mut classes = vec![json!({
        "name":"rdt-ipxe",
        "test":"option[175].exists or option[77].hex == 0x69505845 or option[77].hex == 0x0469505845",
        "next-server":address, "boot-file-name":format!("{base}/boot.ipxe")
    })];
    let uefi = "substring(option[60].text,0,9) == 'PXEClient' and (option[93].hex == 0x0007 or option[93].hex == 0x0009) and not member('rdt-ipxe')";
    let mut default = uefi.to_string();
    for (index, (mac, ca)) in choice.macs.iter().enumerate() {
        let condition = format!("pkt4.mac == 0x{}", mac.replace(':', ""));
        classes.push(json!({
            "name":format!("rdt-loader-{index}"), "test":format!("{uefi} and {condition}"),
            "next-server":address, "boot-file-name":file_name(*ca)
        }));
        default.push_str(&format!(" and not ({condition})"));
    }
    classes.push(json!({
        "name":"rdt-uefi-x64", "test":default, "next-server":address,
        "boot-file-name":"uefi/snponly-shim.efi"
    }));
    classes.push(json!({
        "name":"rdt-http-x64",
        "test":"substring(option[60].text,0,10) == 'HTTPClient' and option[93].hex == 0x0010 and not member('rdt-ipxe')",
        "next-server":address, "boot-file-name":format!("{base}/uefi/snponly-shim.efi"),
        "option-data":[{"name":"vendor-class-identifier","data":"HTTPClient","always-send":true}]
    }));
    Value::Array(classes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn serve_only_the_local_boot_set() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(!complete(root));
        for name in FILES {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, name).unwrap();
        }
        assert!(complete(root));
        let network = Network {
            address: Ipv4Addr::LOCALHOST,
            interface: "lo".into(),
            prefix: 8,
            gateway: None,
            leased: false,
        };
        let rules = classes(network.address, &Choice::default());
        assert_eq!(rules[0]["boot-file-name"], "http://127.0.0.1:8081/boot.ipxe");
        assert_eq!(rules[1]["boot-file-name"], "uefi/snponly-shim.efi");
        let listener = TcpListener::bind((network.address, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let serve = handler(root.into(), network);
        let thread = std::thread::spawn(move || crate::https::serve_boot(listener, serve, stopping));
        let get = |path: &str| {
            let mut client = TcpStream::connect(addr).unwrap();
            client
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            write!(client, "GET /{path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            let mut answer = String::new();
            client.read_to_string(&mut answer).unwrap();
            answer
        };
        assert!(get("boot.ipxe").contains("http://127.0.0.1:8081"));
        assert!(get("sources/boot.wim").ends_with("\r\n\r\nsources/boot.wim"));
        assert!(get("loader.conf").starts_with("HTTP/1.1 404"));
        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap().unwrap();
    }
}
