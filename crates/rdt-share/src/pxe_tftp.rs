//! Read-only TFTP server implementing RFC 1350, RFC 2347/2348/2349 options
//! (`blksize`, `tsize`, `timeout`), and RFC 7440 (`windowsize`) so signed
//! `bootmgfw.efi` streams `boot.wim` over UDP without dnsmasq's lock-step limit.
//! Also supports the optional WDS variable-window extension (`msftwindow`).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::pxe_tuning::{Transfer, Tuning, MEASURED};

const OP_RRQ: u16 = 1;
const OP_WRQ: u16 = 2;
const OP_DATA: u16 = 3;
const OP_ACK: u16 = 4;
const OP_ERROR: u16 = 5;
const OP_OACK: u16 = 6;

const ERR_NOT_DEFINED: u16 = 0;
const ERR_NOT_FOUND: u16 = 1;
const ERR_ACCESS_VIOLATION: u16 = 2;
const ERR_ILLEGAL_OP: u16 = 4;

/// Minimum negotiated block size (RFC 2348 minimum).
pub const MIN_BLKSIZE: u32 = 8;
/// Maximum negotiated block size (fits comfortably inside jumbo/reassembled UDP).
pub const MAX_BLKSIZE: u32 = 16384;
/// Default block size when the client sends no `blksize` option.
pub const DEFAULT_BLKSIZE: u32 = 512;
/// Maximum RFC 7440 window size accepted per transfer.
pub const MAX_WINDOWSIZE: u16 = 64;
const DEFAULT_VARIABLE_WINDOW: u16 = 4;
const DEFAULT_TIMEOUT_SECS: u64 = 3;
/// A PC may ask for up to 255 seconds. Sending again earlier does no harm, and a silent PC gives its place back
/// after seven times this.
const MAX_TIMEOUT_SECS: u64 = 5;
const MAX_RETRIES: u32 = 6;
/// Shortest wait for a window's ACK before it is sent again.
const MIN_RETRANSMIT: Duration = Duration::from_millis(200);
/// First and largest pause between blocks once a client drops packets.
const MIN_BLOCK_GAP: Duration = Duration::from_micros(20);
const MAX_BLOCK_GAP: Duration = Duration::from_micros(500);
/// Windows without loss before the pause between blocks shrinks.
const CLEAN_WINDOWS: u32 = 64;
/// Transfers at a time. Each has a thread and one block in memory.
const MAX_CONCURRENT: usize = 256;
/// Of one PC, which loads one file after the other but may ask again before it hears the first answer.
const MAX_PER_PC: usize = 8;

/// Parsed TFTP read request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rrq {
    pub filename: String,
    pub blksize: Option<u32>,
    pub tsize: bool,
    pub timeout: Option<u64>,
    pub windowsize: Option<u16>,
    pub variable_window: bool,
}

/// TFTP protocol error mapped to an RFC 1350 error packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TftpError {
    pub code: u16,
    pub message: String,
}

impl TftpError {
    fn new(code: u16, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Normalize a Windows/UEFI TFTP request path to a lowercase regular file under `root`.
/// Rejects NUL bytes, traversal segments, and symlink/reparse point components.
pub fn resolve_path(root: &Path, requested: &str) -> io::Result<PathBuf> {
    if requested.contains('\0') {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in TFTP path"));
    }
    let normalized = requested.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty TFTP path"));
    }
    let mut current = root.to_path_buf();
    for seg in trimmed.split('/') {
        // Names with a dot in front are the server's own.
        if seg.is_empty() || seg.starts_with('.') || seg.contains(':') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid TFTP path"));
        }
        let lower = seg.to_ascii_lowercase();
        let next = current.join(&lower);
        if !matches!(next.components().next_back(), Some(Component::Normal(_))) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid TFTP path"));
        }
        let meta = fs::symlink_metadata(&next)?;
        if crate::mutation::is_link(&meta) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "symlink in TFTP path"));
        }
        current = next;
    }
    let meta = fs::symlink_metadata(&current)?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "TFTP target is not a file"));
    }
    Ok(current)
}

fn open_resolved(root: &Path, requested: &str) -> io::Result<(File, u64)> {
    let path = resolve_path(root, requested)?;
    let leaf_meta = fs::symlink_metadata(&path)?;
    if crate::mutation::is_link(&leaf_meta) || !leaf_meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "unsafe TFTP path"));
    }
    let canon = fs::canonicalize(&path)?;
    if !canon.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "TFTP path escapes root",
        ));
    }
    let file = File::open(&path)?;
    let opened_meta = file.metadata()?;
    if !opened_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "TFTP target is not a file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != leaf_meta.dev() || opened_meta.ino() != leaf_meta.ino() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "TFTP target changed during open",
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let after_meta = fs::symlink_metadata(&path)?;
        if crate::mutation::is_link(&after_meta) || !fs::canonicalize(&path)?.starts_with(root) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "TFTP target changed during open",
            ));
        }
    }
    Ok((file, opened_meta.len()))
}

/// Parse an incoming TFTP RRQ packet (rejecting WRQ and non-octet transfers).
pub fn parse_rrq(pkt: &[u8]) -> Result<Rrq, TftpError> {
    if pkt.len() < 4 {
        return Err(TftpError::new(ERR_ILLEGAL_OP, "short TFTP request"));
    }
    let op = u16::from_be_bytes([pkt[0], pkt[1]]);
    match op {
        OP_RRQ => {}
        OP_WRQ => return Err(TftpError::new(ERR_ACCESS_VIOLATION, "read-only TFTP server")),
        _ => return Err(TftpError::new(ERR_ILLEGAL_OP, "unsupported TFTP opcode")),
    }
    let mut fields = pkt[2..].split(|&b| b == 0);
    let filename = std::str::from_utf8(fields.next().unwrap_or(&[]))
        .map_err(|_| TftpError::new(ERR_ILLEGAL_OP, "invalid filename"))?
        .to_string();
    let mode = std::str::from_utf8(fields.next().unwrap_or(&[]))
        .map_err(|_| TftpError::new(ERR_ILLEGAL_OP, "invalid mode"))?;
    if !mode.eq_ignore_ascii_case("octet") {
        return Err(TftpError::new(ERR_ILLEGAL_OP, "only octet mode is supported"));
    }
    let mut rrq = Rrq {
        filename,
        blksize: None,
        tsize: false,
        timeout: None,
        windowsize: None,
        variable_window: false,
    };
    while let (Some(k), Some(v)) = (fields.next(), fields.next()) {
        if k.is_empty() {
            break;
        }
        let Ok(key) = std::str::from_utf8(k) else { continue };
        let Ok(val) = std::str::from_utf8(v) else { continue };
        if key.eq_ignore_ascii_case("blksize") {
            if let Ok(n) = val.parse::<u32>() {
                if n >= MIN_BLKSIZE {
                    rrq.blksize = Some(n.min(MAX_BLKSIZE));
                }
            }
        } else if key.eq_ignore_ascii_case("tsize") {
            rrq.tsize = true;
        } else if key.eq_ignore_ascii_case("timeout") {
            if let Ok(n) = val.parse::<u64>() {
                rrq.timeout = Some(n.clamp(1, 255));
            }
        } else if key.eq_ignore_ascii_case("windowsize") {
            if let Ok(n) = val.parse::<u16>() {
                rrq.windowsize = Some(n.clamp(1, MAX_WINDOWSIZE));
            }
        } else if key.eq_ignore_ascii_case("msftwindow") && val == "31416" {
            rrq.variable_window = true;
        }
    }
    Ok(rrq)
}

fn encode_error(code: u16, msg: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + msg.len());
    out.extend_from_slice(&OP_ERROR.to_be_bytes());
    out.extend_from_slice(&code.to_be_bytes());
    out.extend_from_slice(msg.as_bytes());
    out.push(0);
    out
}

fn encode_oack(rrq: &Rrq, file_len: u64) -> Option<Vec<u8>> {
    if rrq.blksize.is_none() && !rrq.tsize && rrq.timeout.is_none() && rrq.windowsize.is_none() && !rrq.variable_window
    {
        return None;
    }
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&OP_OACK.to_be_bytes());
    if let Some(bs) = rrq.blksize {
        out.extend_from_slice(b"blksize\0");
        out.extend_from_slice(bs.to_string().as_bytes());
        out.push(0);
    }
    if rrq.tsize {
        out.extend_from_slice(b"tsize\0");
        out.extend_from_slice(file_len.to_string().as_bytes());
        out.push(0);
    }
    if let Some(to) = rrq.timeout {
        out.extend_from_slice(b"timeout\0");
        out.extend_from_slice(to.to_string().as_bytes());
        out.push(0);
    }
    if let Some(ws) = rrq.windowsize {
        out.extend_from_slice(b"windowsize\0");
        out.extend_from_slice(ws.to_string().as_bytes());
        out.push(0);
    }
    if rrq.variable_window {
        out.extend_from_slice(b"msftwindow\x0027182\0");
    }
    Some(out)
}

fn send_error_once(bind_ip: IpAddr, peer: SocketAddr, code: u16, msg: &str) {
    if let Ok(sock) = UdpSocket::bind(SocketAddr::new(bind_ip, 0)) {
        let _ = sock.send_to(&encode_error(code, msg), peer);
    }
}

/// Transfers of this process, whatever server they belong to.
static TRANSFERS: AtomicUsize = AtomicUsize::new(0);

/// How many files are on their way to a PC right now.
pub fn transfers() -> usize {
    TRANSFERS.load(Ordering::Acquire)
}

type Places = Arc<Mutex<HashMap<IpAddr, usize>>>;

/// A place among the transfers of a server, given back at the end.
struct Place(Places, IpAddr);

impl Place {
    fn take(places: &Places, pc: IpAddr) -> Option<Self> {
        let mut taken = places.lock().unwrap_or_else(|e| e.into_inner());
        let own = taken.get(&pc).copied().unwrap_or(0);
        if own >= MAX_PER_PC || taken.values().sum::<usize>() >= MAX_CONCURRENT {
            return None;
        }
        taken.insert(pc, own + 1);
        TRANSFERS.fetch_add(1, Ordering::AcqRel);
        Some(Place(Arc::clone(places), pc))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut taken = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match taken.get_mut(&self.1) {
            Some(own) if *own > 1 => *own -= 1,
            _ => drop(taken.remove(&self.1)),
        }
        TRANSFERS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Bind UDP `bind` and serve files under `root` (read-only) until `stop` becomes true.
pub fn serve(root: &Path, bind: SocketAddr, stop: Arc<AtomicBool>) -> io::Result<()> {
    let sock = UdpSocket::bind(bind)?;
    serve_socket(root, sock, stop)
}

/// Serve files under `root` (read-only) on an already-bound UDP socket until `stop` becomes true.
pub fn serve_socket(root: &Path, sock: UdpSocket, stop: Arc<AtomicBool>) -> io::Result<()> {
    let root = Arc::new(fs::canonicalize(root)?);
    if let Err(error) = crate::boot_publish::recover(&root) {
        eprintln!("rdt: a publication that was cut off could not be made good: {error}");
    }
    let bind_ip = sock.local_addr()?.ip();
    sock.set_read_timeout(Some(Duration::from_millis(250)))?;
    let places = Places::default();
    let tuning = Arc::new(Tuning::new(&root));
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        tuning.look(Instant::now());
        let (n, peer) = match sock.recv_from(&mut buf) {
            Ok(v) => v,
            Err(e) if crate::pxe::passing(&e) => continue,
            Err(e) => return Err(e),
        };
        let Some(place) = Place::take(&places, peer.ip()) else {
            send_error_once(bind_ip, peer, ERR_NOT_DEFINED, "server busy");
            continue;
        };
        let pkt = buf[..n].to_vec();
        let root = Arc::clone(&root);
        let stop = Arc::clone(&stop);
        let tuning = Arc::clone(&tuning);
        let started = thread::Builder::new().spawn(move || {
            let _place = place;
            handle_request(&root, bind_ip, peer, &pkt, &stop, &tuning);
        });
        // The PC asks again.
        if let Err(error) = started {
            eprintln!("rdt: tftp {peer}: {error}");
        }
    }
    Ok(())
}

/// Transfer pacing. Firmware network stacks have small receive rings: a window
/// sent at line rate can overflow them. Start unpaced, spread the blocks of a
/// window out after a loss, and speed up again while the transfer stays clean.
#[derive(Default)]
struct Pacer {
    gap: Duration,
    clean: u32,
    rtt: Option<Duration>,
}

impl Pacer {
    fn lost(&mut self) {
        self.gap = (self.gap * 2).clamp(MIN_BLOCK_GAP, MAX_BLOCK_GAP);
        self.clean = 0;
    }

    fn acked(&mut self, rtt: Duration) {
        self.rtt = Some(self.rtt.map_or(rtt, |old| (old * 7 + rtt) / 8));
        self.clean += 1;
        if self.clean >= CLEAN_WINDOWS {
            self.clean = 0;
            self.gap = self.gap * 3 / 4;
            if self.gap < MIN_BLOCK_GAP {
                self.gap = Duration::ZERO;
            }
        }
    }

    /// Wait before sending a window again: several round trips, doubled per
    /// retry, never longer than the negotiated timeout.
    fn retransmit_after(&self, timeout: Duration, retries: u32) -> Duration {
        let Some(rtt) = self.rtt else { return timeout };
        let wait = (rtt * 8).max(MIN_RETRANSMIT) * (1 << retries.min(6));
        wait.min(timeout)
    }

    /// Lets other transfers run meanwhile, so that they do not wait for a processor.
    ///
    /// shortcut: this keeps a processor busy when nothing else wants it. A sleep of 20 to 500 µs takes 550 to 850 µs on
    /// Windows, and 15 ms before Windows Server 2019: at 16 blocks of 4 KB that is 5 or 0.3 MB/s instead of 8 at the
    /// longest pause. Sleep when all systems have fine timers.
    fn pause(&self) {
        let started = Instant::now();
        while started.elapsed() < self.gap {
            thread::yield_now();
        }
    }
}

/// Discard ACKs that arrived before a window is sent: they repeat an older
/// window. Returns false when the client aborted the transfer.
fn drain_stale_acks(sock: &UdpSocket) -> bool {
    let mut pkt = [0u8; 512];
    let mut open = true;
    if sock.set_nonblocking(true).is_ok() {
        while let Ok(n) = sock.recv(&mut pkt) {
            if n >= 4 && u16::from_be_bytes([pkt[0], pkt[1]]) == OP_ERROR {
                open = false;
                break;
            }
        }
    }
    sock.set_nonblocking(false).is_ok() && open
}

fn match_window_block(ack_u16: u16, base_block: u64, win_end: u64) -> Option<u64> {
    (base_block..=win_end).find(|&b| (b & 0xFFFF) as u16 == ack_u16)
}

/// The byte after the block number is the next window, only after negotiation.
fn ack_window(packet: &[u8], variable_window: bool, current: u16) -> u16 {
    match packet {
        [_, _, _, _, next] if variable_window && *next != 0 => u16::from(*next),
        _ => current,
    }
}

fn wait_oack_ack(
    sock: &UdpSocket,
    oack: &[u8],
    timeout: Duration,
    stop: &AtomicBool,
    variable_window: bool,
    initial_window: u16,
) -> Option<u16> {
    let mut pkt = [0u8; 512];
    for _ in 0..=MAX_RETRIES {
        if stop.load(Ordering::Relaxed) || sock.send(oack).is_err() {
            return None;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = sock.set_read_timeout(Some(remaining));
            match sock.recv(&mut pkt) {
                Ok(n) if n >= 4 => {
                    let op = u16::from_be_bytes([pkt[0], pkt[1]]);
                    if op == OP_ERROR {
                        return None;
                    }
                    if op == OP_ACK && u16::from_be_bytes([pkt[2], pkt[3]]) == 0 {
                        return Some(ack_window(&pkt[..n], variable_window, initial_window));
                    }
                }
                Ok(_) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
    }
    None
}

/// What is sent: a file, or the boot settings made for one PC.
trait Content: Read + Seek {}
impl<T: Read + Seek> Content for T {}

/// Open what the PC asks for, with its name in the root, and note that it asked.
fn open_for(
    root: &Path,
    requested: &str,
    peer: IpAddr,
    tuning: &Tuning,
) -> io::Result<(Box<dyn Content>, u64, String)> {
    let (mut file, length) = open_resolved(root, requested)?;
    let name = requested
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase();
    tuning.asked(peer, &name);
    if name == "boot/bcd" && length < MEASURED {
        let mut original = Vec::new();
        file.read_to_end(&mut original)?;
        match tuning.boot_settings(peer, &original) {
            Ok(Some(own)) => {
                let length = own.len() as u64;
                return Ok((Box::new(io::Cursor::new(own)), length, name));
            }
            Ok(None) => {}
            Err(error) => eprintln!("rdt: tftp {peer}: its block and window size do not fit into the BCD: {error}"),
        }
        file.seek(SeekFrom::Start(0))?;
    }
    Ok((Box::new(file), length, name))
}

/// How long to wait for a PC before a packet is sent again.
fn wait_for(rrq: &Rrq) -> Duration {
    Duration::from_secs(rrq.timeout.unwrap_or(DEFAULT_TIMEOUT_SECS).min(MAX_TIMEOUT_SECS))
}

fn handle_request(root: &Path, bind_ip: IpAddr, peer: SocketAddr, req: &[u8], stop: &AtomicBool, tuning: &Tuning) {
    let Ok(sock) = UdpSocket::bind(SocketAddr::new(bind_ip, 0)) else {
        return;
    };
    if sock.connect(peer).is_err() {
        return;
    }
    let mut rrq = match parse_rrq(req) {
        Ok(r) => r,
        Err(e) => {
            let _ = sock.send(&encode_error(e.code, &e.message));
            return;
        }
    };
    let (mut file, file_len, name) = match open_for(root, &rrq.filename, peer.ip(), tuning) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let _ = sock.send(&encode_error(ERR_NOT_FOUND, "file not found"));
            return;
        }
        Err(_) => {
            let _ = sock.send(&encode_error(ERR_ACCESS_VIOLATION, "access violation"));
            return;
        }
    };
    // A server may answer with less than the PC asked for, never with more.
    if let Some(most) = tuning.sizes(peer.ip()) {
        rrq.blksize = rrq.blksize.map(|asked| asked.min(most.block));
        rrq.windowsize = rrq.windowsize.map(|asked| asked.min(most.window));
        // The extension lets the receiver choose subsequent windows. An explicit
        // limit can only be enforced by keeping the transfer in fixed-window mode.
        rrq.variable_window = false;
    }
    let blksize = rrq.blksize.unwrap_or(DEFAULT_BLKSIZE);
    let initial_window = rrq.windowsize.unwrap_or(if rrq.variable_window {
        DEFAULT_VARIABLE_WINDOW
    } else {
        1
    });
    let mut windowsize = initial_window;
    let windowed = rrq.variable_window || initial_window > 1;
    let timeout = wait_for(&rrq);

    if let Some(oack) = encode_oack(&rrq, file_len) {
        let Some(window) = wait_oack_ack(&sock, &oack, timeout, stop, rrq.variable_window, initial_window) else {
            return;
        };
        windowsize = window;
    }
    let first_window = windowsize;
    let mode = if rrq.variable_window { "variable" } else { "fixed" };
    if file_len >= 1024 * 1024 {
        eprintln!(
            "rdt: tftp sending {} ({file_len} B, blksize={blksize}, windowsize={windowsize}, window-mode={mode}) to {peer}",
            rrq.filename
        );
    }
    let started = Instant::now();
    let total_blocks = (file_len / u64::from(blksize)) + 1;
    let mut base_block = 1u64;
    let mut retries = 0u32;
    let mut file_pos = 0u64;
    let mut data_pkt = vec![0u8; 4 + blksize as usize];
    data_pkt[0..2].copy_from_slice(&OP_DATA.to_be_bytes());
    let mut ack_buf = [0u8; 512];
    let mut pacer = Pacer::default();
    let mut resent = 0u64;
    let mut fast_resend = false;
    let mut progress = Instant::now();

    while base_block <= total_blocks && !stop.load(Ordering::Relaxed) {
        let win_end = (base_block + u64::from(windowsize) - 1).min(total_blocks);
        if windowed && !drain_stale_acks(&sock) {
            return;
        }
        for block in base_block..=win_end {
            let target_off = (block - 1) * u64::from(blksize);
            if file_pos != target_off && file.seek(SeekFrom::Start(target_off)).is_err() {
                let _ = sock.send(&encode_error(ERR_NOT_DEFINED, "read error"));
                return;
            }
            let want = (file_len.saturating_sub(target_off)).min(u64::from(blksize)) as usize;
            if want > 0 && file.read_exact(&mut data_pkt[4..4 + want]).is_err() {
                let _ = sock.send(&encode_error(ERR_NOT_DEFINED, "read error"));
                return;
            }
            file_pos = target_off + want as u64;
            data_pkt[2..4].copy_from_slice(&((block & 0xFFFF) as u16).to_be_bytes());
            if sock.send(&data_pkt[..4 + want]).is_err() {
                return;
            }
            if block < win_end {
                pacer.pause();
            }
        }
        let sent_at = Instant::now();

        let prev_u16 = ((base_block - 1) & 0xFFFF) as u16;
        let wait = if windowed {
            pacer.retransmit_after(timeout, retries)
        } else {
            timeout
        };
        let deadline = sent_at + wait;
        let mut furthest: Option<u64> = None;
        let mut got_error = false;
        let mut timed_out = false;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                timed_out = true;
                break;
            }
            let _ = sock.set_read_timeout(Some(remaining));
            let n = match sock.recv(&mut ack_buf) {
                Ok(n) => n,
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    timed_out = true;
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return,
            };
            if n < 4 {
                continue;
            }
            let op = u16::from_be_bytes([ack_buf[0], ack_buf[1]]);
            if op == OP_ERROR {
                got_error = true;
                break;
            }
            if op != OP_ACK {
                continue;
            }
            let ack_u16 = u16::from_be_bytes([ack_buf[2], ack_buf[3]]);
            if let Some(matched) = match_window_block(ack_u16, base_block, win_end) {
                furthest = Some(matched);
                let mut next_window = ack_window(&ack_buf[..n], rrq.variable_window, windowsize);
                if matched == win_end {
                    windowsize = next_window;
                    break;
                }
                // Drain any already-queued ACKs without waiting out the full timeout.
                let _ = sock.set_nonblocking(true);
                while let Ok(m) = sock.recv(&mut ack_buf) {
                    if m >= 4 && u16::from_be_bytes([ack_buf[0], ack_buf[1]]) == OP_ACK {
                        let extra = u16::from_be_bytes([ack_buf[2], ack_buf[3]]);
                        if let Some(k) = match_window_block(extra, base_block, win_end) {
                            if furthest.is_some_and(|block| k >= block) {
                                furthest = Some(k);
                                next_window = ack_window(&ack_buf[..m], rrq.variable_window, next_window);
                            }
                        }
                    } else if m >= 4 && u16::from_be_bytes([ack_buf[0], ack_buf[1]]) == OP_ERROR {
                        got_error = true;
                        break;
                    }
                }
                let _ = sock.set_nonblocking(false);
                windowsize = next_window;
                break;
            } else if windowed && ack_u16 == prev_u16 && !fast_resend {
                // The client missed the first block and asks for the window
                // again (RFC 7440). Answer once per window, so that duplicate
                // ACKs cannot multiply the traffic.
                fast_resend = true;
                windowsize = ack_window(&ack_buf[..n], rrq.variable_window, windowsize);
                break;
            }
        }

        if got_error {
            return;
        }
        if let Some(k) = furthest {
            if k == win_end && retries == 0 && !fast_resend {
                pacer.acked(sent_at.elapsed());
            } else if k < win_end {
                pacer.lost();
                resent += win_end - k;
            }
            base_block = k + 1;
            retries = 0;
            fast_resend = false;
            progress = Instant::now();
        } else {
            pacer.lost();
            resent += win_end - base_block + 1;
            if timed_out {
                retries += 1;
                if progress.elapsed() >= timeout * (MAX_RETRIES + 1) {
                    return;
                }
            }
        }
    }
    if base_block <= total_blocks {
        return;
    }
    let transfer = Transfer {
        file: name,
        bytes: file_len,
        block: blksize,
        window: first_window,
        seconds: started.elapsed().as_secs_f64(),
        resent,
        ..Transfer::default()
    };
    if file_len >= MEASURED {
        let secs = started.elapsed().as_secs_f64().max(0.001);
        let mb_s = (file_len as f64 / (1024.0 * 1024.0)) / secs;
        eprintln!(
            "rdt: tftp sent {} ({file_len} B, blksize={blksize}, windowsize={windowsize}, window-mode={mode}) to {peer} in {secs:.2}s ({mb_s:.1} MB/s, {resent} blocks resent)",
            rrq.filename
        );
    }
    tuning.done(peer.ip(), transfer);
}

#[cfg(test)]
mod tests;
