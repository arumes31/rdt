//! `rdt program key`, `sign` and `check`: the signatures that agents ask for before they update themselves.

use super::*;

use rdt_agent::release::{self, SIGNATURE};

fn done(result: std::io::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rdt: {error}");
            ExitCode::FAILURE
        }
    }
}

fn named(path: &str) -> impl Fn(std::io::Error) -> std::io::Error + '_ {
    move |error| std::io::Error::new(error.kind(), format!("{path}: {error}"))
}

/// Make a release key. The file is the private half and never replaces another one.
pub(super) fn program_key(file: &str) -> ExitCode {
    let make = || {
        let (private, public) = release::new_pair()?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut out = options.open(file).map_err(named(file))?;
        std::io::Write::write_all(&mut out, format!("{private}\n").as_bytes()).map_err(named(file))?;
        println!("private key: {file}");
        println!(
            "Keep it in a safe place and out of every repository. Whoever has it can sign programs for all agents."
        );
        println!("public key, one line for crates/rdt-agent/release-keys.txt:");
        println!("{public}");
        Ok(())
    };
    done(make())
}

pub(super) fn program_sign(program: &str, key: Option<&str>, version: Option<&str>) -> ExitCode {
    let sign = || {
        let (Some(key), Some(version)) = (key, version) else {
            return Err(std::io::Error::other(
                "program sign needs --key <private key file> and --release <version>",
            ));
        };
        let private = std::fs::read_to_string(key).map_err(named(key))?;
        let signature = release::sign(Path::new(program), &private, version)?;
        let file = release::write(Path::new(program), &signature).map_err(named(program))?;
        println!(
            "{}: version {} for {}",
            file.display(),
            signature.version,
            signature.machine
        );
        Ok(())
    };
    done(sign())
}

/// Whether the agents of this version of rdt would take the program.
pub(super) fn program_check(program: &str) -> ExitCode {
    let check = || {
        let path = Path::new(program);
        let signature =
            release::read(path)?.ok_or_else(|| std::io::Error::other(format!("there is no {program}{SIGNATURE}")))?;
        let (_, hash) = rdt_agent::util::hash_file(path).map_err(named(program))?;
        signature
            .check(&release::keys(), &signature.machine, &hash)
            .map_err(|why| std::io::Error::other(format!("{program}: {why}")))?;
        println!(
            "{program}: version {} for {}, signed with the release key",
            signature.version, signature.machine
        );
        Ok(())
    };
    done(check())
}
