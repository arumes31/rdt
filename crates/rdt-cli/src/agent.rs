//! `rdt agent join`, `rdt agent run` and `rdt service install`.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rdt_agent::site::config::{default_state, join, parse_range, Settings};
use rdt_agent::site::{service, update, Agent, Tools};
use rdt_agent::util::unit_word;

const ENV_FILE: &str = "/etc/rdt/anywhere.env";
const AGENT_UNIT: &str = update::SERVICE;
const SERVER_UNIT: &str = "rdt-server";
const PACKAGE_UNITS: [&str; 4] = ["smbd", "nmbd", "samba-ad-dc", "kea-dhcp4-server"];

fn fail(error: impl std::fmt::Display) -> ExitCode {
    eprintln!("rdt: {error}");
    ExitCode::FAILURE
}

/// The settings file of an agent. Every line names its default.
fn env_file(dhcp: &str, range: Option<&str>, interface: Option<&str>) -> String {
    let line = |name: &str, value: Option<&str>, example: &str| match value {
        Some(value) => format!("{name}={value}\n"),
        None => format!("#{name}={example}\n"),
    };
    format!(
        "# Settings of the rdt-anywhere agent. Restart it after a change: systemctl restart {AGENT_UNIT}\n\
         # on: assign addresses, unless another DHCP server answers. proxy: only add the boot information. off: neither.\n\
         RDT_AGENT_DHCP={dhcp}\n{}{}{}{}\
         # no: never keep the administrator password here, whatever the page \"Sites\" says.\n#RDT_AGENT_KEEP_ADMIN_PASSWORD=yes\n\
         # signed: take only updates that the RDT project signed. off: never update by itself.\n#RDT_AGENT_UPDATE=any\n",
        line("RDT_AGENT_DHCP_RANGE", range, "10.20.0.100-10.20.0.199"),
        line("RDT_AGENT_DHCP_ROUTER", None, "10.20.0.1"),
        line("RDT_AGENT_DHCP_DNS", None, "10.20.0.1"),
        line("RDT_AGENT_INTERFACE", interface, "eth0"),
    )
}

/// The settings file with the values given now. What the site decided for itself stays, and is returned.
fn keep_env(old: &str, chosen: &[(&str, &str)]) -> (String, Vec<String>) {
    let mut left = chosen.to_vec();
    let (mut text, mut kept) = (String::new(), Vec::new());
    for line in old.lines() {
        let name = line.split_once('=').map_or("", |(name, _)| name.trim());
        if chosen.iter().any(|(new, _)| *new == name) {
            if let Some(at) = left.iter().position(|(new, _)| *new == name) {
                text.push_str(&format!("{name}={}\n", left.remove(at).1));
            }
            continue;
        }
        if name.starts_with("RDT_AGENT_") {
            kept.push(line.trim().to_string());
        }
        text.push_str(&format!("{line}\n"));
    }
    for (name, value) in left {
        text.push_str(&format!("{name}={value}\n"));
    }
    (text, kept)
}

/// Write the settings of an agent that joined. An agent that joins again keeps the others it has.
fn write_env(dhcp: Option<&str>, range: Option<&str>, interface: Option<&str>) -> std::io::Result<()> {
    let file = Path::new(ENV_FILE);
    let text = match std::fs::read_to_string(file) {
        Ok(old) => {
            let chosen: Vec<(&str, &str)> = [
                ("RDT_AGENT_DHCP", dhcp),
                ("RDT_AGENT_DHCP_RANGE", range),
                ("RDT_AGENT_INTERFACE", interface),
            ]
            .into_iter()
            .filter_map(|(name, value)| Some((name, value?)))
            .collect();
            let (text, kept) = keep_env(&old, &chosen);
            if !kept.is_empty() {
                println!("kept from the settings of this device: {}", kept.join(", "));
            }
            text
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => env_file(dhcp.unwrap_or("on"), range, interface),
        Err(error) => return Err(error),
    };
    std::fs::create_dir_all("/etc/rdt")?;
    rdt_share::mutation::write_atomic(file, text.as_bytes())
}

/// Where the agent keeps its files: as given, or as the service finds it in the settings file.
fn state_folder(state: Option<&str>) -> PathBuf {
    let set = |text: &str| {
        let value = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("RDT_AGENT_STATE="))
            .next_back()?;
        Some(PathBuf::from(value.trim().trim_matches(['"', '\''])))
    };
    state
        .map(PathBuf::from)
        .or_else(|| set(&std::fs::read_to_string(ENV_FILE).ok()?))
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(default_state)
}

pub(super) fn agent_join(
    master: Option<&str>,
    code: Option<&str>,
    state: Option<&str>,
    dhcp: Option<&str>,
    range: Option<&str>,
    interface: Option<&str>,
    force: bool,
) -> ExitCode {
    let (Some(master), Some(code)) = (master, code) else {
        return fail("agent join needs --master <server> and --code <code from the page \"Sites\">");
    };
    if let Some(Err(error)) = range.map(parse_range) {
        return fail(error);
    }
    if dhcp.is_some_and(|dhcp| !["on", "proxy", "off"].contains(&dhcp)) {
        return fail("--dhcp is on, proxy or off");
    }
    let state = state_folder(state);
    let membership = match join(&state, master, code, force) {
        Ok(membership) => membership,
        Err(error) => return fail(format!("cannot join {master}: {error}")),
    };
    println!("joined {} as site '{}'", membership.master, membership.name);
    println!("an administrator must approve this agent there, on the page Sites");
    if cfg!(target_os = "linux") {
        match write_env(dhcp, range, interface) {
            Ok(()) => println!("settings: {ENV_FILE}"),
            Err(error) => return fail(format!("{ENV_FILE}: {error}")),
        }
        println!("next: sudo rdt service install agent");
    } else {
        println!("next: rdt agent run");
    }
    ExitCode::SUCCESS
}

pub(super) fn agent_run(state: Option<&str>) -> ExitCode {
    let stop = Arc::new(AtomicBool::new(false));
    let settings = match Settings::from_env(state.map(PathBuf::from)) {
        Ok(settings) => settings,
        Err(error) => return fail(error),
    };
    let bind = std::net::SocketAddr::from(([0, 0, 0, 0], settings.port));
    let agent = match Agent::open(settings, Tools::default(), stop.clone()) {
        Ok(agent) => agent,
        Err(error) => return fail(error),
    };
    let address = match agent.start(bind) {
        Ok(address) => address,
        Err(error) => return fail(error),
    };
    println!(
        "rdt-anywhere: site '{}', master {}, PCs connect to port {}",
        agent.membership.name,
        agent.membership.master,
        address.port()
    );
    if cfg!(target_os = "linux") {
        service::start(&agent);
    } else {
        println!("rdt-anywhere: TFTP, DHCP and the share need Linux. Only the files are kept here.");
    }
    // After an update, the service starts the new program.
    while !progress::interrupted() && !agent.update.restarting() {
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    stop.store(true, Ordering::Relaxed);
    // Let Kea and Samba end first.
    std::thread::sleep(std::time::Duration::from_secs(3));
    ExitCode::SUCCESS
}

/// The old program checks whether the new one reports. Run by a timer while an update is on trial.
pub(super) fn agent_guard(state: Option<&str>) -> ExitCode {
    let state = state_folder(state);
    match update::guard(&state, &update::Systemd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(error),
    }
}

fn unit(description: &str, command: &str, env_file: Option<&str>) -> String {
    let environment = env_file
        .map(|file| format!("EnvironmentFile=-{file}\n"))
        .unwrap_or_default();
    format!(
        "[Unit]\nDescription={description}\nAfter=network-online.target\nWants=network-online.target\n\n\
         [Service]\n{environment}ExecStart={command}\nRestart=always\nRestartSec=5\n\n\
         [Install]\nWantedBy=multi-user.target\n"
    )
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Starts with Windows, runs as SYSTEM, and starts again a minute after a failure.
fn task(program: &str, arguments: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><BootTrigger><Enabled>true</Enabled></BootTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
    <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>
"#,
        xml(program),
        xml(arguments)
    )
}

fn run(program: &str, arguments: &[&str]) -> Result<(), String> {
    match std::process::Command::new(program).args(arguments).output() {
        Ok(done) if done.status.success() => Ok(()),
        Ok(done) => {
            let text = [done.stdout, done.stderr].concat();
            Err(format!("{program}: {}", String::from_utf8_lossy(&text).trim()))
        }
        Err(error) => Err(format!("{program}: {error}")),
    }
}

fn install_unit(name: &str, text: &str, print: bool) -> ExitCode {
    if print {
        print!("{text}");
        return ExitCode::SUCCESS;
    }
    let path = format!("/etc/systemd/system/{name}.service");
    let done = rdt_share::mutation::write_atomic(Path::new(&path), text.as_bytes())
        .map_err(|e| format!("{path}: {e}"))
        .and_then(|()| run("systemctl", &["daemon-reload"]))
        .and_then(|()| {
            if name == AGENT_UNIT {
                // The packages start their own servers on the same ports. The agent starts these programs itself.
                for other in PACKAGE_UNITS
                    .iter()
                    .filter(|other| run("systemctl", &["cat", other]).is_ok())
                {
                    println!("turned off: {other}, the agent takes its place");
                    run("systemctl", &["disable", "--now", other])?;
                }
            }
            run("systemctl", &["enable", name])
        })
        .and_then(|()| run("systemctl", &["restart", name]));
    match done {
        Ok(()) => {
            println!("{name} runs now and starts with the computer. Its log: journalctl -u {name}");
            ExitCode::SUCCESS
        }
        Err(error) => fail(error),
    }
}

fn absolute(path: &str) -> Result<String, String> {
    std::path::absolute(path)
        .map(|p| p.display().to_string())
        .map_err(|e| format!("{path}: {e}"))
}

pub(super) fn service_agent(state: Option<&str>, print: bool) -> ExitCode {
    if !cfg!(target_os = "linux") && !print {
        return fail("rdt-anywhere runs as a service on Linux only");
    }
    let program = match std::env::current_exe() {
        Ok(path) => unit_word(&path.display().to_string()),
        Err(error) => return fail(error),
    };
    let state = match state.map(absolute).transpose() {
        Ok(state) => state.map(|s| format!(" --state {}", unit_word(&s))).unwrap_or_default(),
        Err(error) => return fail(error),
    };
    let text = unit(
        "rdt-anywhere agent",
        &format!("{program} agent run{state}"),
        Some(ENV_FILE),
    );
    install_unit(AGENT_UNIT, &text, print)
}

pub(super) fn service_server(share: &str, bind: Option<&str>, env_file: Option<&str>, print: bool) -> ExitCode {
    let paths = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|program| Ok((program, absolute(share)?, env_file.map(absolute).transpose()?)));
    let (program, share, env_file) = match paths {
        Ok(paths) => paths,
        Err(error) => return fail(error),
    };
    let program = program.display().to_string();
    let mut words = vec!["serve".to_string(), share];
    for (name, value) in [("--bind", bind.map(str::to_string)), ("--env-file", env_file)] {
        words.extend(value.into_iter().flat_map(|v| [name.to_string(), v]));
    }
    if !cfg!(windows) {
        let quoted: Vec<String> = std::iter::once(&program).chain(&words).map(|w| unit_word(w)).collect();
        return install_unit(SERVER_UNIT, &unit("RDT server", &quoted.join(" "), None), print);
    }
    let arguments: Vec<String> = words
        .iter()
        .map(|w| format!("\"{}\"", w.trim_end_matches('\\')))
        .collect();
    let text = task(&program, &arguments.join(" "));
    if print {
        print!("{text}");
        return ExitCode::SUCCESS;
    }
    let install = || -> Result<(), String> {
        let folder = tempfile::tempdir().map_err(|e| e.to_string())?;
        let file = folder.path().join("task.xml");
        let wide: Vec<u8> = std::iter::once(0xfeffu16)
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        std::fs::write(&file, wide).map_err(|e| e.to_string())?;
        // A server that runs already would go on with its old settings: the task never starts twice.
        if run("schtasks.exe", &["/End", "/TN", SERVER_UNIT]).is_ok() {
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        run(
            "schtasks.exe",
            &["/Create", "/TN", SERVER_UNIT, "/XML", &file.display().to_string(), "/F"],
        )?;
        run("schtasks.exe", &["/Run", "/TN", SERVER_UNIT])
    };
    match install() {
        Ok(()) => {
            println!("The task '{SERVER_UNIT}' runs now and starts with Windows.");
            ExitCode::SUCCESS
        }
        Err(error) => fail(format!("{error} (run this as an administrator)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_file_is_what_the_agent_reads() {
        let text = env_file("on", Some("10.20.0.100-10.20.0.199"), None);
        let settings = Settings::read(None, |name| {
            text.lines()
                .filter(|l| !l.starts_with('#'))
                .filter_map(|l| l.split_once('='))
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        })
        .unwrap();
        assert!(settings.range.is_some() && settings.interface.is_none());
        assert!(!settings.never_keep_password);
    }

    #[test]
    fn an_agent_that_joins_again_keeps_what_the_site_decided() {
        let old = "# mine\nRDT_AGENT_DHCP=on\n#RDT_AGENT_DHCP_RANGE=x\nRDT_AGENT_KEEP_ADMIN_PASSWORD=no\nRDT_AGENT_DHCP_ROUTER=10.20.0.9\nRDT_AGENT_DHCP=off\n";
        let chosen = [("RDT_AGENT_DHCP", "proxy"), ("RDT_AGENT_INTERFACE", "eth1")];
        let (text, kept) = keep_env(old, &chosen);
        assert_eq!(
            text,
            "# mine\nRDT_AGENT_DHCP=proxy\n#RDT_AGENT_DHCP_RANGE=x\nRDT_AGENT_KEEP_ADMIN_PASSWORD=no\nRDT_AGENT_DHCP_ROUTER=10.20.0.9\nRDT_AGENT_INTERFACE=eth1\n"
        );
        assert_eq!(
            kept,
            ["RDT_AGENT_KEEP_ADMIN_PASSWORD=no", "RDT_AGENT_DHCP_ROUTER=10.20.0.9"]
        );
        assert_eq!(keep_env(old, &[]).1.len(), 4);
    }

    #[test]
    fn a_service_starts_again_and_keeps_odd_paths_whole() {
        let text = unit("X", &unit_word(r"/opt/my $rdt 100%/rdt"), Some(ENV_FILE));
        assert!(text.contains("ExecStart=\"/opt/my $$rdt 100%%/rdt\"\nRestart=always"));
        assert!(text.contains("EnvironmentFile=-/etc/rdt/anywhere.env\n"));
        let text = task(r"C:\R&D\rdt.exe", "\"serve\" \"D:\\Deploy\"");
        assert!(text.contains(r"<Command>C:\R&amp;D\rdt.exe</Command>"));
        assert!(text.contains("<Arguments>&quot;serve&quot; &quot;D:\\Deploy&quot;</Arguments>"));
        assert!(text.contains("<RestartOnFailure>"));
    }
}
