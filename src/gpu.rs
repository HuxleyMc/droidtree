//! Watching for the WebView crash that `-gpu host` causes on Android 17+ on a Mac.
//!
//! The Mac's host GPU path stops at OpenGL ES 3.0, and Chromium on Android 17 needs 3.1. A small
//! background process (`droidtree internal watch-gpu`) follows Chromium's fatal log lines and
//! leaves a marker file; droidtree commands for that instance print the error once it exists.

use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

use crate::paths::{Home, ensure_dir};
use crate::sdk::{Sdk, Tool};

/// First Android API level whose WebView needs OpenGL ES 3.1.
pub const FIRST_AFFECTED_API: u32 = 37;

pub fn is_crash_line(line: &str) -> bool {
    line.contains("gl_version_info") || line.contains("Chrome runs only on top of OpenGL ES")
}

pub fn marker(home: &Home, serial: &str) -> PathBuf {
    home.run_dir().join(format!("{serial}.gpu"))
}

fn watcher_pid_file(home: &Home, serial: &str) -> PathBuf {
    home.run_dir().join(format!("{serial}.watch.pid"))
}

/// Starts the watcher, detached, for one instance.
pub fn start_watcher(home: &Home, serial: &str, template: &str) -> Result<()> {
    ensure_dir(&home.run_dir())?;
    let _ = std::fs::remove_file(marker(home, serial));
    let exe = std::env::current_exe().context("finding droidtree's own path")?;
    let child = Command::new(exe)
        .args([
            "internal",
            "watch-gpu",
            "--serial",
            serial,
            "--template",
            template,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("starting the WebView crash watcher")?;
    std::fs::write(watcher_pid_file(home, serial), child.id().to_string())?;
    Ok(())
}

/// Ends the watcher and forgets its marker.
pub fn stop_watcher(home: &Home, serial: &str) {
    let pid_file = watcher_pid_file(home, serial);
    if let Some(pid) = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        && crate::process::command_name(pid).is_some_and(|name| name.contains("droidtree"))
    {
        crate::process::signal(pid, rustix::process::Signal::TERM);
    }
    let _ = std::fs::remove_file(pid_file);
    let _ = std::fs::remove_file(marker(home, serial));
}

/// Runs in the background: follows `adb logcat` until the emulator goes away.
pub fn watch(home: &Home, serial: &str, template: &str) -> Result<()> {
    let sdk = Sdk::locate()?;
    let mut child = Command::new(sdk.require(Tool::Adb)?)
        .args(["-s", serial, "logcat", "-T", "1", "-s", "chromium:F"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().context("no logcat output")?;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if is_crash_line(&line) {
            let message = format!(
                "A WebView on {serial} crashed: with gpu = \"host\" this Mac offers only OpenGL ES 3.0, and \
                 Android 17+ WebViews need 3.1. Set gpu = \"software\" in template {template}, then run \
                 droidtree down && droidtree up (rebuild the template too if you use --snapshot).\n"
            );
            crate::paths::write_atomic(&marker(home, serial), message.as_bytes())?;
            // One report is enough; stop following the log.
            let _ = child.kill();
            break;
        }
    }
    let _ = child.wait();
    Ok(())
}

/// Prints the crash error if the watcher saw one.
pub fn report_crash(home: &Home, serial: &str) {
    if let Ok(message) = std::fs::read_to_string(marker(home, serial)) {
        eprint!("droidtree: error: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::is_crash_line;

    #[test]
    fn recognises_chromium_gl_crashes() {
        assert!(is_crash_line(
            "F chromium: [FATAL:gl_version_info.cc(53)] Check failed: ..."
        ));
        assert!(is_crash_line(
            "F chromium: Chrome runs only on top of OpenGL ES 3.1"
        ));
        assert!(!is_crash_line("F chromium: [FATAL:something_else.cc]"));
    }
}
