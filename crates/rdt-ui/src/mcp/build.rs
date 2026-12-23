//! `rdt_build`: runs this executable's own build commands and returns their output.

use std::io::Read;
use std::process::{Command, Stdio};

use serde_json::Value;

use super::Answer;

const MAX_BUILD_OUTPUT: usize = 1024 * 1024;

pub(super) async fn build(args: &Value, read_only: bool) -> Result<Answer, String> {
    let args: Vec<String> = args
        .as_array()
        .and_then(|args| args.iter().map(|v| v.as_str().map(str::to_string)).collect())
        .ok_or("args must be an array of strings")?;
    // Only build commands: never `serve`/`mcp`/`pxe serve`, which would block forever.
    if !matches!(
        args.first().map(String::as_str),
        Some("share" | "media" | "boot" | "drivers" | "settings")
    ) {
        return Err("args must start with share, media, boot, drivers or settings".into());
    }
    if read_only
        && !matches!(
            args.iter().map(String::as_str).collect::<Vec<_>>().as_slice(),
            ["settings", "resolve", _]
        )
    {
        return Err("the share is mounted read-only (RDT_READ_ONLY)".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || run(Command::new(exe).args(&args)))
        .await
        .map_err(|e| e.to_string())?
}

/// Read to the end, but keep only so much: a full pipe would stop the command.
fn drain(mut pipe: impl Read) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = pipe.read(&mut chunk) {
        if n == 0 {
            break;
        }
        let room = MAX_BUILD_OUTPUT.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..n.min(room)]);
    }
    buf
}

fn run(command: &mut Command) -> Result<Answer, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().map(|p| std::thread::spawn(move || drain(p)));
    let stderr = child.stderr.take().map(|p| std::thread::spawn(move || drain(p)));
    let status = child.wait().map_err(|e| e.to_string())?;
    let mut out = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
    let err = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    let room = MAX_BUILD_OUTPUT.saturating_sub(out.len());
    out.extend_from_slice(&err[..err.len().min(room)]);
    Ok(Answer {
        status: if status.success() { 200 } else { 500 },
        undo: None,
        body: format!(
            "exit {}\n{}",
            status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out)
        ),
    })
}
