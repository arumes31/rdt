//! What fetching a driver pack needs from this computer: the download, the programs that unpack and
//! the check of a publisher's signature. [`Host`] is the seam the tests play.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::boot::Invocation;

/// Bounds a runaway download. The largest packs have about 5 GiB.
const MAX_DOWNLOAD: u64 = 16 << 30;
const MAX_REDIRECTS: usize = 5;
/// Failures in a row without a new byte before a download is given up.
const MAX_FAILURES: u32 = 5;
/// No pack takes that long. An extractor that waits for an answer nobody can give would.
const MAX_RUN: Duration = Duration::from_secs(2 * 60 * 60);

pub trait Host {
    fn windows(&self) -> bool;
    fn cancelled(&self) -> bool;
    /// A line for whoever waits: the terminal or the log of the job.
    fn say(&self, line: &str);
    /// The path of `7z`, `cabextract`, `innoextract` or `expand`, when it is installed.
    fn find(&self, program: &str) -> Option<PathBuf>;
    /// On Windows the root of the drive that `folder` is on: the shortest place to unpack.
    fn drive_root(&self, folder: &Path) -> Option<PathBuf>;
    /// Docker runs and takes Linux containers.
    fn docker(&self) -> bool;
    /// Download `url`. With `hosts`, neither it nor a redirect may leave these domains.
    fn download(&self, url: &str, hosts: Option<&[&str]>, dest: &Path) -> io::Result<()>;
    /// The organization that signed `file`. An error when the signature is not valid.
    fn signer(&self, file: &Path) -> io::Result<String>;
    fn run(&self, invocation: &Invocation) -> io::Result<()>;
}

/// This computer.
pub struct Machine<'a> {
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
    /// Bytes loaded so far and, when the server says it, how many there are.
    pub progress: &'a (dyn Fn(u64, Option<u64>) + Sync),
    pub say: &'a (dyn Fn(&str) + Sync),
    docker: OnceLock<bool>,
}

impl<'a> Machine<'a> {
    pub fn new(
        cancelled: &'a (dyn Fn() -> bool + Sync),
        progress: &'a (dyn Fn(u64, Option<u64>) + Sync),
        say: &'a (dyn Fn(&str) + Sync),
    ) -> Self {
        Machine {
            cancelled,
            progress,
            say,
            docker: OnceLock::new(),
        }
    }
}

fn system_program(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32").join(name)
}

fn on_path(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        // Never from the current folder: it can be one that others write to.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|path| path.is_file())
}

impl Host for Machine<'_> {
    fn windows(&self) -> bool {
        cfg!(windows)
    }

    fn cancelled(&self) -> bool {
        (self.cancelled)()
    }

    fn say(&self, line: &str) {
        (self.say)(line);
    }

    fn find(&self, program: &str) -> Option<PathBuf> {
        match program {
            // Not from PATH: Git for Windows brings another expand.
            "expand" => Some(system_program("expand.exe")).filter(|path| cfg!(windows) && path.is_file()),
            // Not 7za, which knows fewer formats.
            "7z" => std::env::var_os("RDT_7Z")
                .map(PathBuf::from)
                .filter(|path| path.is_file())
                .or_else(|| on_path("7z"))
                .or_else(|| on_path("7zz"))
                .or_else(|| {
                    let folder = std::env::var_os("ProgramFiles")?;
                    Some(Path::new(&folder).join("7-Zip").join("7z.exe")).filter(|path| path.is_file())
                }),
            _ => on_path(program),
        }
    }

    fn drive_root(&self, folder: &Path) -> Option<PathBuf> {
        use std::path::{Component, Prefix};
        match std::path::absolute(folder).ok()?.components().next()? {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    Some(PathBuf::from(format!("{}:\\", char::from(letter))))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn docker(&self) -> bool {
        *self.docker.get_or_init(|| {
            Command::new("docker")
                .args(["version", "--format", "{{.Server.Os}}"])
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "linux")
        })
    }

    fn download(&self, url: &str, hosts: Option<&[&str]>, dest: &Path) -> io::Result<()> {
        let open = |from| open(url, hosts, from);
        pull(&open, dest, self.cancelled, self.progress, Duration::from_secs(5))
            .map_err(|error| io::Error::new(error.kind(), format!("{url}: {error}")))
    }

    fn signer(&self, file: &Path) -> io::Result<String> {
        const SCRIPT: &str = "$s=Get-AuthenticodeSignature -LiteralPath $env:RDT_FILE; \"$($s.Status)\"; \
if($s.SignerCertificate){$s.SignerCertificate.SubjectName.Decode('UseNewLines, DoNotUseQuotes')}";
        if !cfg!(windows) {
            return Err(io::Error::other("signatures are checked on Windows only"));
        }
        let out = Command::new(system_program(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env("RDT_FILE", file)
            // PowerShell 7 hands down its own modules, which Windows PowerShell cannot load.
            .env_remove("PSModulePath")
            .stdin(Stdio::null())
            .output()?;
        organization(&String::from_utf8_lossy(&out.stdout))
    }

    fn run(&self, invocation: &Invocation) -> io::Result<()> {
        if self.cancelled() {
            return Err(interrupted());
        }
        let program = invocation.program.display();
        // A file, not a pipe: what a program leaves running in the background cannot block us.
        let mut output = tempfile::tempfile()?;
        let mut child = Command::new(&invocation.program)
            .args(&invocation.args)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output.try_clone()?)
            .spawn()
            .map_err(|error| match error.raw_os_error() {
                Some(740) if cfg!(windows) => io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{program} needs administrator rights"),
                ),
                _ => io::Error::new(error.kind(), format!("{program}: {error}")),
            })?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if self.cancelled() {
                stop(&mut child, invocation);
                return Err(interrupted());
            }
            if started.elapsed() > MAX_RUN {
                stop(&mut child, invocation);
                return Err(io::Error::other(format!("{program} did not end within two hours")));
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "{program} ended with {status}{}",
            tail(&mut output)
        )))
    }
}

pub(super) fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

/// The last lines a program wrote, for its error message.
fn tail(output: &mut File) -> String {
    const MAX: u64 = 1500;
    let mut bytes = Vec::new();
    let from = output.metadata().map_or(0, |meta| meta.len().saturating_sub(MAX));
    let _ = output
        .seek(SeekFrom::Start(from))
        .and_then(|_| output.take(MAX).read_to_end(&mut bytes));
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    match lines.len() {
        0 => String::new(),
        count => format!(": {}", lines[count.saturating_sub(5)..].join(" | ")),
    }
}

/// End a program with what it started: extractors work in a second process, Docker in a container.
fn stop(child: &mut Child, invocation: &Invocation) {
    let quiet = |program: &Path, args: &[&str]| {
        let _ = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    };
    if cfg!(windows) {
        quiet(
            &system_program("taskkill.exe"),
            &["/PID", &child.id().to_string(), "/T", "/F"],
        );
    }
    let _ = child.kill();
    let _ = child.wait();
    if let Some(at) = invocation.args.iter().position(|arg| arg == "--name") {
        if let Some(name) = invocation.args.get(at + 1) {
            quiet(&invocation.program, &["kill", name]);
        }
    }
}

/// The organization in the answer of `Get-AuthenticodeSignature`: its status, then the subject line by line.
fn organization(answer: &str) -> io::Result<String> {
    let mut lines = answer.lines().map(str::trim);
    match lines.next().unwrap_or_default() {
        "Valid" => {}
        "" => return Err(io::Error::other("the signature could not be checked")),
        status => return Err(io::Error::other(format!("its signature is not valid ({status})"))),
    }
    lines
        .find_map(|line| line.strip_prefix("O="))
        .map(str::to_string)
        .ok_or_else(|| io::Error::other("its signature names no organization"))
}

/// Whether `url` is https and its host one of `hosts` or below one of them.
pub(super) fn host_allowed(url: &str, hosts: &[&str]) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.strip_suffix(":443").unwrap_or(authority).to_ascii_lowercase();
    hosts.iter().any(|domain| {
        host.strip_suffix(domain)
            .is_some_and(|front| front.is_empty() || front.ends_with('.') && !front.contains(['@', ':']))
    })
}

struct Opened {
    /// The body goes on where the last one was cut, instead of starting again.
    resumed: bool,
    /// Bytes still to come, when the server says it.
    length: Option<u64>,
    body: Box<dyn Read>,
}

/// GET `url` from byte `from`, with every redirect checked.
fn open(url: &str, hosts: Option<&[&str]>, from: u64) -> io::Result<Opened> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let fine = match hosts {
            Some(hosts) => host_allowed(&current, hosts),
            None => super::valid_https_url(&current),
        };
        if !fine {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing {current}: not an https address of the vendor"),
            ));
        }
        let mut request = ureq::get(&current);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request
            .config()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(60)))
            .timeout_recv_response(Some(Duration::from_secs(120)))
            .timeout_per_read(Some(Duration::from_secs(120)))
            .build()
            .call()
            .map_err(io::Error::other)?;
        let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok());
        match response.status().as_u16() {
            301 | 302 | 303 | 307 | 308 => {
                let target = header("location").ok_or_else(|| io::Error::other("a redirect without an address"))?;
                current = match target.strip_prefix('/') {
                    Some(path) if !path.starts_with('/') => {
                        let end = current[8..].find('/').map_or(current.len(), |at| at + 8);
                        format!("{}/{path}", &current[..end])
                    }
                    _ => target.to_string(),
                };
            }
            status @ (200 | 206) => {
                let length = header("content-length").and_then(|value| value.parse().ok());
                return Ok(Opened {
                    resumed: status == 206,
                    length,
                    body: Box::new(response.into_body().into_with_config().limit(MAX_DOWNLOAD + 1).reader()),
                });
            }
            status @ (400..=407 | 410 | 416) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("the server answered {status}"),
                ))
            }
            status => return Err(io::Error::other(format!("the server answered {status}"))),
        }
    }
    Err(io::Error::new(io::ErrorKind::PermissionDenied, "too many redirects"))
}

/// Load what `open` gives into `dest`. A cut connection goes on where it stopped.
fn pull(
    open: &dyn Fn(u64) -> io::Result<Opened>,
    dest: &Path,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(u64, Option<u64>),
    pause: Duration,
) -> io::Result<()> {
    let mut file = File::create(dest)?;
    let mut have = 0u64;
    let mut failures = 0;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let before = have;
        // `Err(None)` is a cut connection, `Err(Some(..))` nothing another try would change.
        let result = open(have).and_then(|mut opened| {
            if !opened.resumed && have > 0 {
                file.set_len(0)?;
                file.seek(SeekFrom::Start(0))?;
                have = 0;
            }
            let total = opened.length.map(|length| have + length);
            loop {
                if cancelled() {
                    return Err(interrupted());
                }
                let count = opened.body.read(&mut buffer).map_err(io::Error::other)?;
                if count == 0 {
                    break;
                }
                have += count as u64;
                if have > MAX_DOWNLOAD {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        "the download exceeds 16 GiB",
                    ));
                }
                file.write_all(&buffer[..count]).map_err(|error| {
                    // A full disk stays full.
                    io::Error::new(io::ErrorKind::StorageFull, format!("{}: {error}", dest.display()))
                })?;
                progress(have, total);
            }
            match total {
                Some(total) if total != have => Err(io::Error::other(format!("cut off after {have} of {total} bytes"))),
                _ => Ok(()),
            }
        });
        let Err(error) = result else {
            return file.sync_all();
        };
        failures = if have > before { 1 } else { failures + 1 };
        if failures >= MAX_FAILURES || error.kind() != io::ErrorKind::Other {
            drop(file);
            let _ = fs::remove_file(dest);
            return Err(error);
        }
        let until = Instant::now() + pause * failures;
        while Instant::now() < until {
            if cancelled() {
                return Err(interrupted());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn only_the_vendors_own_https_addresses_are_loaded() {
        let dell = ["dell.com"];
        assert!(host_allowed("https://downloads.dell.com/a.exe", &dell));
        assert!(host_allowed("https://dell.com:443/a", &dell));
        for url in [
            "http://downloads.dell.com/a",
            "https://evildell.com/a",
            "https://dell.com.example.com/a",
            "https://dell.com@example.com/a",
            "https://x:y@downloads.dell.com/a",
            "https://example.com/dell.com",
            "https://example.com\\.dell.com/a",
        ] {
            assert!(!host_allowed(url, &dell), "{url}");
        }
    }

    #[test]
    fn a_signature_counts_only_when_valid_and_with_its_organization() {
        let answer = "Valid\r\nCN=HP Inc.\r\nO=HP Inc.\r\nL=Palo Alto\r\n";
        assert_eq!(organization(answer).unwrap(), "HP Inc.");
        assert!(organization("NotSigned\r\n").is_err());
        assert!(organization("HashMismatch\r\nO=HP Inc.\r\n").is_err());
        assert!(organization("").is_err());
        assert!(organization("Valid\r\nCN=O=HP Inc.\r\n").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_tells_who_signed_a_program() {
        let nothing = Machine::new(&|| false, &|_, _| {}, &|_| {});
        let signed = system_program(r"WindowsPowerShell\v1.0\powershell.exe");
        assert_eq!(nothing.signer(&signed).unwrap(), "Microsoft Corporation");
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("a 'b'.exe");
        fs::write(&plain, "MZ").unwrap();
        assert!(nothing.signer(&plain).is_err());
    }

    /// Gives `data` in answers of at most `cut` bytes and then breaks off.
    fn serve(data: &'static [u8], cut: usize, resumes: bool) -> impl Fn(u64) -> io::Result<Opened> {
        move |from| {
            let from = if resumes { from as usize } else { 0 };
            let end = data.len().min(from + cut);
            Ok(Opened {
                resumed: resumes && from > 0,
                length: Some((data.len() - from) as u64),
                body: Box::new(&data[from..end]),
            })
        }
    }

    #[test]
    fn a_cut_download_goes_on_where_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pack");
        let seen = RefCell::new(Vec::new());
        let note = |have, total| seen.borrow_mut().push((have, total));
        pull(&serve(b"0123456789", 4, true), &dest, &|| false, &note, Duration::ZERO).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"0123456789");
        assert_eq!(seen.into_inner(), [(4, Some(10)), (8, Some(10)), (10, Some(10))]);

        // A server without ranges starts again each time: give up instead of looping for ever.
        let error = pull(
            &serve(b"0123456789", 4, false),
            &dest,
            &|| false,
            &|_, _| {},
            Duration::ZERO,
        );
        assert!(error.is_err());
        assert!(!dest.exists());
    }

    #[test]
    fn a_cancelled_or_refused_download_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pack");
        let error = pull(&serve(b"01", 9, true), &dest, &|| true, &|_, _| {}, Duration::ZERO).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        let tries = RefCell::new(0);
        let refuse = |_| {
            *tries.borrow_mut() += 1;
            Err(io::Error::new(io::ErrorKind::NotFound, "404"))
        };
        assert!(pull(&refuse, &dest, &|| false, &|_, _| {}, Duration::from_secs(60)).is_err());
        assert_eq!(tries.into_inner(), 1);
    }

    fn machine_run(cancelled: &(dyn Fn() -> bool + Sync), program: &str, args: &[&str]) -> io::Result<()> {
        Machine::new(cancelled, &|_, _| {}, &|_| {}).run(&Invocation {
            program: program.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        })
    }

    #[test]
    fn a_failed_program_tells_what_it_wrote_and_a_cancelled_one_ends() {
        let (shell, flag) = if cfg!(windows) { ("cmd", "/c") } else { ("sh", "-c") };
        let error = machine_run(&|| false, shell, &[flag, "echo no space left && exit 3"]).unwrap_err();
        assert!(error.to_string().contains("no space left"), "{error}");
        let started = Instant::now();
        let cancelled = move || started.elapsed() > Duration::from_millis(300);
        let (program, args): (_, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "60", "127.0.0.1"])
        } else {
            ("sleep", &["60"])
        };
        let error = machine_run(&cancelled, program, args).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
