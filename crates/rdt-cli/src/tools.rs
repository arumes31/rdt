//! Commands that look after a share: `check`, `doctor`, `storage`, `cleanup`, `backup`, `restore` and
//! `import mdt`. The work is done in `rdt_share::tools`; this reads the arguments and prints.
//!
//! Exit codes: 0 fine, 1 errors found or failed, 2 wrong usage, 130 interrupted.

use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rdt_share::mutation::ShareLock;
use rdt_share::progress;
use rdt_share::tools::backup::JOBS;
use rdt_share::tools::storage::Folder;
use rdt_share::tools::{
    archive, backup, cases, catalog::Catalog, check, count, doctor, lint, mdt, mdt_copy, restore, share_root,
    size_text, stamp, storage, to_json, walk, Finding, Severity, Watch,
};

const USAGE: u8 = 2;
/// Lines of one list on the screen. `--json` has all of them.
const SHOWN: usize = 40;

pub const HELP: [&str; 13] = [
    "rdt check <share-dir> [--cases <cases.json>] [--json]   (rules, sequences and references; exit code 1 on errors)",
    "rdt check rules   (the rules for the order of steps, with their IDs)",
    "rdt doctor <share-dir> [--account <domain\\user>] [--no-rights] [--json]   (check, and the files, scripts and permissions)",
    "rdt storage <share-dir> [--duplicates] [--json]   (what takes the space, and what nothing uses)",
    "rdt cleanup <share-dir> [--idle-hours 24] [--yes]   (move unused content to the archive; lists only without --yes)",
    "rdt cleanup list <share-dir>",
    "rdt cleanup restore <share-dir> <archive-id>",
    "rdt cleanup purge <share-dir> --older-than <days> [--yes]   (delete from the archive for good)",
    "rdt backup <share-dir> <file.zip|folder> [--content] [--keep <n>]   (holds passwords)",
    "rdt restore <file.zip> <share-dir> [--yes]   (lists only without --yes)",
    "rdt import mdt <mdt-share> <share-dir> [--json]   (what comes over, and what does not)",
    "rdt import mdt <mdt-share> <share-dir> --yes [--only <kind,kind>] [--item <id>]... [--deploy-root <\\\\server\\share>] [--replace]",
    "                kinds: applications, systems, drivers, packages, sequences, profiles, rules, scripts",
];

struct Args {
    words: Vec<String>,
    values: Vec<(String, String)>,
    switches: Vec<String>,
}

impl Args {
    fn parse(args: &[String], values: &[&str], switches: &[&str]) -> Result<Self, String> {
        let mut parsed = Args {
            words: Vec::new(),
            values: Vec::new(),
            switches: Vec::new(),
        };
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            if switches.contains(&arg.as_str()) {
                parsed.switches.push(arg.clone());
            } else if values.contains(&arg.as_str()) {
                let value = rest
                    .next()
                    .filter(|v| !v.trim().is_empty() && !v.starts_with("--"))
                    .ok_or_else(|| format!("{arg} requires a value"))?;
                if arg != "--item" && parsed.values.iter().any(|(name, _)| name == arg) {
                    return Err(format!("duplicate flag {arg}"));
                }
                parsed.values.push((arg.clone(), value.clone()));
            } else if arg.starts_with("--") {
                return Err(format!("flag {arg} does not apply to this command"));
            } else {
                parsed.words.push(arg.clone());
            }
        }
        Ok(parsed)
    }

    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn number(&self, name: &str) -> Result<Option<u64>, String> {
        self.value(name)
            .map(|v| v.parse().map_err(|_| format!("{name}: '{v}' is not a whole number")))
            .transpose()
    }
}

enum Failure {
    Usage(String),
    Failed(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Failure::Failed(error)
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::Usage(message)
    }
}

type Outcome = Result<ExitCode, Failure>;

/// Run one of these commands. `None`: the arguments are another command.
pub fn run(args: &[String]) -> Option<ExitCode> {
    let command = args.first()?.as_str();
    let rest = &args[1..];
    let (values, switches): (&[&str], &[&str]) = match command {
        "check" => (&["--cases"], &["--json"]),
        "doctor" => (&["--account"], &["--json", "--no-rights"]),
        "storage" => (&[], &["--json", "--duplicates"]),
        "cleanup" => (&["--idle-hours", "--older-than"], &["--yes"]),
        "backup" => (&["--keep"], &["--content"]),
        "restore" => (&[], &["--yes"]),
        "import" => (
            &["--only", "--item", "--deploy-root"],
            &["--json", "--yes", "--replace"],
        ),
        _ => return None,
    };
    let result = Args::parse(rest, values, switches)
        .map_err(Failure::Usage)
        .and_then(|args| {
            ctrlc::set_handler(progress::interrupt).map_err(io::Error::other)?;
            match command {
                "check" => run_check(&args),
                "doctor" => run_doctor(&args),
                "storage" => run_storage(&args),
                "cleanup" => run_cleanup(&args),
                "backup" => run_backup(&args),
                "restore" => run_restore(&args),
                _ => run_import(&args),
            }
        });
    Some(match result {
        Ok(code) => code,
        Err(Failure::Usage(message)) => {
            eprintln!("rdt: {message}");
            for line in HELP.iter().filter(|l| l.starts_with(&format!("rdt {command} "))) {
                eprintln!("usage: {line}");
            }
            ExitCode::from(USAGE)
        }
        Err(Failure::Failed(error)) if progress::interrupted() || error.kind() == io::ErrorKind::Interrupted => {
            eprintln!(
                "rdt: interrupted.{}",
                match command {
                    "cleanup" | "restore" | "import" => " The same command goes on where it stopped.",
                    "backup" => " No backup was made.",
                    _ => "",
                }
            );
            ExitCode::from(130)
        }
        Err(Failure::Failed(error)) => {
            eprintln!("rdt: {command} failed: {error}");
            ExitCode::FAILURE
        }
    })
}

fn usage<T>(message: &str) -> Result<T, Failure> {
    Err(Failure::Usage(message.to_string()))
}

/// Do `work` and tell on stderr every few seconds how far it is.
fn watched<T>(work: impl FnOnce(&Watch) -> io::Result<T>) -> io::Result<T> {
    let watch = Arc::new(Watch::default());
    let done = Arc::new(AtomicBool::new(false));
    let (looking, ended) = (watch.clone(), done.clone());
    let printer = std::thread::spawn(move || {
        let mut ticks = 0u32;
        while !ended.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
            ticks += 1;
            if ticks.is_multiple_of(30) {
                let at = looking.progress();
                // Bytes, or a count of folders.
                let far = match (at.total, at.done) {
                    (0, 0) => String::new(),
                    (0, folders) => format!(", {folders} folders"),
                    (total, done) => format!(", {}%", done.min(total) * 100 / total),
                };
                eprintln!("rdt: {}{far}", at.step);
            }
        }
    });
    let result = work(&watch);
    done.store(true, Ordering::Relaxed);
    let _ = printer.join();
    result
}

fn print_findings(findings: &[Finding]) {
    for finding in findings {
        let word = match finding.severity {
            Severity::Error => "ERROR",
            Severity::Warn => "WARN ",
            Severity::Info => "INFO ",
        };
        println!("{word} {}: {} [{}]", finding.place, finding.message, finding.id);
        if !finding.fix.is_empty() {
            println!("      {}", finding.fix);
        }
    }
    println!(
        "{} error(s), {} warning(s)",
        count(findings, Severity::Error),
        count(findings, Severity::Warn)
    );
}

fn verdict(errors: usize) -> Outcome {
    Ok(if errors == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn run_check(args: &Args) -> Outcome {
    let [share] = args.words.as_slice() else {
        return usage("name the share to check");
    };
    if share == "rules" && !Path::new(share).is_dir() {
        for rule in lint::RULES {
            let severity = if rule.severity == Severity::Error {
                "error"
            } else {
                "warning"
            };
            println!("{} ({severity}): {}\n  {}", rule.id, rule.title, rule.explanation);
        }
        return Ok(ExitCode::SUCCESS);
    }
    // A wrong path or a damaged file of test cases is a mistake of the caller, not of the rules.
    let root = share_root(Path::new(share)).map_err(|e| e.to_string())?;
    let cases = match args.value("--cases") {
        Some(file) => cases::load(Path::new(file)).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let findings = check::check(&root, &cases)?;
    if args.has("--json") {
        println!("{}", to_json(&findings)?);
    } else {
        print_findings(&findings);
        if !cases.is_empty() {
            let failed: std::collections::BTreeSet<_> = findings
                .iter()
                .filter(|f| f.id == "case-failed")
                .map(|f| &f.place)
                .collect();
            println!("{} of {} test case(s) passed", cases.len() - failed.len(), cases.len());
        }
    }
    verdict(count(&findings, Severity::Error))
}

fn run_doctor(args: &Args) -> Outcome {
    let [share] = args.words.as_slice() else {
        return usage("name the share to examine");
    };
    let root = share_root(Path::new(share)).map_err(|e| e.to_string())?;
    let options = doctor::Options {
        account: args.value("--account").unwrap_or_default().to_string(),
        skip_rights: args.has("--no-rights"),
    };
    let found = watched(|watch| doctor::examine(&root, &options, watch))?;
    if args.has("--json") {
        println!("{}", to_json(&found)?);
    } else {
        print_findings(&found.findings);
        println!("{} file(s) looked at", found.files);
        if !found.account.is_empty() {
            println!(
                "permissions checked for the account the PCs use: those of the files, not of the network share itself"
            );
        }
    }
    verdict(found.errors)
}

fn print_folders(title: &str, folders: &[Folder]) {
    println!("\n{title}");
    for folder in folders.iter().take(SHOWN) {
        println!(
            "{:>10}  {:>8} file(s)  {}",
            size_text(folder.bytes),
            folder.files,
            folder.path
        );
    }
}

fn more(count: usize) {
    if count > SHOWN {
        println!("            and {} more, see --json", count - SHOWN);
    }
}

fn run_storage(args: &Args) -> Outcome {
    let [share] = args.words.as_slice() else {
        return usage("name the share");
    };
    let root = share_root(Path::new(share)).map_err(|e| e.to_string())?;
    let report = watched(|watch| {
        watch.begin("Reading the folders", 0);
        let inventory = walk::walk(&root, watch, None)?;
        storage::report(
            &root,
            &Catalog::load(&root)?,
            &inventory,
            args.has("--duplicates"),
            watch,
        )
    })?;
    if args.has("--json") {
        println!("{}", to_json(&report)?);
        return Ok(ExitCode::SUCCESS);
    }
    println!("{} in {} file(s)", size_text(report.bytes), report.files);
    print_folders("By folder", &report.tops);
    print_folders("Largest content", &report.largest);
    print_folders("Largest files", &report.largest_files);
    let unused: u64 = report.unused.iter().map(|u| u.bytes).sum();
    println!(
        "\nUnused: {} ('rdt cleanup' moves it to the archive)",
        size_text(unused)
    );
    for item in report.unused.iter().take(SHOWN) {
        println!("{:>10}  {}\n            {}", size_text(item.bytes), item.path, item.why);
    }
    more(report.unused.len());
    if !report.idle.is_empty() {
        println!("\nIn the catalog, but used by nothing");
        for item in report.idle.iter().take(SHOWN) {
            println!(
                "{:>10}  {} '{}', {}\n            {}",
                size_text(item.bytes),
                item.kind,
                item.name,
                item.path,
                item.why
            );
        }
        more(report.idle.len());
    }
    if let Some(duplicates) = &report.duplicates {
        println!("\nSame content more than once");
        for item in duplicates.iter().take(SHOWN) {
            println!("{:>10}  {}", size_text(item.bytes), item.paths.join("\n            "));
        }
        more(duplicates.len());
    }
    for note in &report.notes {
        println!("note: {note}");
    }
    Ok(ExitCode::SUCCESS)
}

fn print_outcome(done: &archive::Outcome, verb: &str) -> Outcome {
    for item in &done.moved {
        println!("{verb} {:>10}  {}", size_text(item.bytes), item.path);
    }
    for problem in &done.problems {
        eprintln!("rdt: {problem}");
    }
    verdict(done.problems.len())
}

fn run_cleanup(args: &Args) -> Outcome {
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let yes = args.has("--yes");
    match words[..] {
        ["list", share] => {
            for archive in archive::list(Path::new(share))? {
                println!(
                    "{}  {:>10}  {} item(s)",
                    archive.id,
                    size_text(archive.bytes()),
                    archive.items.len()
                );
                for item in &archive.items {
                    println!("                             {}", item.path);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        ["restore", share, id] => {
            let root = share_root(Path::new(share))?;
            let lock = ShareLock::acquire(&root)?;
            print_outcome(&watched(|watch| archive::restore(&root, &lock, id, watch))?, "restored")
        }
        ["purge", share] => {
            let Some(days) = args.number("--older-than")? else {
                return usage("say how old an archive must be: --older-than <days>");
            };
            let root = share_root(Path::new(share))?;
            let gone = if yes {
                let lock = ShareLock::acquire(&root)?;
                watched(|watch| archive::purge(&root, &lock, days, watch))?
            } else {
                archive::expired(&root, days)?
            };
            for archive in &gone {
                let verb = if yes { "deleted" } else { "would delete" };
                println!(
                    "{verb} {}  {:>10}  {} item(s)",
                    archive.id,
                    size_text(archive.bytes()),
                    archive.items.len()
                );
            }
            if gone.is_empty() {
                println!("nothing in the archive is older than {days} day(s)");
            } else if !yes {
                println!("Nothing was deleted. Run it again with --yes. Deleted content cannot be restored.");
            }
            Ok(ExitCode::SUCCESS)
        }
        [share] if !matches!(share, "list" | "restore" | "purge") => {
            let root = share_root(Path::new(share))?;
            let hours = args.number("--idle-hours")?.unwrap_or(archive::IDLE_HOURS);
            if yes {
                let lock = ShareLock::acquire(&root)?;
                let done = watched(|watch| archive::archive(&root, &lock, hours, None, watch))?;
                let code = print_outcome(&done, "archived");
                if done.archive.is_empty() {
                    println!("nothing to move");
                } else {
                    println!("Undo: rdt cleanup restore {share} {}", done.archive);
                }
                return code;
            }
            let plan = watched(|watch| archive::plan(&root, hours, watch))?;
            for item in &plan.take {
                println!(
                    "would archive {:>10}  {}\n                          {}",
                    size_text(item.bytes),
                    item.path,
                    item.why
                );
            }
            for item in &plan.kept {
                println!(
                    "kept          {:>10}  {}\n                          {}",
                    size_text(item.bytes),
                    item.path,
                    item.why
                );
            }
            for note in &plan.notes {
                println!("note: {note}");
            }
            let bytes: u64 = plan.take.iter().map(|i| i.bytes).sum();
            println!(
                "{} item(s), {}. Nothing was moved. Run it again with --yes while no PC deploys.",
                plan.take.len(),
                size_text(bytes)
            );
            Ok(ExitCode::SUCCESS)
        }
        _ => usage("name the share"),
    }
}

fn run_backup(args: &Args) -> Outcome {
    let [share, target] = args.words.as_slice() else {
        return usage("name the share and the file or folder for the backup");
    };
    let keep = args.number("--keep")?.map(|n| usize::try_from(n).unwrap_or(usize::MAX));
    let options = backup::Options {
        content: args.has("--content"),
        keep,
        passwords: None,
    };
    let made = watched(|watch| backup::make(Path::new(share), Path::new(target), &options, watch))?;
    println!(
        "{}: {} file(s), {}, read back and compared",
        made.path,
        made.files,
        size_text(made.bytes)
    );
    for old in &made.removed {
        println!("removed {old}");
    }
    for problem in &made.problems {
        eprintln!("rdt: {problem}");
    }
    for left_out in &made.skipped {
        eprintln!("rdt: not in the backup: {left_out}");
    }
    let whose = if made.on_request {
        "The backup holds the passwords of the share, also those this server keeps for passwords on request."
    } else {
        "The backup holds the passwords of the rules, machine records and answer files."
    };
    println!("{whose} Only administrators and its owner can open it: keep it that way when you copy it.");
    Ok(ExitCode::SUCCESS)
}

fn run_restore(args: &Args) -> Outcome {
    let [file, share] = args.words.as_slice() else {
        return usage("name the backup and the share");
    };
    let (file, share, yes) = (Path::new(file), Path::new(share), args.has("--yes"));
    let passwords = rdt_share::passwords::folder_from_env();
    let plan = if yes {
        watched(|watch| restore::apply(file, share, &passwords, watch))?
    } else {
        watched(|watch| restore::plan(file, share, &passwords, watch))?
    };
    println!("backup of {} from {} UTC", plan.source, stamp(plan.created));
    for change in &plan.changes {
        let verb = match change.action {
            restore::Action::Add => "add    ",
            restore::Action::Replace => "replace",
        };
        println!("{verb} {}", change.path);
    }
    for extra in &plan.extra {
        println!("keep    {extra} (not in the backup)");
    }
    for left_out in &plan.left_out {
        println!("skip    {left_out}");
    }
    println!("{} change(s), {} file(s) are the same", plan.changes.len(), plan.same);
    if plan.on_request {
        println!("Passwords of the backup go to the store of this server, not into the files.");
    } else if plan.was_on_request {
        println!("The share of the backup had its passwords on request. This one has not: they are readable in its files. Turn it on again on the page Passwords.");
    }
    if plan.changes.iter().any(|change| change.path == JOBS) {
        println!("The schedules of the page Jobs count from the next start of the server. Stop the server before the restore: a running one writes its own schedules over them. A job that missed its time then starts with the server, if it is set to make up for that.");
    }
    if !yes && !plan.changes.is_empty() {
        println!(
            "Nothing was written. Run it again with --yes. Make a backup of the share first: replaced files are gone."
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn run_import(args: &Args) -> Outcome {
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let ["mdt", source, share] = words[..] else {
        return usage("name the MDT share and the new share");
    };
    let (source, share) = (Path::new(source), Path::new(share));
    let address = args.value("--deploy-root").unwrap_or_default();
    if !args.has("--yes") {
        let found = watched(|watch| mdt::analyze(source, share, address, watch))?;
        if args.has("--json") {
            println!("{}", to_json(&found)?);
            return Ok(ExitCode::SUCCESS);
        }
        let mut kind = "";
        for entry in &found.entries {
            if entry.kind != kind {
                kind = entry.kind;
                println!("\n{kind}");
            }
            let state = match entry.state {
                mdt::State::AsIs => "as it is",
                mdt::State::Converted => "converted",
                mdt::State::Attention => "attention",
                mdt::State::NoEquivalent => "no equivalent",
            };
            let present = if entry.present { " (there already)" } else { "" };
            println!("  {state:<14} {:>10}  {}{present}", size_text(entry.bytes), entry.name);
            if !entry.id.is_empty() {
                println!("                             --item \"{}\"", entry.id);
            }
            for note in &entry.notes {
                println!("                             {note}");
            }
        }
        for (file, changes) in &found.rules {
            println!("\n{file}");
            for change in changes {
                println!(
                    "  line {} [{}] {}, {}: {}",
                    change.line, change.section, change.key, change.action, change.why
                );
            }
        }
        println!("\nNothing was copied. Run it again with --yes, and with --only or --item to choose.");
        return Ok(ExitCode::SUCCESS);
    }
    let selection = mdt_copy::Selection {
        kinds: args
            .value("--only")
            .map(|v| {
                v.split(',')
                    .map(|k| k.trim().to_lowercase())
                    .filter(|k| !k.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        items: args
            .values
            .iter()
            .filter(|(n, _)| n == "--item")
            .map(|(_, v)| v.clone())
            .collect(),
        replace: args.has("--replace"),
        passwords: None,
        address: address.to_string(),
    };
    let done = watched(|watch| mdt_copy::import(source, share, &selection, watch))?;
    if args.has("--json") {
        println!("{}", to_json(&done)?);
        return Ok(ExitCode::SUCCESS);
    }
    for (kind, names) in &done.done {
        println!("{kind}: {}", names.join(", "));
    }
    for name in &done.added {
        println!("also: {name}");
    }
    for reason in &done.skipped {
        println!("skipped: {reason}");
    }
    println!(
        "{} file(s) copied, {}, {} were there already. Report: {}",
        done.copied_files,
        size_text(done.copied_bytes),
        done.reused_files,
        done.report
    );
    println!("Next: rdt doctor {}", share.display());
    Ok(ExitCode::SUCCESS)
}
