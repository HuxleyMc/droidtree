//! Running tools and checking on processes.

use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::process::{Pid, Signal};

fn describe(command: &Command) -> String {
    let program = std::path::Path::new(command.get_program())
        .file_name()
        .map_or_else(
            || command.get_program().to_string_lossy(),
            |name| name.to_string_lossy(),
        )
        .into_owned();
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if args.is_empty() {
        program
    } else {
        format!("{program} {}", args.join(" "))
    }
}

/// Runs a command to completion, capturing its output. Fails only if it cannot start.
pub fn output(command: &mut Command) -> Result<Output> {
    command
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {}", describe(command)))
}

/// Runs a command and returns its stdout, failing with its stderr if it exits non-zero.
pub fn output_text(command: &mut Command) -> Result<String> {
    let out = output(command)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        bail!("{} failed ({}): {detail}", describe(command), out.status);
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn pid(raw: u32) -> Option<Pid> {
    Pid::from_raw(i32::try_from(raw).ok()?)
}

pub fn alive(raw: u32) -> bool {
    let Some(pid) = pid(raw) else { return false };
    match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        Err(error) => error == rustix::io::Errno::PERM,
    }
}

pub fn signal(raw: u32, signal: Signal) {
    if let Some(pid) = pid(raw) {
        let _ = rustix::process::kill_process(pid, signal);
    }
}

/// Waits until the process is gone. Returns false on timeout.
pub fn wait_gone(raw: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while alive(raw) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

/// Ends one process: SIGTERM, then SIGKILL after `grace`.
pub fn terminate(raw: u32, grace: Duration) {
    if !alive(raw) {
        return;
    }
    signal(raw, Signal::TERM);
    if !wait_gone(raw, grace) {
        signal(raw, Signal::KILL);
        wait_gone(raw, Duration::from_secs(5));
    }
}

/// The current time as RFC 3339, in UTC.
pub fn now_rfc3339() -> String {
    humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string()
}

/// Runs a command with a time limit. On timeout it ends only that process, never its process
/// group: an adb client may have started the adb server, and killing that would cut off every
/// device. Returns `None` on timeout.
pub fn output_within(command: &mut Command, timeout: Duration) -> Result<Option<Output>> {
    use std::io::Read;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {}", describe(command)))?;
    let mut stdout = child.stdout.take().context("no stdout")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let out_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let err_reader = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok(Some(Output {
        status,
        stdout: out_reader.join().unwrap_or_default(),
        stderr: err_reader.join().unwrap_or_default(),
    }))
}

/// The command name of a running process, from `ps`.
pub fn command_name(raw: u32) -> Option<String> {
    let text =
        output_text(Command::new("ps").args(["-o", "comm=", "-p", &raw.to_string()])).ok()?;
    let name = text.trim();
    (!name.is_empty()).then(|| name.to_string())
}
