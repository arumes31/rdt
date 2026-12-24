//! What a printer gets, and how: ZPL or Brother raster to port 9100 of a label printer or to a Windows printer
//! queue, or a picture through the driver of a queue.

use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use super::draw::Picture;
use super::{Language, Printer};
use crate::jobs::Run;

/// A roll or label for Brother QL printers: width and length in mm (0 for endless), dots across the print head
/// that print, dots to its right that do not, and dots along that print. From the "Raster Command Reference"
/// for QL-800, QL-810W and QL-820NWB.
pub(super) struct Media {
    pub id: &'static str,
    pub width: u8,
    pub length: u8,
    print: usize,
    right: usize,
    print_length: usize,
}

const fn media(id: &'static str, size: (u8, u8), print: usize, right: usize, print_length: usize) -> Media {
    Media {
        id,
        width: size.0,
        length: size.1,
        print,
        right,
        print_length,
    }
}

pub(super) const MEDIA: [Media; 16] = [
    media("12", (12, 0), 106, 29, 0),
    media("29", (29, 0), 306, 6, 0),
    media("38", (38, 0), 413, 12, 0),
    media("50", (50, 0), 554, 12, 0),
    media("54", (54, 0), 590, 0, 0),
    media("62", (62, 0), 696, 12, 0),
    media("17x54", (17, 54), 165, 0, 566),
    media("17x87", (17, 87), 165, 0, 956),
    media("23x23", (23, 23), 236, 42, 202),
    media("29x42", (29, 42), 306, 6, 425),
    media("29x90", (29, 90), 306, 6, 991),
    media("38x90", (38, 90), 413, 12, 991),
    media("39x48", (39, 48), 425, 6, 495),
    media("52x29", (52, 29), 578, 0, 271),
    media("62x29", (62, 29), 696, 12, 271),
    media("62x100", (62, 100), 696, 12, 1109),
];
pub(super) const BROTHER_DPI: u32 = 300;
/// The print head has 720 dots. A line is always sent for all of them.
const HEAD: usize = 720;

pub(super) fn zpl(picture: &Picture, copies: u32) -> Vec<u8> {
    let (row, total) = (picture.row_bytes(), picture.bits.len());
    let hex = rdt_agent::util::hex(&picture.bits).to_ascii_uppercase();
    format!(
        "^XA^PW{}^LL{}^LH0,0^FO0,0^GFA,{total},{total},{row},{hex}^FS^PQ{copies}^XZ\n",
        picture.width, picture.height
    )
    .into_bytes()
}

/// The commands for one print job. The picture stands in the middle of what the printer can reach.
pub(super) fn brother(picture: &Picture, media: &Media, copies: u32) -> Result<Vec<u8>, String> {
    // A label larger than its media is cut at the edges, which printers do anyway. More than that is a mistake.
    let slack = 40;
    let fits = |p: &Picture| {
        p.width <= media.print + slack && (media.length == 0 || p.height <= media.print_length + 2 * slack)
    };
    let turned;
    let picture = if fits(picture) {
        picture
    } else {
        turned = picture.turned();
        if !fits(&turned) {
            return Err(format!(
                "the template is larger than the label {} in the printer",
                media.id
            ));
        }
        &turned
    };
    let lines = if media.length == 0 {
        picture.height
    } else {
        media.print_length
    };
    let left = (media.print as i32 - picture.width as i32) / 2;
    let top = (lines as i32 - picture.height as i32) / 2;
    let mut out = vec![0u8; 400];
    out.extend([0x1b, b'@']);
    for copy in 0..copies {
        out.extend([0x1b, b'i', b'a', 1]); // Raster mode.
        out.extend([0x1b, b'i', b'!', 1]); // Nobody reads the status.
        let kind = if media.length == 0 { 0x0a } else { 0x0b };
        // Kind, width and length count: with another roll in it the printer reports an error instead of printing beside it.
        out.extend([0x1b, b'i', b'z', 0x8e, kind, media.width, media.length]);
        out.extend((lines as u32).to_le_bytes());
        out.extend([u8::from(copy > 0), 0]);
        out.extend([0x1b, b'i', b'M', 0x40, 0x1b, b'i', b'A', 1, 0x1b, b'i', b'K', 0x08]); // Cut after each label.
        out.extend([0x1b, b'i', b'd', if media.length == 0 { 35 } else { 0 }, 0]);
        out.extend([b'M', 0]); // Not compressed: the QL-800 cannot do it.
        for line in 0..lines {
            let mut row = [0u8; HEAD / 8];
            let y = line as i32 - top;
            if (0..picture.height as i32).contains(&y) {
                for x in 0..picture.width {
                    // Dot 0 of the head is at the right edge of the label.
                    let across = left + x as i32;
                    if (0..media.print as i32).contains(&across) && picture.get(x, y as usize) {
                        let dot = media.right + media.print - 1 - across as usize;
                        row[dot / 8] |= 0x80 >> (dot % 8);
                    }
                }
            }
            out.extend([b'g', 0, row.len() as u8]);
            out.extend(row);
        }
        out.push(if copy + 1 == copies { 0x1a } else { 0x0c });
    }
    Ok(out)
}

/// `host` or `host:port`; label printers listen on 9100.
pub(super) fn address(text: &str) -> Option<(String, u16)> {
    let text = text.trim();
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok().filter(|port| *port != 0)?),
        None => (text, 9100),
    };
    let named = !host.is_empty() && host.len() <= 253;
    let safe = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    (named && safe).then(|| (host.to_string(), port))
}

fn to_network(printer: &Printer, bytes: &[u8]) -> Result<(), String> {
    let (host, port) = address(&printer.address).ok_or("its address is not valid")?;
    let shown = |error: std::io::Error| format!("{host}:{port} does not take it: {error}");
    let mut last = format!("{host} has no address");
    for target in (host.as_str(), port).to_socket_addrs().map_err(shown)? {
        match TcpStream::connect_timeout(&target, Duration::from_secs(5)) {
            Ok(mut stream) => {
                stream.set_write_timeout(Some(Duration::from_secs(30))).map_err(shown)?;
                stream.write_all(bytes).and_then(|()| stream.flush()).map_err(shown)?;
                // Printers drop what they have not read when the connection is reset.
                return stream.shutdown(std::net::Shutdown::Write).map_err(shown);
            }
            Err(error) => last = shown(error),
        }
    }
    Err(last)
}

#[cfg(windows)]
mod queue {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    #[repr(C)]
    struct DocInfo {
        name: *mut u16,
        output: *mut u16,
        kind: *mut u16,
    }

    #[link(name = "winspool")]
    extern "system" {
        fn OpenPrinterW(name: *mut u16, printer: *mut *mut c_void, defaults: *mut c_void) -> i32;
        fn StartDocPrinterW(printer: *mut c_void, level: u32, info: *mut DocInfo) -> u32;
        fn WritePrinter(printer: *mut c_void, bytes: *const c_void, count: u32, written: *mut u32) -> i32;
        fn EndDocPrinter(printer: *mut c_void) -> i32;
        fn ClosePrinter(printer: *mut c_void) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Hand the bytes to the printer as they are, past the driver.
    pub fn raw(name: &str, bytes: &[u8]) -> Result<(), String> {
        let failed = |what: &str| format!("{what} '{name}': {}", std::io::Error::last_os_error());
        let (mut printer_name, mut document, mut kind) = (wide(name), wide("RDT label"), wide("RAW"));
        let mut printer = null_mut();
        let mut info = DocInfo {
            name: document.as_mut_ptr(),
            output: null_mut(),
            kind: kind.as_mut_ptr(),
        };
        let size = u32::try_from(bytes.len()).map_err(|_| "the label is too large")?;
        // SAFETY: every pointer leads to a buffer that ends with 0 and lives until the calls are over, and the
        // handle is used only after OpenPrinterW gave it out and is closed once.
        unsafe {
            if OpenPrinterW(printer_name.as_mut_ptr(), &mut printer, null_mut()) == 0 {
                return Err(failed("no printer queue"));
            }
            let mut written = 0;
            let result = if StartDocPrinterW(printer, 1, &mut info) == 0 {
                Err(failed("cannot print to"))
            } else if WritePrinter(printer, bytes.as_ptr().cast(), size, &mut written) == 0 || written != size {
                let error = Err(failed("cannot write to"));
                EndDocPrinter(printer);
                error
            } else if EndDocPrinter(printer) == 0 {
                Err(failed("cannot finish on"))
            } else {
                Ok(())
            };
            ClosePrinter(printer);
            result
        }
    }
}

/// Windows PowerShell prints the picture in its real size. All values come through the environment, none through
/// the command line.
const DRIVER: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
Add-Type -AssemblyName System.Drawing
$picture = [Drawing.Image]::FromFile($env:RDT_LABEL_FILE)
$document = New-Object Drawing.Printing.PrintDocument
$document.PrinterSettings.PrinterName = $env:RDT_LABEL_QUEUE
if (-not $document.PrinterSettings.IsValid) { throw "there is no printer queue '$env:RDT_LABEL_QUEUE'" }
$document.PrinterSettings.Copies = [int16]$env:RDT_LABEL_COPIES
$document.DocumentName = 'RDT label'
$document.PrintController = New-Object Drawing.Printing.StandardPrintController
$document.OriginAtMargins = $false
$document.add_PrintPage({ param($s, $page)
    $page.Graphics.PageUnit = 'Millimeter'
    $page.Graphics.InterpolationMode = 'NearestNeighbor'
    $page.Graphics.DrawImage($picture, 0, 0, [single]$env:RDT_LABEL_WIDTH, [single]$env:RDT_LABEL_HEIGHT)
})
$document.Print()
$picture.Dispose()
} catch { [Console]::Error.WriteLine($_.Exception.GetBaseException().Message); exit 1 }
"#;

fn to_driver(run: &Run, printer: &Printer, picture: &Picture, copies: u32) -> Result<(), String> {
    let folder = tempfile::tempdir().map_err(|e| e.to_string())?;
    let file = folder.path().join("label.bmp");
    std::fs::write(&file, picture.bitmap(printer.dpi)).map_err(|e| e.to_string())?;
    let script: Vec<u8> = DRIVER.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mm = |dots: usize| format!("{:.2}", dots as f32 * 25.4 / printer.dpi as f32);
    let mut command = std::process::Command::new("powershell.exe");
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand"])
        .arg(rdt_agent::util::base64(&script))
        .env("RDT_LABEL_FILE", &file)
        .env("RDT_LABEL_QUEUE", printer.address.trim())
        .env("RDT_LABEL_COPIES", copies.to_string())
        .env("RDT_LABEL_WIDTH", mm(picture.width))
        .env("RDT_LABEL_HEIGHT", mm(picture.height));
    run.command(&mut command).map(drop)
}

/// Print a picture of the printer's resolution.
pub(super) fn print(run: &Run, printer: &Printer, picture: &Picture) -> Result<(), String> {
    let turned = printer.turn.then(|| picture.turned());
    let picture = turned.as_ref().unwrap_or(picture);
    if printer.queue && !cfg!(windows) {
        return Err("only a server on Windows has printer queues: enter the network address of the printer".into());
    }
    let bytes = match printer.language {
        Language::Driver => return to_driver(run, printer, picture, printer.copies),
        Language::Zpl => zpl(picture, printer.copies),
        Language::Brother => {
            let media = MEDIA
                .iter()
                .find(|m| m.id == printer.media)
                .ok_or("choose the label that is in the printer")?;
            brother(picture, media, printer.copies)?
        }
    };
    if printer.queue {
        #[cfg(windows)]
        return queue::raw(printer.address.trim(), &bytes);
    }
    to_network(printer, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zpl_carries_the_picture_as_it_is() {
        let mut picture = Picture::new(12, 2);
        picture.set(0, 0);
        picture.set(11, 1);
        let text = String::from_utf8(zpl(&picture, 3)).unwrap();
        assert_eq!(text, "^XA^PW12^LL2^LH0,0^FO0,0^GFA,4,4,2,80000010^FS^PQ3^XZ\n");
    }

    fn rows(job: &[u8]) -> Vec<&[u8]> {
        let start = job.windows(5).position(|w| w == [b'M', 0, b'g', 0, 90]).unwrap() + 2;
        job[start..].as_chunks::<93>().0.iter().map(|line| &line[3..]).collect()
    }

    #[test]
    fn brother_gets_mirrored_lines_for_the_whole_head() {
        let find = |id: &str| MEDIA.iter().find(|m| m.id == id).unwrap();
        for media in &MEDIA {
            assert!(media.print + media.right <= HEAD, "{}", media.id);
        }
        // A full 62 x 29 label: the dot at the top left is the last one that prints.
        let mut picture = Picture::new(696, 271);
        picture.set(0, 0);
        picture.set(695, 270);
        let job = brother(&picture, find("62x29"), 1).unwrap();
        assert!(job[..400].iter().all(|b| *b == 0) && job[400..402] == [0x1b, b'@']);
        let info = job.windows(3).position(|w| w == [0x1b, b'i', b'z']).unwrap();
        assert_eq!(
            job[info + 3..info + 13],
            [0x8e, 0x0b, 62, 29, 15, 1, 0, 0, 0, 0],
            "271 lines"
        );
        let lines = rows(&job);
        assert_eq!(lines.len(), 271);
        let dot = |line: &[u8]| {
            (0..HEAD)
                .filter(|d| line[d / 8] >> (7 - d % 8) & 1 != 0)
                .collect::<Vec<_>>()
        };
        assert_eq!((dot(lines[0]), dot(lines[270])), (vec![12 + 695], vec![12]));
        assert_eq!(job.last(), Some(&0x1a));

        // A wide label for a narrow roll is turned, and two copies are two pages.
        let wide = Picture::new(990, 300);
        let job = brother(&wide, find("29x90"), 2).unwrap();
        assert_eq!(job.iter().filter(|b| **b == 0x0c).count(), 1);
        assert_eq!(
            brother(&wide, find("29"), 1)
                .unwrap()
                .windows(4)
                .filter(|w| *w == [b'i', b'd', 35, 0])
                .count(),
            1
        );
        assert!(brother(&Picture::new(990, 600), find("29x90"), 1)
            .unwrap_err()
            .contains("larger"));
    }

    #[test]
    fn addresses_are_a_host_and_a_port() {
        assert_eq!(address("10.20.0.9"), Some(("10.20.0.9".into(), 9100)));
        assert_eq!(
            address(" label-1.example.com:6101 "),
            Some(("label-1.example.com".into(), 6101))
        );
        for bad in ["", "a b", "x:0", "x:y", "http://x", "x/y", "a:1:2"] {
            assert!(address(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_network_printer_gets_exactly_the_bytes() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let printer = Printer {
            address: listener.local_addr().unwrap().to_string(),
            ..Printer::default()
        };
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            listener.accept().unwrap().0.read_to_end(&mut bytes).unwrap();
            bytes
        });
        to_network(&printer, b"^XA^XZ").unwrap();
        assert_eq!(reader.join().unwrap(), b"^XA^XZ");
        let closed = Printer {
            address: "127.0.0.1:1".into(),
            ..Printer::default()
        };
        assert!(to_network(&closed, b"x").unwrap_err().contains("127.0.0.1:1"));
    }
}
