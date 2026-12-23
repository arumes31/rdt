//! Samba for the agent's share: read-only, encrypted, one account.

use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use super::boot::SHARE_NAME;
use super::store::PRIVATE;

pub const USER: &str = "rdt-site";

pub fn config(state: &Path, interface: &str) -> String {
    let own = state.join(PRIVATE).join("samba");
    let own = own.display();
    format!(
        "# Written by rdt-anywhere at every start.
[global]
server role = standalone server
workgroup = WORKGROUP
map to guest = never
server min protocol = SMB3_11
smb encrypt = required
interfaces = lo {interface}
bind interfaces only = yes
disable netbios = yes
smb ports = 445
load printers = no
printing = bsd
disable spoolss = yes
passdb backend = tdbsam:{own}/passdb.tdb
private dir = {own}
state directory = {own}
cache directory = {own}
lock directory = {own}
pid directory = {own}
log level = 1
use sendfile = no
aio read size = 1

[{SHARE_NAME}]
path = {}
read only = yes
browseable = no
guest ok = no
valid users = {USER}
follow symlinks = no
wide links = no
hide dot files = no
",
        state.join("share").display()
    )
}

fn check(what: &str, output: io::Result<std::process::Output>) -> io::Result<()> {
    let output = output.map_err(|e| io::Error::new(e.kind(), format!("{what}: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(io::Error::other(format!("{what}: {text}")))
}

/// Create the account, write the configuration and start Samba as a child.
pub fn start(state: &Path, interface: &str, password: &str) -> io::Result<Child> {
    let own = state.join(PRIVATE).join("samba");
    crate::util::private_dir(&own)?;
    let file = own.join("smb.conf");
    std::fs::write(&file, config(state, interface))?;
    let known = Command::new("id").arg("-u").arg(USER).output();
    if !known.is_ok_and(|o| o.status.success()) {
        let add = Command::new("useradd")
            .args(["--system", "--no-create-home", "--shell", "/usr/sbin/nologin", USER])
            .output();
        check("useradd", add)?;
    }
    let mut child = Command::new("smbpasswd")
        .arg("-c")
        .arg(&file)
        .args(["-s", "-a", USER])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("smbpasswd (package samba): {e}")))?;
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(format!("{password}\n{password}\n").as_bytes())?;
    check("smbpasswd", child.wait_with_output())?;
    let mut smbd = Command::new("smbd");
    smbd.args(["--foreground", "--no-process-group", "--debug-stdout"])
        .arg(format!("--configfile={}", file.display()))
        .stdin(Stdio::null());
    // When Samba ends, it signals its whole group: the agent must not be in it.
    crate::util::own_group(&mut smbd);
    smbd.spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("smbd (package samba): {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_share_is_read_only_and_encrypted() {
        let text = config(Path::new("/var/lib/rdt-anywhere"), "eth0");
        for line in [
            "smb encrypt = required",
            "interfaces = lo eth0",
            "[Deploy$]",
            "read only = yes",
            "guest ok = no",
            "valid users = rdt-site",
            "follow symlinks = no",
        ] {
            assert!(text.lines().any(|l| l == line), "{line}");
        }
        assert!(text.contains("share\n"));
    }
}
