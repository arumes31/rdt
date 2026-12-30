//! A small HTTPS/1.1 server and client for the traffic between master, agent and PC.
//!
//! One thread serves one connection: a master has a handful of agents, an agent a handful of PCs.
//! Requests need a `Content-Length`. Files are answered with `Range` support, so that a cut
//! download goes on where it stopped.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, ServerConfig, ServerConnection, StreamOwned};

const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 48;
const MAX_CONNECTIONS: usize = 256;
/// One site has a handful of connections. Several can share an address behind a VPN.
const MAX_PER_ADDRESS: usize = 48;
/// A request must be complete up to its body in this time.
const HEAD: Duration = Duration::from_secs(20);
/// Larger bodies are read only from callers that may send them.
const FREE_BODY: usize = 64 * 1024;
/// A connection without a request for this long is closed.
const IDLE: Duration = Duration::from_secs(75);
const CONNECT: Duration = Duration::from_secs(15);
const TRANSFER: Duration = Duration::from_secs(60);
const PIECE: usize = 256 * 1024;

pub struct Request {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub query: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub peer: IpAddr,
}

impl Request {
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, Response> {
        serde_json::from_slice(&self.body).map_err(|error| Response::error(400, &error.to_string()))
    }

    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    pub fn bearer(&self) -> &str {
        self.header("authorization").strip_prefix("Bearer ").unwrap_or("")
    }

    /// First byte of a `Range: bytes=N-` request.
    pub fn range_start(&self) -> Option<u64> {
        self.header("range")
            .strip_prefix("bytes=")?
            .strip_suffix('-')?
            .parse()
            .ok()
    }
}

pub enum Body {
    Bytes(Vec<u8>),
    /// An open file, the first byte to send and the whole size.
    File(File, u64, u64),
}

pub struct Response {
    pub status: u16,
    pub kind: &'static str,
    pub body: Body,
}

impl Response {
    pub fn json<T: serde::Serialize>(status: u16, value: &T) -> Self {
        Response {
            status,
            kind: "application/json",
            body: Body::Bytes(serde_json::to_vec(value).unwrap_or_default()),
        }
    }

    pub fn error(status: u16, message: &str) -> Self {
        Self::json(status, &serde_json::json!({ "error": message }))
    }

    pub fn empty(status: u16) -> Self {
        Response {
            status,
            kind: "application/json",
            body: Body::Bytes(Vec::new()),
        }
    }
}

pub type Handler = dyn Fn(Request) -> Response + Send + Sync;

pub type Admit = dyn Fn(&Request) -> bool + Send + Sync;

pub struct Limits {
    /// Larger request bodies are refused before they are read.
    pub body: usize,
    /// Asked with the head of the request before a large body is read.
    pub admit: Box<Admit>,
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "Error",
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()))
            .flatten();
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode(text: &str) -> String {
    use std::fmt::Write;
    text.bytes().fold(String::new(), |mut out, b| {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        out
    })
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Bytes up to and including the empty line, and what was read beyond it.
fn read_head(stream: &mut impl Read, mut buffer: Vec<u8>) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut piece = [0u8; 4096];
    // From the first byte on: a connection may idle, but not dawdle.
    let mut began = (!buffer.is_empty()).then(std::time::Instant::now);
    loop {
        if began.is_some_and(|t| t.elapsed() > HEAD) {
            return Err(bad("the header takes too long"));
        }
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            return Ok(Some((buffer, rest)));
        }
        if buffer.len() > MAX_HEAD {
            return Err(bad("the header is too long"));
        }
        let n = match stream.read(&mut piece) {
            Ok(n) => n,
            // A peer that just drops the connection between two requests is no error.
            Err(e) if buffer.is_empty() && e.kind() == io::ErrorKind::UnexpectedEof => 0,
            Err(e) => return Err(e),
        };
        if n == 0 {
            return if buffer.is_empty() {
                Ok(None)
            } else {
                Err(bad("the header ends early"))
            };
        }
        began.get_or_insert_with(std::time::Instant::now);
        buffer.extend_from_slice(&piece[..n]);
    }
}

fn header_map(headers: &[httparse::Header<'_>]) -> io::Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for header in headers {
        let name = header.name.to_ascii_lowercase();
        let value = String::from_utf8_lossy(header.value).trim().to_string();
        // Two lengths would let two readers disagree on where the request ends.
        if map.insert(name.clone(), value).is_some() && name == "content-length" {
            return Err(bad("two lengths"));
        }
    }
    Ok(map)
}

enum Parsed {
    Request(Box<Request>, Vec<u8>),
    Refused(Response),
    Closed,
}

fn read_request(stream: &mut (impl Read + Write), left: Vec<u8>, peer: IpAddr, limits: &Limits) -> io::Result<Parsed> {
    let Some((head, mut rest)) = read_head(stream, left)? else {
        return Ok(Parsed::Closed);
    };
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(&head) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Ok(Parsed::Refused(Response::error(400, "not a valid request"))),
    }
    let target = parsed.path.unwrap_or("/").to_string();
    let method = parsed.method.unwrap_or_default().to_string();
    let headers = header_map(parsed.headers)?;
    if headers.contains_key("transfer-encoding") {
        return Ok(Parsed::Refused(Response::error(411, "send a Content-Length")));
    }
    let length = match headers.get("content-length").map(|v| v.parse::<usize>()) {
        None => 0,
        Some(Ok(n)) => n,
        Some(Err(_)) => return Ok(Parsed::Refused(Response::error(400, "not a valid length"))),
    };
    if length > limits.body {
        return Ok(Parsed::Refused(Response::error(413, "the request is too large")));
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let query = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect();
    let mut request = Request {
        method,
        path: percent_decode(path),
        query,
        headers,
        body: Vec::new(),
        peer,
    };
    if length > FREE_BODY && !(limits.admit)(&request) {
        return Ok(Parsed::Refused(Response::error(401, "wrong key")));
    }
    if request
        .headers
        .get("expect")
        .is_some_and(|v| v.eq_ignore_ascii_case("100-continue"))
    {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        stream.flush()?;
    }
    let mut body = Vec::with_capacity(length.min(PIECE));
    let take = rest.len().min(length);
    body.extend(rest.drain(..take));
    stream.take((length - take) as u64).read_to_end(&mut body)?;
    if body.len() != length {
        return Err(bad("the body ends early"));
    }
    request.body = body;
    Ok(Parsed::Request(Box::new(request), rest))
}

fn write_response(stream: &mut impl Write, response: Response, close: bool, head_only: bool) -> io::Result<()> {
    let mut out = BufWriter::with_capacity(PIECE, stream);
    let (length, range) = match &response.body {
        Body::Bytes(bytes) => (bytes.len() as u64, None),
        Body::File(_, start, size) => (size - start, (*start > 0).then_some((*start, *size))),
    };
    let status = if range.is_some() { 206 } else { response.status };
    write!(
        out,
        "HTTP/1.1 {status} {}\r\nContent-Type: {}\r\nContent-Length: {length}\r\nCache-Control: no-store\r\n",
        reason(status),
        response.kind
    )?;
    if let Some((start, size)) = range {
        write!(out, "Content-Range: bytes {start}-{}/{size}\r\n", size - 1)?;
    }
    write!(
        out,
        "Connection: {}\r\n\r\n",
        if close { "close" } else { "keep-alive" }
    )?;
    if !head_only {
        match response.body {
            Body::Bytes(bytes) => out.write_all(&bytes)?,
            Body::File(mut file, start, _) => {
                file.seek(SeekFrom::Start(start))?;
                // Exactly the announced length, also when the file changes meanwhile.
                let sent = io::copy(&mut file.take(length), &mut out)?;
                if sent != length {
                    return Err(bad("the file became shorter"));
                }
            }
        }
    }
    out.flush()
}

fn serve_connection(
    mut tcp: TcpStream,
    config: Option<Arc<ServerConfig>>,
    handler: &Handler,
    limits: &Limits,
    stop: &AtomicBool,
) {
    let Ok(peer) = tcp.peer_addr() else { return };
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(CONNECT));
    let _ = tcp.set_write_timeout(Some(TRANSFER));
    let Some(config) = config else {
        // A boot download is a single, read-only request. The API always uses TLS.
        if let Ok(Parsed::Request(request, _)) = read_request(&mut tcp, Vec::new(), peer.ip(), limits) {
            let head = request.method == "HEAD";
            let _ = write_response(&mut tcp, handler(*request), true, head);
        }
        return;
    };
    let Ok(mut connection) = ServerConnection::new(config) else {
        return;
    };
    // The handshake has less patience than a connection between two requests.
    if connection.complete_io(&mut tcp).is_err() {
        return;
    }
    let _ = tcp.set_read_timeout(Some(IDLE));
    let mut stream = StreamOwned::new(connection, tcp);
    let mut left = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let (request, rest) = match read_request(&mut stream, std::mem::take(&mut left), peer.ip(), limits) {
            Ok(Parsed::Request(request, rest)) => (request, rest),
            Ok(Parsed::Refused(response)) => {
                let _ = write_response(&mut stream, response, true, false);
                break;
            }
            Ok(Parsed::Closed) | Err(_) => break,
        };
        left = rest;
        let close = request.header("connection").eq_ignore_ascii_case("close");
        let head_only = request.method == "HEAD";
        let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(*request)))
            .unwrap_or_else(|_| Response::error(500, "internal error"));
        if write_response(&mut stream, response, close, head_only).is_err() || close {
            break;
        }
    }
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

/// Serve until `stop` is set. Blocks the calling thread.
pub fn serve(
    listener: TcpListener,
    config: Arc<ServerConfig>,
    handler: Arc<Handler>,
    limits: Limits,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    listen(listener, Some(config), handler, limits, stop)
}

pub(crate) static BOOT_CONNECTIONS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn serve_boot(listener: TcpListener, handler: Arc<Handler>, stop: Arc<AtomicBool>) -> io::Result<()> {
    let limits = Limits {
        body: 0,
        admit: Box::new(|_| false),
    };
    listen(listener, None, handler, limits, stop)
}

fn listen(
    listener: TcpListener,
    config: Option<Arc<ServerConfig>>,
    handler: Arc<Handler>,
    limits: Limits,
    stop: Arc<AtomicBool>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let active: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
    let limits = Arc::new(limits);
    while !stop.load(Ordering::Relaxed) {
        let (tcp, peer) = match listener.accept() {
            Ok((tcp, peer)) => (tcp, peer.ip()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            // A client that gave up while it waited is no reason to stop.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset
                ) =>
            {
                continue
            }
            // Too many open files, or a fault of the network: that passes. An ended listener would not.
            Err(e) => {
                eprintln!("rdt: cannot take a connection: {e}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        {
            let mut open = active.lock().unwrap_or_else(PoisonError::into_inner);
            let own = open.get(&peer).copied().unwrap_or(0);
            let full = own >= MAX_PER_ADDRESS || open.values().sum::<usize>() >= MAX_CONNECTIONS;
            if full || tcp.set_nonblocking(false).is_err() {
                continue;
            }
            open.insert(peer, own + 1);
        }
        let (config, handler, limits) = (config.clone(), handler.clone(), limits.clone());
        let (done, stopping) = (active.clone(), stop.clone());
        let boot = config.is_none();
        if boot {
            BOOT_CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        }
        std::thread::spawn(move || {
            serve_connection(tcp, config, handler.as_ref(), &limits, &stopping);
            if boot {
                BOOT_CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
            }
            let mut open = done.lock().unwrap_or_else(PoisonError::into_inner);
            match open.get_mut(&peer) {
                Some(count) if *count > 1 => *count -= 1,
                _ => {
                    open.remove(&peer);
                }
            }
        });
    }
    Ok(())
}

/// Where a client connects to, and which certificate it expects there.
#[derive(Clone)]
pub struct Endpoint {
    /// `host:port`.
    pub address: String,
    pub config: Arc<ClientConfig>,
    pub headers: Vec<(String, String)>,
}

/// One connection, used for request after request.
pub struct Connection {
    stream: StreamOwned<ClientConnection, TcpStream>,
    endpoint: Endpoint,
    /// Bytes of the running answer that were not read yet. Any left over spoil the connection.
    open: u64,
    buffered: Vec<u8>,
}

pub struct Answer {
    pub status: u16,
    pub length: u64,
}

impl Connection {
    pub fn open(endpoint: &Endpoint) -> io::Result<Self> {
        let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{} has no address", endpoint.address));
        let addresses: Vec<SocketAddr> = endpoint.address.to_socket_addrs()?.collect();
        for address in addresses {
            match TcpStream::connect_timeout(&address, CONNECT) {
                Ok(tcp) => {
                    tcp.set_nodelay(true)?;
                    tcp.set_read_timeout(Some(TRANSFER))?;
                    tcp.set_write_timeout(Some(TRANSFER))?;
                    // The fingerprint decides, not the name.
                    let name = ServerName::try_from("rdt-agent").map_err(io::Error::other)?;
                    let connection = ClientConnection::new(endpoint.config.clone(), name).map_err(io::Error::other)?;
                    return Ok(Connection {
                        stream: StreamOwned::new(connection, tcp),
                        endpoint: endpoint.clone(),
                        open: 0,
                        buffered: Vec::new(),
                    });
                }
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// Send a request and read the head of its answer. Read the body with [`Connection::read_piece`].
    pub fn send(&mut self, method: &str, target: &str, headers: &[(&str, String)], body: &[u8]) -> io::Result<Answer> {
        if self.open > 0 {
            return Err(bad("the last answer was not read"));
        }
        let mut head = format!(
            "{method} {target} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\n",
            self.endpoint.address,
            body.len()
        );
        if !body.is_empty() {
            head.push_str("Content-Type: application/json\r\n");
        }
        let own = self.endpoint.headers.iter().map(|(k, v)| (k.as_str(), v));
        for (name, value) in own.chain(headers.iter().map(|(k, v)| (*k, v))) {
            if value.contains(['\r', '\n']) {
                return Err(bad("a header value has a line break"));
            }
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        self.stream.write_all(head.as_bytes())?;
        self.stream.write_all(body)?;
        self.stream.flush()?;
        let (head, rest) = read_head(&mut self.stream, std::mem::take(&mut self.buffered))?
            .ok_or_else(|| io::Error::new(io::ErrorKind::ConnectionAborted, "the server closed the connection"))?;
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut parsed = httparse::Response::new(&mut headers);
        if !matches!(parsed.parse(&head), Ok(httparse::Status::Complete(_))) {
            return Err(bad("not a valid answer"));
        }
        let status = parsed.code.unwrap_or(0);
        let length = header_map(parsed.headers)?
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| bad("the answer has no length"))?;
        self.open = length;
        self.buffered = rest;
        Ok(Answer { status, length })
    }

    /// The next piece of the answer, empty at its end.
    pub fn read_piece(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.open == 0 {
            return Ok(0);
        }
        let want = usize::try_from(self.open).unwrap_or(usize::MAX).min(buffer.len());
        let n = if self.buffered.is_empty() {
            self.stream.read(&mut buffer[..want])?
        } else {
            let n = want.min(self.buffered.len());
            buffer[..n].copy_from_slice(&self.buffered[..n]);
            self.buffered.drain(..n);
            n
        };
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the connection was cut"));
        }
        self.open -= n as u64;
        Ok(n)
    }

    pub fn read_all(&mut self, max: u64) -> io::Result<Vec<u8>> {
        if self.open > max {
            return Err(bad("the answer is too large"));
        }
        let mut out = Vec::new();
        let mut piece = vec![0u8; 64 * 1024];
        loop {
            match self.read_piece(&mut piece)? {
                0 => return Ok(out),
                n => out.extend_from_slice(&piece[..n]),
            }
        }
    }
}

/// The master or agent answered, but refused.
#[derive(Debug)]
pub struct Refused {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (HTTP {})", self.message, self.status)
    }
}

impl std::error::Error for Refused {}

/// The status of an error made by [`call`], if the other side answered at all.
pub fn refused(error: &io::Error) -> Option<u16> {
    error.get_ref()?.downcast_ref::<Refused>().map(|r| r.status)
}

/// One JSON request on its own connection.
pub fn call<I: serde::Serialize, O: serde::de::DeserializeOwned>(
    endpoint: &Endpoint,
    method: &str,
    target: &str,
    input: Option<&I>,
) -> io::Result<O> {
    let body = input
        .map(serde_json::to_vec)
        .transpose()
        .map_err(io::Error::other)?
        .unwrap_or_default();
    let mut connection = Connection::open(endpoint)?;
    let answer = connection.send(method, target, &[("Connection", "close".into())], &body)?;
    let bytes = connection.read_all(64 * 1024 * 1024)?;
    if !(200..300).contains(&answer.status) {
        let message = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| reason(answer.status).to_string());
        return Err(io::Error::other(Refused {
            status: answer.status,
            message,
        }));
    }
    let bytes = if bytes.is_empty() { b"null".to_vec() } else { bytes };
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert::{client_config, Identity};

    struct Server {
        address: String,
        identity: Identity,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    fn server(handler: Arc<Handler>) -> Server {
        let identity = Identity::generate("rdt-test").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let (config, stopping) = (identity.server_config().unwrap(), stop.clone());
        std::thread::spawn(move || {
            serve(
                listener,
                config,
                handler,
                Limits {
                    body: 200_000,
                    admit: Box::new(|request| request.bearer() == "key-1"),
                },
                stopping,
            )
        });
        Server {
            address,
            identity,
            stop,
        }
    }

    fn endpoint(server: &Server, fingerprint: &str) -> Endpoint {
        Endpoint {
            address: server.address.clone(),
            config: client_config(fingerprint).unwrap(),
            headers: vec![("Authorization".into(), "Bearer key-1".into())],
        }
    }

    #[test]
    fn json_requests_share_a_connection_and_carry_their_key() {
        let server = server(Arc::new(|request: Request| {
            assert_eq!(request.bearer(), "key-1");
            Response::json(
                200,
                &serde_json::json!({ "path": request.path, "q": request.query.get("a b"), "n": request.body.len() }),
            )
        }));
        let endpoint = endpoint(&server, &server.identity.fingerprint());
        let mut connection = Connection::open(&endpoint).unwrap();
        for body in [&b""[..], &b"12345"[..]] {
            let answer = connection.send("POST", "/x%20y?a%20b=c%2Bd", &[], body).unwrap();
            assert_eq!(answer.status, 200);
            let value: serde_json::Value = serde_json::from_slice(&connection.read_all(1000).unwrap()).unwrap();
            assert_eq!(
                value,
                serde_json::json!({ "path": "/x y", "q": "c+d", "n": body.len() })
            );
        }
        let error = call::<_, serde_json::Value>(&endpoint, "POST", "/", Some(&"x".repeat(300_000))).unwrap_err();
        // The refusal can come while the body is still on its way: the connection ends then.
        assert!(matches!(refused(&error), Some(413) | None), "{error}");
        // Large bodies only from somebody with a key.
        let large = "x".repeat(100_000);
        assert!(call::<_, serde_json::Value>(&endpoint, "POST", "/", Some(&large)).is_ok());
        let stranger = Endpoint {
            headers: Vec::new(),
            ..endpoint
        };
        let error = call::<_, serde_json::Value>(&stranger, "POST", "/", Some(&large)).unwrap_err();
        assert!(matches!(refused(&error), Some(401) | None), "{error}");
    }

    #[test]
    fn another_certificate_is_refused_before_anything_is_sent() {
        let server = server(Arc::new(|_: Request| panic!("must not arrive")));
        let other = Identity::generate("rdt-test").unwrap().fingerprint();
        let error = call::<(), serde_json::Value>(&endpoint(&server, &other), "GET", "/", None).unwrap_err();
        assert!(error.to_string().contains("not the expected"), "{error}");
        assert_eq!(refused(&error), None);
    }

    #[test]
    fn a_file_resumes_at_any_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        let data: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let server = server(Arc::new(move |request: Request| {
            let start = request.range_start().unwrap_or(0);
            Response {
                status: 200,
                kind: "application/octet-stream",
                body: Body::File(File::open(&path).unwrap(), start, 700_000),
            }
        }));
        let endpoint = endpoint(&server, &server.identity.fingerprint());
        let mut connection = Connection::open(&endpoint).unwrap();
        for start in [0usize, 1, 699_999] {
            let answer = connection
                .send("GET", "/", &[("Range", format!("bytes={start}-"))], b"")
                .unwrap();
            assert_eq!(answer.status, if start == 0 { 200 } else { 206 });
            assert_eq!(connection.read_all(1 << 20).unwrap(), data[start..]);
        }
    }

    #[test]
    fn broken_requests_are_refused() {
        let limits = Limits {
            body: 10,
            admit: Box::new(|_| true),
        };
        let peer = IpAddr::from([127, 0, 0, 1]);
        let status = |raw: &[u8]| {
            let mut stream = io::Cursor::new(Vec::new());
            match read_request(&mut stream, raw.to_vec(), peer, &limits) {
                Ok(Parsed::Refused(response)) => response.status,
                Ok(Parsed::Request(..)) => 200,
                Ok(Parsed::Closed) => 0,
                Err(_) => 1,
            }
        };
        assert_eq!(status(b"GET / HTTP/1.1\r\n\r\n"), 200);
        assert_eq!(status(b"nonsense\r\n\r\n"), 400);
        assert_eq!(status(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"), 411);
        assert_eq!(status(b"POST / HTTP/1.1\r\nContent-Length: 11\r\n\r\n"), 413);
        assert_eq!(status(b"POST / HTTP/1.1\r\nContent-Length: x\r\n\r\n"), 400);
        assert_eq!(
            status(b"POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"),
            1
        );
        assert_eq!(status(b"POST / HTTP/1.1\r\nContent-Length: 5\r\n\r\nab"), 1);
        assert_eq!(status(b""), 0);
    }
}
