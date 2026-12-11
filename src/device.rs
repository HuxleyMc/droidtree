//! adb, aimed at one emulator by serial.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Result, bail};

use crate::process;
use crate::sdk::{Sdk, Tool};

#[derive(Debug, Clone)]
pub struct Device {
    adb: PathBuf,
    pub serial: String,
}

/// Starts the adb server with its output detached. A server forked by a command whose output
/// is captured can keep that pipe open and hang the command.
pub fn start_server(sdk: &Sdk) -> Result<()> {
    let adb = sdk.require(Tool::Adb)?;
    let status = Command::new(adb)
        .arg("start-server")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        bail!("adb start-server failed ({status}). Check with: droidtree doctor");
    }
    Ok(())
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

impl Device {
    pub fn new(sdk: &Sdk, serial: impl Into<String>) -> Result<Self> {
        Ok(Self {
            adb: sdk.require(Tool::Adb)?,
            serial: serial.into(),
        })
    }

    /// An adb command aimed at this device.
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.adb);
        command.arg("-s").arg(&self.serial);
        command
    }

    fn run_within(&self, args: &[&str], timeout: Duration) -> Result<String> {
        let mut command = self.command();
        command.args(args);
        let Some(out) = process::output_within(&mut command, timeout)? else {
            bail!(
                "adb -s {} {} timed out after {}s",
                self.serial,
                args.join(" "),
                timeout.as_secs()
            );
        };
        if !out.status.success() {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            );
            let detail = match text.trim() {
                "" => out.status.to_string(),
                output => output.to_string(),
            };
            bail!("adb -s {} {} failed: {detail}", self.serial, args.join(" "));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        self.run_within(args, COMMAND_TIMEOUT)
    }

    pub fn run_long(&self, args: &[&str], timeout: Duration) -> Result<String> {
        self.run_within(args, timeout)
    }

    /// Waits until adb sees the device again and Android has booted, after `adb root` or similar.
    pub fn wait_for_device(&self, timeout: Duration) -> Result<()> {
        self.run_within(&["wait-for-device"], timeout)?;
        let deadline = std::time::Instant::now() + timeout;
        while !self.boot_completed() {
            if std::time::Instant::now() >= deadline {
                bail!(
                    "{} did not come back within {}s",
                    self.serial,
                    timeout.as_secs()
                );
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    }

    /// Runs a command line in the device shell. adb returns the remote exit status.
    pub fn shell(&self, script: &str) -> Result<String> {
        self.run(&["shell", script])
    }

    pub fn shell_within(&self, script: &str, timeout: Duration) -> Result<String> {
        self.run_within(&["shell", script], timeout)
    }

    /// An emulator console command, through adb.
    pub fn emu(&self, args: &[&str]) -> Result<String> {
        self.emu_within(args, Duration::from_secs(15))
    }

    pub fn emu_within(&self, args: &[&str], timeout: Duration) -> Result<String> {
        let mut full = vec!["emu"];
        full.extend_from_slice(args);
        let text = self.run_within(&full, timeout)?;
        if let Some(error) = text.lines().find(|line| line.starts_with("KO")) {
            bail!("emulator console refused {}: {error}", args.join(" "));
        }
        Ok(text)
    }

    pub fn getprop(&self, name: &str) -> Option<String> {
        let value = self
            .shell_within(&format!("getprop {name}"), Duration::from_secs(10))
            .ok()?;
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    pub fn boot_completed(&self) -> bool {
        self.getprop("sys.boot_completed").as_deref() == Some("1")
    }

    pub fn api_level(&self) -> Option<u32> {
        self.getprop("ro.build.version.sdk")?.parse().ok()
    }

    pub fn package_installed(&self, package: &str) -> bool {
        self.shell(&format!("pm path {}", shell_quote(package)))
            .is_ok_and(|out| out.contains("package:"))
    }

    /// Identifies this run of the emulator: the path changes every time one starts.
    pub fn discovery_path(&self) -> Option<String> {
        let text = self.emu(&["avd", "discoverypath"]).ok()?;
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && *line != "OK")
            .map(String::from)
    }
}

/// Quotes a value for the device's `sh`.
pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::shell_quote;

    #[test]
    fn quotes_for_sh() {
        assert_eq!(shell_quote("com.example"), "'com.example'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }
}
