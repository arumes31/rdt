//! The finish screen: one self-contained page from a stored summary. Everything in it comes from
//! the client, so every value is escaped. No script: the CSP allows none inline, and the log
//! filter is a checkbox the stylesheet reads.

use std::fmt::Write;

use serde_json::Value;

pub(crate) fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn text(value: &Value, name: &str) -> String {
    match value.get(name) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    value.get(name).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn duration(seconds: Option<u64>) -> String {
    match seconds {
        Some(s) if s >= 3600 => format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
        Some(s) => format!("{}:{:02}", s / 60, s % 60),
        None => String::new(),
    }
}

fn status(raw: &str) -> (&'static str, &'static str) {
    match raw {
        "done" => ("Done", "ok"),
        "failed" => ("Failed", "bad"),
        "skipped" => ("Skipped", "muted"),
        "running" => ("Interrupted", "bad"),
        _ => ("Not run", "muted"),
    }
}

fn speed(bits: u64) -> String {
    match bits {
        0 => String::new(),
        b if b >= 1_000_000_000 => format!("{:.1} Gbit/s", b as f64 / 1e9),
        b => format!("{} Mbit/s", b / 1_000_000),
    }
}

const STYLE: &str = r#"
*{box-sizing:border-box}body{margin:0;background:#1C1C20;color:#fff;font:14px "Segoe UI",system-ui,sans-serif}
main{max-width:960px;margin:0 auto;padding:20px}header{display:flex;align-items:center;gap:14px;margin-bottom:16px}
header img{width:44px;height:44px}h1{font-size:22px;margin:0}h2{font-size:15px;margin:0 0 10px}
.sub,.muted{color:#A9ABB3}.badge{margin-left:auto;padding:6px 14px;border-radius:999px;font-weight:600}
.badge.ok{background:#1F4D35;color:#7CE3A6}.badge.bad{background:#5A2328;color:#FF8A8A}
.panel{background:#26272C;border-radius:8px;padding:14px 16px;margin-bottom:12px}
dl{display:grid;grid-template-columns:repeat(auto-fill,minmax(210px,1fr));gap:10px 18px;margin:0}
dt{color:#A9ABB3;font-size:12px}dd{margin:2px 0 0;overflow-wrap:anywhere}
table{width:100%;border-collapse:collapse}td{padding:5px 6px;border-top:1px solid #34353B;vertical-align:top}
td.n{text-align:right;white-space:nowrap;font-variant-numeric:tabular-nums}.ok{color:#7CE3A6}.bad{color:#FF8A8A}
.toggle{accent-color:#4CB8FF}label{color:#A9ABB3;cursor:pointer}
pre{background:#141417;border-radius:6px;padding:10px;max-height:420px;overflow:auto;font:12px Consolas,monospace;
white-space:pre-wrap;overflow-wrap:anywhere;margin:10px 0 0}pre .w{color:#FFD27A}pre .e{color:#FF8A8A}
#problems:checked~pre .i{display:none}footer{color:#A9ABB3;font-size:12px;margin-top:8px}a{color:#4CB8FF}
"#;

/// The explained error of a failed deployment. Older engines only send the exit code of the step.
pub(crate) fn failure(summary: &Value) -> Option<crate::errors::Failure> {
    if text(summary, "Result") == "Success" {
        return None;
    }
    let code = text(summary, "ErrorCode");
    if code.is_empty() {
        crate::errors::explain("", &text(summary, "ExitCode"))
    } else {
        crate::errors::explain(&text(summary, "ErrorSource"), &code)
    }
}

/// The finish page of one deployment; `days` is how long the server keeps it, `link` the share of this server.
pub fn render(summary: &Value, log: &str, days: u64, link: &str) -> String {
    let field = |name: &str| text(summary, name);
    let ok = field("Result") == "Success";
    let computer = field("ComputerName");
    let mut html = String::with_capacity(log.len() * 2 + 8192);
    let _ = write!(
        html,
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="robots" content="noindex"><title>{title} · {computer} · RDT</title><style>{STYLE}</style></head><body><main>
<header><img src="{logo}" alt="RDT"><div><h1>{title}</h1><div class="sub">{computer} · {sequence}</div></div>
<span class="badge {kind}">{result}</span></header>"#,
        // The console opens this page in a window without an address of its own: the path must be a whole one.
        logo = if link.is_empty() {
            "/logo.png".into()
        } else {
            format!("/s/{}/logo.png", esc(link))
        },
        title = if ok { "Deployment complete" } else { "Deployment failed" },
        computer = esc(&computer),
        sequence = esc(&field("TaskSequence")),
        kind = if ok { "ok" } else { "bad" },
        result = if ok { "Success" } else { "Failed" },
    );

    let seconds = |v: &Value, name: &str| v.get(name).and_then(Value::as_u64);
    let mut facts = vec![
        ("Computer", computer.clone()),
        ("Task sequence", field("TaskSequence")),
        ("Operating system", field("OperatingSystem")),
        ("Customer profile", field("Profile")),
        ("Started", field("Started")),
        ("Finished", field("Finished")),
        ("Deployment time", duration(seconds(summary, "ActiveSeconds"))),
        (
            "Warnings · errors",
            format!("{} · {}", field("Warnings"), field("Errors")),
        ),
    ];
    if !ok {
        facts.push(("Exit code", field("ExitCode")));
        facts.push(("Reason", field("Message")));
        if let Some(f) = failure(summary).filter(|f| !f.cause.is_empty()) {
            facts.push(("What it means", format!("{} {}: {}", f.source, f.code, f.cause)));
            facts.push(("What to do", f.action));
        }
    }
    if summary.get("CanFinish") == Some(&Value::Bool(true)) {
        let how = "At the PC: \"Finish RDT deployment\" on the desktop repeats failed steps or runs the rest";
        facts.push(("Can be finished", how.into()));
    }
    let skipped: Vec<&str> = list(summary, "SkippedAfterError")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    facts.push(("Skipped after an error", skipped.join(", ")));
    html.push_str(r#"<section class="panel"><dl>"#);
    for (name, value) in facts.iter().filter(|(_, v)| !v.trim().is_empty() && v != " · ") {
        let _ = write!(html, "<div><dt>{name}</dt><dd>{}</dd></div>", esc(value));
    }
    for nic in list(summary, "Network") {
        let gateway = text(nic, "Gateway");
        let line = format!(
            "{}/{} {} {} · {}",
            text(nic, "Address"),
            text(nic, "Prefix"),
            if nic.get("Dhcp").and_then(Value::as_bool) == Some(true) {
                "DHCP"
            } else {
                "static"
            },
            speed(seconds(nic, "Speed").unwrap_or(0)),
            if gateway.is_empty() {
                "no gateway".into()
            } else {
                format!("gateway {gateway}")
            },
        );
        let _ = write!(
            html,
            "<div><dt>Network · {}</dt><dd>{}</dd></div>",
            esc(&text(nic, "Name")),
            esc(&line)
        );
    }
    html.push_str("</dl></section>");

    let steps = list(summary, "Steps");
    if !steps.is_empty() {
        html.push_str(r#"<section class="panel"><h2>Steps</h2><table>"#);
        for step in steps {
            let (label, kind) = status(&text(step, "Status"));
            let group = text(step, "Group");
            let _ = write!(
                html,
                r#"<tr><td>{}{}</td><td class="{kind}">{label}</td><td class="n">{}</td></tr>"#,
                esc(&text(step, "Name")),
                if group.is_empty() {
                    String::new()
                } else {
                    format!(r#" <span class="muted">· {}</span>"#, esc(&group))
                },
                duration(seconds(step, "Seconds")),
            );
        }
        html.push_str("</table></section>");
    }

    let apps = list(summary, "Applications");
    if !apps.is_empty() {
        html.push_str(r#"<section class="panel"><h2>Applications</h2><table>"#);
        for app in apps {
            let (label, kind) = match text(app, "Status").as_str() {
                "done" => ("Installed", "ok"),
                "failed" => ("Failed", "bad"),
                _ => ("Not installed", "muted"),
            };
            let _ = write!(
                html,
                r#"<tr><td>{}</td><td class="{kind}">{label}</td></tr>"#,
                esc(&text(app, "Name"))
            );
        }
        html.push_str("</table></section>");
    }

    let checks = list(summary, "Compliance");
    if !checks.is_empty() {
        html.push_str(r#"<section class="panel"><h2>Compliance</h2><table>"#);
        for check in checks {
            let (label, kind) = match text(check, "Result").as_str() {
                "passed" => ("Passed", "ok"),
                "failed" => ("Failed", "bad"),
                _ => ("Not applicable", "muted"),
            };
            let _ = write!(
                html,
                r#"<tr><td>{}</td><td class="{kind}">{label}</td><td>{}</td></tr>"#,
                esc(&text(check, "Check")),
                esc(&text(check, "Found")),
            );
        }
        html.push_str("</table></section>");
    }

    html.push_str(
        r#"<section class="panel"><h2>Deployment log</h2><input type="checkbox" id="problems" class="toggle"> <label for="problems">Warnings and errors only</label><pre>"#,
    );
    for line in log.lines() {
        let kind = if line.contains("[ERROR]") {
            "e"
        } else if line.contains("[WARN]") {
            "w"
        } else {
            "i"
        };
        let _ = write!(html, "<span class=\"{kind}\">{}\n</span>", esc(line));
    }
    let _ = write!(
        html,
        "</pre></section><footer>The RDT server deletes this summary and log {days} days after the deployment. \
         Local logs on this computer follow the deployment's cleanup settings.</footer></main></body></html>"
    );
    html
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_failure_is_explained_and_skipped_steps_are_named() {
        let failed = json!({ "Result": "Failed", "ExitCode": 1, "Message": "Apply exited 1", "ErrorSource": "dism", "ErrorCode": "112",
            "SkippedAfterError": ["Scanner <driver>"] });
        let html = render(&failed, "", 14, "");
        assert!(html.contains("DISM 112: The disk is full."), "{html}");
        assert!(html.contains(r#"src="/logo.png""#));
        assert!(render(&failed, "", 14, "lab").contains(r#"src="/s/lab/logo.png""#));
        assert!(html.contains("Scanner &lt;driver&gt;"));
        // An older engine sends no more than the exit code.
        let old = failure(&json!({ "Result": "Failed", "ExitCode": 1603 })).unwrap();
        assert!(old.cause.contains("installer failed"));
        assert_eq!(failure(&json!({ "Result": "Success", "ExitCode": 1603 })), None);
        assert_eq!(failure(&json!({ "Result": "Failed" })), None);
    }
}
