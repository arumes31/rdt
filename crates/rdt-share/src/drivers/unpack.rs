//! Unpacking a vendor's file with what the computer has: a program that only reads it, else Docker,
//! else the pack's own silent extraction, which runs only with the vendor's valid signature.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::tools::{interrupted, Host};
use super::Vendor;
use crate::boot::{docker_volume, Invocation};

/// Docker image with the unpack tools.
pub const DRIVERTOOLS_IMAGE: &str = "rdt-drivertools:2";
const DRIVERTOOLS_DOCKERFILE: &str = "FROM debian:stable-slim\n\
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl innoextract \
cabextract p7zip-full && rm -rf /var/lib/apt/lists/*\n";

/// What may unpack a driver pack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Unpack {
    /// The first way that works on this computer.
    #[default]
    Auto,
    Docker,
    /// Programs of this computer, never Docker.
    Local,
}

impl std::str::FromStr for Unpack {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Unpack::Auto),
            "docker" => Ok(Unpack::Docker),
            "local" => Ok(Unpack::Local),
            other => Err(format!("unknown way to unpack '{other}' (use auto, docker or local)")),
        }
    }
}

/// One way to unpack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Method {
    Expand(PathBuf),
    SevenZip(PathBuf),
    CabExtract(PathBuf),
    InnoExtract(PathBuf),
    Docker,
    /// The signed pack unpacks itself.
    Publisher,
}

impl Method {
    pub fn name(&self, vendor: Vendor) -> String {
        match self {
            Method::Expand(_) => "expand.exe".into(),
            Method::SevenZip(_) => "7-Zip".into(),
            Method::CabExtract(_) => "cabextract".into(),
            Method::InnoExtract(_) => "innoextract".into(),
            Method::Docker => "Docker".into(),
            Method::Publisher => format!("{}'s own extraction, signature checked", vendor.make()),
        }
    }
}

/// What a file is, which decides who can open it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Cab,
    /// Lenovo's packs are Inno Setup installers.
    Inno,
    /// Dell's and HP's packs are self-extracting archives.
    SelfExtractor,
}

impl Format {
    pub fn of(vendor: Vendor, url: &str) -> Self {
        if url.to_ascii_lowercase().ends_with(".cab") {
            Format::Cab
        } else if vendor == Vendor::Lenovo {
            Format::Inno
        } else {
            Format::SelfExtractor
        }
    }
}

/// The ways to unpack `format` in the order to try them: nothing of the vendor runs while a program that
/// only reads the file, or a container, can do it. Whether Docker runs is asked when it is its turn:
/// a stopped one takes seconds to answer.
pub(super) fn methods(format: Format, unpack: Unpack, host: &dyn Host) -> Vec<Method> {
    let mut found = Vec::new();
    if unpack != Unpack::Docker {
        type Reader = (&'static str, fn(PathBuf) -> Method);
        let readers: &[Reader] = match format {
            Format::Cab => &[
                ("expand", Method::Expand),
                ("7z", Method::SevenZip),
                ("cabextract", Method::CabExtract),
            ],
            Format::Inno => &[("innoextract", Method::InnoExtract)],
            Format::SelfExtractor => &[("7z", Method::SevenZip)],
        };
        found.extend(
            readers
                .iter()
                .filter_map(|(program, method)| host.find(program).map(method)),
        );
    }
    if unpack != Unpack::Local {
        found.push(Method::Docker);
    }
    if unpack != Unpack::Docker && host.windows() && format != Format::Cab {
        found.push(Method::Publisher);
    }
    found
}

/// Why nothing could be tried, and what to install.
pub(super) fn nothing(format: Format, unpack: Unpack) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        match (unpack, format) {
            (Unpack::Docker, _) => "Docker does not run here, or not with Linux containers".to_string(),
            (_, Format::Inno) => "nothing here can unpack it: install innoextract or Docker".to_string(),
            _ => "nothing here can unpack it: install 7-Zip or Docker".to_string(),
        },
    )
}

/// `docker build` for the image with the tools (cached after the first run). `folder` gets its Dockerfile.
pub(super) fn docker_build(folder: &Path) -> io::Result<Invocation> {
    fs::create_dir_all(folder)?;
    fs::write(folder.join("Dockerfile"), DRIVERTOOLS_DOCKERFILE)?;
    Ok(Invocation {
        program: "docker".into(),
        args: ["build", "-q", "-t", DRIVERTOOLS_IMAGE, &folder.display().to_string()]
            .map(String::from)
            .into(),
    })
}

/// The container unpacks inside itself, where paths may be long, copies the result out and leaves the
/// number of files in `<file>.count`. It has no network.
fn docker_run(format: Format, file: &Path, out: &Path, name: &str) -> Invocation {
    let unpack = match format {
        Format::Cab => "cabextract -q -d /tmp/x /work/pack; src=/tmp/x",
        // Only descend when the Inno installer extracted a single top-level directory; keep siblings.
        Format::Inno => {
            "innoextract -s -d /tmp/x /work/pack; src=/tmp/x; \
[ \"$(ls -A /tmp/x | wc -l)\" -ne 1 ] || src=$(find /tmp/x -mindepth 1 -maxdepth 1 -type d); \
[ -n \"$src\" ] || src=/tmp/x"
        }
        Format::SelfExtractor => "7z x -y -bd -o/tmp/x /work/pack >/dev/null; src=/tmp/x",
    };
    let script = format!(
        "set -e; mkdir /tmp/x; {unpack}; \
find \"$src\" -mindepth 1 -maxdepth 1 -exec cp -a -t /out/ -- {{}} +; \
owner=$(stat -c '%u:%g' /out); [ \"$owner\" = '0:0' ] || chown -R \"$owner\" /out; chmod -R u+rwX /out; \
find \"$src\" -type f | wc -l > /count"
    );
    let mut args: Vec<String> = ["run", "--rm", "--network", "none", "--name", name]
        .map(String::from)
        .into();
    for (path, guest) in [
        (file.to_path_buf(), "/work/pack"),
        (out.to_path_buf(), "/out"),
        (count_file(file), "/count"),
    ] {
        args.extend(["-v".into(), docker_volume(&path, guest)]);
    }
    args.extend([DRIVERTOOLS_IMAGE.into(), "sh".into(), "-c".into(), script]);
    Invocation {
        program: "docker".into(),
        args,
    }
}

fn count_file(file: &Path) -> PathBuf {
    file.with_extension("count")
}

/// The call that unpacks `file` into the empty folder `out`.
pub(super) fn plan(method: &Method, vendor: Vendor, format: Format, file: &Path, out: &Path) -> Invocation {
    let (pack, dir) = (file.display().to_string(), out.display().to_string());
    let call = |program: &Path, args: Vec<String>| Invocation {
        program: program.to_path_buf(),
        args,
    };
    match method {
        Method::Expand(program) => call(program, vec![pack, "-F:*".into(), dir]),
        Method::SevenZip(program) => call(
            program,
            vec!["x".into(), "-y".into(), "-bd".into(), format!("-o{dir}"), pack],
        ),
        Method::CabExtract(program) => call(program, vec!["-q".into(), "-d".into(), dir, pack]),
        Method::InnoExtract(program) => call(program, vec!["-s".into(), "-d".into(), dir, pack]),
        Method::Docker => docker_run(format, file, out, &format!("rdt-drivers-{}", std::process::id())),
        Method::Publisher => call(
            file,
            match vendor {
                Vendor::Lenovo => vec![
                    "/VERYSILENT".into(),
                    "/SUPPRESSMSGBOXES".into(),
                    "/NORESTART".into(),
                    format!("/DIR={dir}"),
                    "/EXTRACT=YES".into(),
                ],
                // https://www.dell.com/support/kbdoc/000197955 (Driver Pack DUP)
                Vendor::Dell => vec!["/s".into(), format!("/e={dir}")],
                Vendor::Hp => vec!["/s".into(), "/e".into(), "/f".into(), dir],
            },
        ),
    }
}

/// Unpack `file` into the empty folder `out` with `method`.
pub(super) fn unpack(
    method: &Method,
    vendor: Vendor,
    format: Format,
    file: &Path,
    out: &Path,
    host: &dyn Host,
) -> io::Result<()> {
    match method {
        Method::Docker => {
            host.run(&docker_build(&file.with_extension("docker"))?)?;
            fs::write(count_file(file), "")?;
        }
        Method::Publisher => {
            let signer = host.signer(file)?;
            if !vendor.signers().iter().any(|name| name.eq_ignore_ascii_case(&signer)) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("not run: it is signed by '{signer}', not by {}", vendor.make()),
                ));
            }
        }
        _ => {}
    }
    host.run(&plan(method, vendor, format, file, out))?;
    match method {
        Method::Docker => {
            let told = fs::read_to_string(count_file(file))?;
            let arrived = count(out)?.0;
            if told.trim().parse() != Ok(arrived) {
                return Err(io::Error::other(format!(
                    "Docker unpacked {} files, but {arrived} arrived",
                    told.trim()
                )));
            }
        }
        Method::Publisher => settle(out, host, Duration::from_secs(3))?,
        Method::InnoExtract(_) => lift_single_folder(out)?,
        _ => {}
    }
    Ok(())
}

/// Files and bytes below `dir`.
fn count(dir: &Path) -> io::Result<(u64, u64)> {
    let mut sum = (0, 0);
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.is_dir() && !crate::mutation::is_link(&meta) {
                folders.push(entry.path());
            } else {
                sum = (sum.0 + 1, sum.1 + meta.len());
            }
        }
    }
    Ok(sum)
}

/// A self-extractor can end before its helper process has written everything: wait until nothing changes.
fn settle(out: &Path, host: &dyn Host, pause: Duration) -> io::Result<()> {
    let mut before = None;
    loop {
        let now = count(out)?;
        if before == Some(now) {
            return Ok(());
        }
        before = Some(now);
        if host.cancelled() {
            return Err(interrupted());
        }
        std::thread::sleep(pause);
    }
}

/// innoextract puts everything into one folder named after a variable of the installer: that one is no
/// part of the pack.
fn lift_single_folder(out: &Path) -> io::Result<()> {
    let entries: Vec<PathBuf> = fs::read_dir(out)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<io::Result<_>>()?;
    let [only] = entries.as_slice() else { return Ok(()) };
    if !fs::symlink_metadata(only)?.is_dir() {
        return Ok(());
    }
    // Its content can hold a folder of the same name.
    let aside = out.join(".rdt-lift");
    fs::rename(only, &aside)?;
    for entry in fs::read_dir(&aside)? {
        let entry = entry?;
        fs::rename(entry.path(), out.join(entry.file_name()))?;
    }
    fs::remove_dir(&aside)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fake;
    use super::*;

    fn names(format: Format, unpack: Unpack, host: &Fake) -> Vec<String> {
        methods(format, unpack, host)
            .iter()
            .filter(|method| **method != Method::Docker || host.docker())
            .map(|method| method.name(Vendor::Lenovo))
            .collect()
    }

    #[test]
    fn a_reader_goes_before_docker_and_docker_before_running_the_pack() {
        let own = "Lenovo's own extraction, signature checked";
        let all = Fake::with(&["expand", "7z", "innoextract"], true, true);
        assert_eq!(
            names(Format::Cab, Unpack::Auto, &all),
            ["expand.exe", "7-Zip", "Docker"]
        );
        assert_eq!(names(Format::Inno, Unpack::Auto, &all), ["innoextract", "Docker", own]);
        assert_eq!(names(Format::SelfExtractor, Unpack::Docker, &all), ["Docker"]);
        let bare = Fake::with(&[], true, true);
        assert_eq!(names(Format::Inno, Unpack::Auto, &bare), ["Docker", own]);
        assert_eq!(names(Format::Inno, Unpack::Local, &bare), [own]);
        // Nothing of the vendor runs outside Windows.
        let linux = Fake::with(&[], true, false);
        assert_eq!(names(Format::SelfExtractor, Unpack::Auto, &linux), ["Docker"]);
        let nothing = Fake::with(&[], false, false);
        for unpack in [Unpack::Auto, Unpack::Docker, Unpack::Local] {
            assert!(names(Format::Inno, unpack, &nothing).is_empty());
        }
    }

    #[test]
    fn each_vendor_is_unpacked_silently_into_the_folder() {
        let (file, out) = (Path::new("pack.exe"), Path::new("out"));
        let args = |method: &Method, vendor, format| plan(method, vendor, format, file, out).args.join(" ");
        let own = &Method::Publisher;
        assert_eq!(
            args(own, Vendor::Lenovo, Format::Inno),
            "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=out /EXTRACT=YES"
        );
        assert_eq!(args(own, Vendor::Dell, Format::SelfExtractor), "/s /e=out");
        assert_eq!(args(own, Vendor::Hp, Format::SelfExtractor), "/s /e /f out");
        assert_eq!(
            args(&Method::Expand("expand".into()), Vendor::Dell, Format::Cab),
            "pack.exe -F:* out"
        );
        assert_eq!(
            args(&Method::SevenZip("7z".into()), Vendor::Hp, Format::SelfExtractor),
            "x -y -bd -oout pack.exe"
        );
        for (format, tool) in [
            (Format::Inno, "innoextract"),
            (Format::Cab, "cabextract"),
            (Format::SelfExtractor, "7z x"),
        ] {
            let call = plan(&Method::Docker, Vendor::Dell, format, file, out);
            let script = call.args.last().unwrap();
            assert!(script.contains(tool), "{script}");
            assert!(call.args.windows(2).any(|pair| pair == ["--network", "none"]));
            assert!(script.contains("chown -R \"$owner\" /out; chmod -R u+rwX /out"));
        }
    }

    #[test]
    fn a_pack_with_another_signature_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pack.exe");
        for signer in [None, Some("Example Ltd."), Some("Dell Technologies Inc. Example")] {
            let host = Fake {
                signer: signer.map(String::from),
                ..Fake::with(&[], false, true)
            };
            let result = unpack(
                &Method::Publisher,
                Vendor::Dell,
                Format::SelfExtractor,
                &file,
                dir.path(),
                &host,
            );
            assert!(result.is_err());
            assert!(host.calls.borrow().is_empty());
        }
    }

    #[test]
    fn only_a_single_top_folder_is_lifted() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        fs::create_dir_all(out.join("app/app")).unwrap();
        fs::write(out.join("app/app/a.inf"), "x").unwrap();
        fs::write(out.join("app/readme.txt"), "x").unwrap();
        lift_single_folder(out).unwrap();
        assert!(out.join("app/a.inf").is_file() && out.join("readme.txt").is_file());
        lift_single_folder(out).unwrap();
        assert!(out.join("app/a.inf").is_file());
    }
}
