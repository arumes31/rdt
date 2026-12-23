//! One mail over SMTP, always with TLS: from the start (usually port 465) or by STARTTLS (587).
//!
//! The certificate must come from a public authority, or have the SHA-256 the admin entered. An
//! internal mail server often has its own certificate, and this pins exactly that one.

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rdt_agent::util::{base64, random_hex, sha256};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme, StreamOwned};
use serde::{Deserialize, Serialize};

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REPLY: usize = 16 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Security {
    #[default]
    Starttls,
    Tls,
}

/// The mail server all e-mail targets use.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Mail {
    pub host: String,
    pub port: u16,
    pub security: Security,
    pub user: String,
    pub password: String,
    pub from: String,
    /// SHA-256 of a certificate to trust instead of the public authorities.
    pub fingerprint: String,
}

/// A plain address: nothing in it can start another header or SMTP command.
pub(crate) fn valid_address(address: &str) -> bool {
    address.len() <= 254
        && address
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"<>\"(),:;[]\\".contains(&b))
        && address
            .split_once('@')
            .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty() && !host.contains('@'))
}

pub(crate) fn valid_host(host: &str) -> bool {
    !host.is_empty() && host.len() <= 253 && ServerName::try_from(host).is_ok()
}

/// The usual check. Keeps the fingerprint of a certificate it refuses, for the error message.
#[derive(Debug)]
struct Public {
    inner: Arc<WebPkiServerVerifier>,
    refused: Arc<Mutex<Option<String>>>,
}

impl ServerCertVerifier for Public {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let checked = self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now);
        if checked.is_err() {
            *self.refused.lock().unwrap_or_else(|e| e.into_inner()) = Some(sha256(end_entity));
        }
        checked
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn public_config(refused: Arc<Mutex<Option<String>>>) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(|e| e.to_string())?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Public { inner, refused }))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn encrypt(mail: &Mail, mut stream: TcpStream) -> Result<StreamOwned<ClientConnection, TcpStream>, String> {
    let refused = Arc::new(Mutex::new(None));
    let config = if mail.fingerprint.is_empty() {
        public_config(refused.clone())?
    } else {
        rdt_agent::cert::client_config(&mail.fingerprint).map_err(|e| e.to_string())?
    };
    let name = ServerName::try_from(mail.host.clone()).map_err(|e| e.to_string())?;
    let mut connection = ClientConnection::new(config, name).map_err(|e| e.to_string())?;
    while connection.is_handshaking() {
        if let Err(error) = connection.complete_io(&mut stream) {
            let refused = refused.lock().unwrap_or_else(|e| e.into_inner()).take();
            return Err(match refused {
                Some(fingerprint) => format!(
                    "the certificate of {} is not trusted ({error}). If it is the right server, enter its \
                     SHA-256 fingerprint: {fingerprint}",
                    mail.host
                ),
                None => format!("no encrypted connection to {}: {error}", mail.host),
            });
        }
    }
    Ok(StreamOwned::new(connection, stream))
}

struct Session<S> {
    stream: S,
    host: String,
}

impl<S: Read + Write> Session<S> {
    /// The reply as its code and text. Byte by byte: after STARTTLS nothing sent before the
    /// handshake may count as part of the encrypted session.
    fn reply(&mut self) -> Result<(u16, String), String> {
        let lost = |error: io::Error| format!("{} stopped answering: {error}", self.host);
        let mut text = String::new();
        loop {
            let mut line = Vec::new();
            let mut byte = [0u8];
            while byte[0] != b'\n' {
                self.stream.read_exact(&mut byte).map_err(lost)?;
                line.push(byte[0]);
                if text.len() + line.len() > MAX_REPLY {
                    return Err(format!("{} does not answer like a mail server", self.host));
                }
            }
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            let code = line.get(..3).and_then(|code| code.parse::<u16>().ok());
            let Some(code) = code else {
                return Err(format!("{} does not answer like a mail server", self.host));
            };
            let more = line.as_bytes().get(3) == Some(&b'-');
            text.push_str(line.get(4..).unwrap_or_default());
            if !more {
                return Ok((code, text));
            }
            text.push('\n');
        }
    }

    fn say(&mut self, command: &str) -> Result<(), String> {
        self.stream
            .write_all(format!("{command}\r\n").as_bytes())
            .and_then(|()| self.stream.flush())
            .map_err(|error| format!("{} stopped answering: {error}", self.host))
    }

    /// `what` names the step for the error: the command itself can hold the password.
    fn command(&mut self, command: &str, expected: &[u16], what: &str) -> Result<String, String> {
        self.say(command)?;
        self.expect(expected, what)
    }

    fn expect(&mut self, expected: &[u16], what: &str) -> Result<String, String> {
        let (code, text) = self.reply()?;
        if expected.contains(&code) {
            return Ok(text);
        }
        Err(self.refusal(what, code, &text))
    }

    fn refusal(&self, what: &str, code: u16, text: &str) -> String {
        let text: String = text.replace('\n', " ").chars().take(200).collect();
        format!("{} refused {what}: {code} {text}", self.host)
    }

    fn hello(&mut self) -> Result<String, String> {
        let name: String = rdt_agent::site::config::host_name()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.')
            .collect();
        let name = if name.is_empty() { "rdt".into() } else { name };
        self.command(&format!("EHLO {name}"), &[250], "the greeting")
    }
}

fn sign_in<S: Read + Write>(session: &mut Session<S>, mail: &Mail, offers: &str) -> Result<(), String> {
    if mail.user.is_empty() {
        return Ok(());
    }
    let methods: Vec<String> = offers
        .lines()
        .filter_map(|line| line.to_ascii_uppercase().strip_prefix("AUTH").map(str::to_string))
        .flat_map(|line| line.split([' ', '=']).map(str::to_string).collect::<Vec<_>>())
        .collect();
    let has = |method: &str| methods.iter().any(|m| m == method);
    let what = "the sign-in";
    if has("PLAIN") {
        let secret = base64(format!("\0{}\0{}", mail.user, mail.password).as_bytes());
        session.command(&format!("AUTH PLAIN {secret}"), &[235], what)?;
    } else if has("LOGIN") {
        session.command("AUTH LOGIN", &[334], what)?;
        session.command(&base64(mail.user.as_bytes()), &[334], what)?;
        session.command(&base64(mail.password.as_bytes()), &[235], what)?;
    } else {
        return Err(format!("{} offers no sign-in with a password", mail.host));
    }
    Ok(())
}

/// `Tue, 22 Dec 2026 09:05:07 +0000`
fn date(time: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = time / 86_400;
    // Days to a date in the Gregorian calendar, with years that begin in March.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let of_era = shifted % 146_097;
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 2, 0) } else { (month - 10, 1) };
    format!(
        "{}, {day:02} {} {} {:02}:{:02}:{:02} +0000",
        DAYS[(days % 7) as usize],
        MONTHS[month as usize],
        era * 400 + year + next,
        time / 3600 % 24,
        time / 60 % 60,
        time % 60
    )
}

fn compose(mail: &Mail, to: &[String], subject: &str, text: &str, time: u64) -> String {
    // Encoded words of at most 75 characters, cut between characters.
    let mut words = Vec::new();
    let mut part = String::new();
    for c in subject.chars().take(300) {
        if part.len() + c.len_utf8() > 42 {
            words.push(std::mem::take(&mut part));
        }
        part.push(c);
    }
    words.push(part);
    let subject: Vec<String> = words
        .iter()
        .map(|word| format!("=?utf-8?B?{}?=", base64(word.as_bytes())))
        .collect();
    let body = base64(text.replace('\n', "\r\n").as_bytes());
    let lines: Vec<&str> = body
        .as_bytes()
        .chunks(76)
        .map(|line| std::str::from_utf8(line).unwrap_or_default())
        .collect();
    let domain = mail.from.split_once('@').map_or("localhost", |(_, host)| host);
    // Base64 has no dots, so no line can end the message early.
    format!(
        "Date: {}\r\nFrom: RDT <{}>\r\nTo: {}\r\nSubject: {}\r\nMessage-ID: <{}@{domain}>\r\n\
         Auto-Submitted: auto-generated\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{}\r\n.",
        date(time),
        mail.from,
        to.join(", "),
        subject.join("\r\n "),
        random_hex(16),
        lines.join("\r\n"),
    )
}

fn deliver<S: Read + Write>(
    session: &mut Session<S>,
    mail: &Mail,
    to: &[String],
    subject: &str,
    text: &str,
) -> Result<Vec<String>, String> {
    let offers = session.hello()?;
    sign_in(session, mail, &offers)?;
    session.command(&format!("MAIL FROM:<{}>", mail.from), &[250], "the sender")?;
    let mut refused = Vec::new();
    for address in to {
        session.say(&format!("RCPT TO:<{address}>"))?;
        let (code, text) = session.reply()?;
        if !matches!(code, 250 | 251) {
            refused.push(session.refusal(&format!("the recipient {address}"), code, &text));
        }
    }
    if refused.len() == to.len() {
        return Err(refused.join("; "));
    }
    session.command("DATA", &[354], "the message")?;
    let message = compose(mail, to, subject, text, crate::monitor::now());
    session.command(&message, &[250], "the message")?;
    // It is delivered: a server that hangs up now changes nothing.
    let _ = session.command("QUIT", &[221], "the end");
    Ok(refused)
}

/// Returns the refusals when only some of the recipients get it. Blocks: not for the async runtime.
pub(crate) fn send(mail: &Mail, to: &[String], subject: &str, text: &str) -> Result<Vec<String>, String> {
    let unreachable = |error: io::Error| format!("cannot reach {}:{}: {error}", mail.host, mail.port);
    let mut last = io::Error::new(io::ErrorKind::NotFound, "the name has no address");
    let mut stream = None;
    for address in (mail.host.as_str(), mail.port).to_socket_addrs().map_err(unreachable)? {
        match TcpStream::connect_timeout(&address, TIMEOUT) {
            Ok(open) => {
                stream = Some(open);
                break;
            }
            Err(error) => last = error,
        }
    }
    let stream = stream.ok_or(last).map_err(unreachable)?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(unreachable)?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(unreachable)?;
    let host = mail.host.clone();
    let mut session = if mail.security == Security::Tls {
        let mut session = Session {
            stream: encrypt(mail, stream)?,
            host,
        };
        session.expect(&[220], "the connection")?;
        session
    } else {
        let mut plain = Session { stream, host };
        plain.expect(&[220], "the connection")?;
        let offers = plain.hello()?;
        if !offers.lines().any(|line| line.trim().eq_ignore_ascii_case("STARTTLS")) {
            return Err(format!(
                "{} offers no encryption (STARTTLS), so nothing was sent",
                mail.host
            ));
        }
        plain.command("STARTTLS", &[220], "the encryption")?;
        Session {
            stream: encrypt(mail, plain.stream)?,
            host: plain.host,
        }
    };
    deliver(&mut session, mail, to, subject, text)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rdt_agent::cert::Identity;
    use rustls::ServerConnection;
    use std::net::TcpListener;

    fn line(stream: &mut impl Read) -> Option<String> {
        let mut line = Vec::new();
        let mut byte = [0u8];
        while !line.ends_with(b"\r\n") {
            stream.read_exact(&mut byte).ok()?;
            line.push(byte[0]);
        }
        Some(String::from_utf8_lossy(&line).trim_end().to_string())
    }

    /// Answers one session and returns what it was told. `auth` is what it offers.
    fn session(stream: &mut (impl Read + Write), auth: &str) -> Vec<String> {
        let mut seen = Vec::new();
        let mut data = false;
        while let Some(text) = line(stream) {
            let verb = text.split(' ').next().unwrap_or_default().to_string();
            seen.push(text.clone());
            if data && text != "." {
                continue;
            }
            let answer = match verb.as_str() {
                "." => "250 queued",
                "EHLO" => &format!("250-mail.example.com\r\n250-SIZE 1000\r\n250 AUTH {auth}"),
                "AUTH" if auth == "LOGIN" => "334 VXNlcm5hbWU6",
                "AUTH" => "235 ok",
                "DATA" => "354 go on",
                "QUIT" => "221 bye",
                "MAIL" | "RCPT" if text.contains("nobody") => "550 no such user",
                "MAIL" | "RCPT" => "250 ok",
                _ if text == base64(b"rdt") => "334 UGFzc3dvcmQ6",
                _ => "235 ok",
            };
            data = verb == "DATA";
            if stream.write_all(format!("{answer}\r\n").as_bytes()).is_err() || verb == "QUIT" {
                break;
            }
            let _ = stream.flush();
        }
        seen
    }

    /// A mail server with its own certificate for `sessions` connections.
    pub(crate) fn server(
        tls: bool,
        auth: &'static str,
        sessions: usize,
    ) -> (Mail, std::thread::JoinHandle<Vec<Vec<String>>>) {
        let identity = Identity::generate("mail.example.com").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mail = Mail {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            security: if tls { Security::Tls } else { Security::Starttls },
            user: "rdt".into(),
            password: "Example-1".into(),
            from: "rdt@example.com".into(),
            fingerprint: identity.fingerprint(),
        };
        let config = identity.server_config().unwrap();
        let thread = std::thread::spawn(move || {
            let mut all = Vec::new();
            for _ in 0..sessions {
                let (mut tcp, _) = listener.accept().unwrap();
                if !tls {
                    tcp.write_all(b"220 mail.example.com\r\n").unwrap();
                    line(&mut tcp);
                    tcp.write_all(b"250-mail.example.com\r\n250 STARTTLS\r\n").unwrap();
                    if line(&mut tcp).as_deref() != Some("STARTTLS") {
                        continue;
                    }
                    tcp.write_all(b"220 go on\r\n").unwrap();
                }
                let connection = ServerConnection::new(config.clone()).unwrap();
                let mut stream = StreamOwned::new(connection, tcp);
                if tls && stream.write_all(b"220 mail.example.com\r\n").is_err() {
                    continue;
                }
                all.push(session(&mut stream, auth));
            }
            all
        });
        (mail, thread)
    }

    #[test]
    fn a_mail_goes_out_encrypted_both_ways() {
        for (tls, auth) in [(true, "PLAIN LOGIN"), (false, "LOGIN")] {
            let (mail, server) = server(tls, auth, 1);
            let to = ["ops@example.com".to_string(), "team@example.com".into()];
            send(
                &mail,
                &to,
                "RDT Lab: Büro-1 failed",
                "Büro-1 failed at Apply\n.\nsecond",
            )
            .unwrap();
            let seen = server.join().unwrap().remove(0);
            let text = seen.join("\n");
            assert!(text.contains("MAIL FROM:<rdt@example.com>\nRCPT TO:<ops@example.com>\nRCPT TO:<team@example.com>"));
            assert!(text.contains(&format!(
                "Subject: =?utf-8?B?{}?=",
                base64("RDT Lab: Büro-1 failed".as_bytes())
            )));
            assert!(text.contains(&base64("Büro-1 failed at Apply\r\n.\r\nsecond".as_bytes())));
            assert!(text.contains("To: ops@example.com, team@example.com"));
            let secret = base64(if tls { b"\0rdt\0Example-1" } else { b"Example-1" });
            assert!(text.contains(&secret), "{text}");
        }
    }

    #[test]
    fn an_unknown_certificate_and_a_refusal_are_explained_without_the_password() {
        let (mut mail, server) = server(true, "PLAIN", 2);
        let fingerprint = std::mem::take(&mut mail.fingerprint);
        let error = send(&mail, &["ops@example.com".into()], "x", "y").unwrap_err();
        assert!(error.contains("not trusted") && error.contains(&fingerprint), "{error}");
        mail.fingerprint = fingerprint;
        let error = send(&mail, &["nobody@example.com".into()], "x", "y").unwrap_err();
        assert!(error.contains("recipient nobody@example.com: 550"), "{error}");
        assert!(!error.contains("Example-1"));
        server.join().unwrap();
    }

    #[test]
    fn a_refused_recipient_does_not_stop_the_mail_for_the_others() {
        let (mail, server) = server(true, "PLAIN", 1);
        let to = ["nobody@example.com".to_string(), "ops@example.com".into()];
        let refused = send(&mail, &to, "x", "y").unwrap();
        assert!(
            refused.len() == 1 && refused[0].contains("nobody@example.com: 550"),
            "{refused:?}"
        );
        let seen = server.join().unwrap().remove(0);
        assert!(
            seen.contains(&"RCPT TO:<ops@example.com>".into()) && seen.contains(&"DATA".into()),
            "{seen:?}"
        );
    }

    #[test]
    fn without_encryption_nothing_is_sent() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mail = Mail {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            password: "Example-1".into(),
            user: "rdt".into(),
            from: "rdt@example.com".into(),
            ..Default::default()
        };
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            tcp.write_all(b"220 hi\r\n").unwrap();
            line(&mut tcp);
            tcp.write_all(b"250-hi\r\n250 AUTH PLAIN\r\n").unwrap();
            line(&mut tcp)
        });
        let error = send(&mail, &["ops@example.com".into()], "x", "y").unwrap_err();
        assert!(error.contains("no encryption"), "{error}");
        assert_eq!(server.join().unwrap(), None);
    }

    #[test]
    fn dates_and_addresses() {
        assert_eq!(date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(date(951_782_400), "Tue, 29 Feb 2000 00:00:00 +0000");
        assert_eq!(date(1_798_675_507), "Thu, 31 Dec 2026 00:05:07 +0000");
        assert!(valid_address("ops@example.com") && valid_address("a.b+c@example.com"));
        for bad in [
            "",
            "ops",
            "@x",
            "a@",
            "a@b\r\nRCPT TO:<x@y>",
            "a b@c",
            "<a@b>",
            "a@b@c",
            "a,b@c",
        ] {
            assert!(!valid_address(bad), "{bad:?}");
        }
        assert!(valid_host("smtp.example.com") && valid_host("10.20.0.5") && !valid_host("a b") && !valid_host(""));
        let long = "ü".repeat(200);
        let mail = Mail::default();
        let head = compose(&mail, &[], &long, "", 0);
        assert!(head.lines().all(|l| l.len() <= 78), "{head}");
    }
}
