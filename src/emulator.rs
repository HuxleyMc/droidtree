//! Starting, waiting for and stopping emulator processes.

use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::device::Device;
use crate::error::fail;
use crate::paths::Home;
use crate::process;
use crate::sdk::Sdk;
use crate::template::Gpu;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boot {
    Cold,
    /// Load the template's `default_boot` snapshot.
    Snapshot,
}

#[derive(Debug, Clone)]
pub struct Launch<'a> {
    pub avd: &'a str,
    /// The `ANDROID_AVD_HOME` holding the AVD: templates' or kept instances'.
    pub avd_home: &'a Path,
    pub port: u16,
    pub read_only: bool,
    pub window: bool,
    pub boot: Boot,
    pub gpu: Gpu,
    pub ram_mb: u32,
    pub locale: Option<&'a str>,
}

/// Below this the emulator raises newer images to their own minimum unless `-lowram` is passed.
const LOWRAM_BELOW_MB: u32 = 4096;

impl Launch<'_> {
    pub fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "-avd".into(),
            self.avd.into(),
            "-port".into(),
            self.port.to_string(),
            "-gpu".into(),
            self.gpu.emulator_mode().into(),
            "-no-boot-anim".into(),
            "-no-audio".into(),
        ];
        if !self.window {
            args.push("-no-window".into());
        }
        if self.read_only {
            args.push("-read-only".into());
        }
        match self.boot {
            Boot::Cold => args.push("-no-snapshot-load".into()),
            Boot::Snapshot => args.extend(["-snapshot".into(), "default_boot".into()]),
        }
        // Every launch passes this: `emu kill` would otherwise save a 3.5 GB snapshot by itself.
        args.push("-no-snapshot-save".into());
        if self.ram_mb < LOWRAM_BELOW_MB {
            args.push("-lowram".into());
        }
        if let Some(locale) = self.locale {
            args.extend(["-change-locale".into(), locale.into()]);
        }
        args
    }
}

/// An emulator this process started. A thread reaps it as soon as it exits, so it never lingers
/// as a zombie that `kill(pid, 0)` would still report as alive.
#[derive(Debug, Clone)]
pub struct Spawned {
    pub pid: u32,
    status: Arc<Mutex<Option<ExitStatus>>>,
}

impl Spawned {
    pub fn exit_status(&self) -> Option<ExitStatus> {
        *self
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Marks the start of each launch in the emulator log.
const LOG_HEADER: &str = "--- droidtree ";

/// Starts the emulator detached, in its own process group, with output appended to `log`.
pub fn spawn(sdk: &Sdk, home: &Home, launch: &Launch<'_>, log: &Path) -> Result<Spawned> {
    // Without KVM the emulator exits at once; say why rather than report a crash.
    if crate::host::kvm_usable() == Some(false) {
        fail!(
            Failure,
            "The emulator needs KVM, and this user cannot use /dev/kvm. Turn on virtualization in the firmware, \
             add yourself to the kvm group (sudo usermod -aG kvm $USER) and log in again. Check with: droidtree doctor"
        );
    }
    crate::paths::ensure_dir(&home.logs_dir())?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .with_context(|| format!("opening {}", log.display()))?;
    {
        use std::io::Write;
        let mut header = &file;
        let _ = writeln!(
            header,
            "\n{LOG_HEADER}{} at {}: emulator {}",
            crate::VERSION,
            process::now_rfc3339(),
            launch.args().join(" ")
        );
    }
    let mut command = sdk.emulator(home)?;
    command
        .env("ANDROID_AVD_HOME", launch.avd_home)
        .args(launch.args())
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .process_group(0);
    let mut child = command.spawn().context("starting the emulator")?;
    let spawned = Spawned {
        pid: child.id(),
        status: Arc::new(Mutex::new(None)),
    };
    let status = Arc::clone(&spawned.status);
    std::thread::spawn(move || {
        if let Ok(exit) = child.wait() {
            *status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(exit);
        }
    });
    Ok(spawned)
}

/// The log written since the last launch began.
fn current_run_log(log: &Path) -> String {
    let text = std::fs::read(log).map_or_default(|b| String::from_utf8_lossy(&b).into_owned());
    match text.rfind(LOG_HEADER) {
        Some(at) => text[at..].to_string(),
        None => text,
    }
}

/// `-change-locale` takes effect after boot: the emulator sets the locale and restarts Android's
/// framework, while `sys.boot_completed` stays 1. Waits for that restart to finish. Call it right
/// after boot: the restart comes a few seconds later.
pub fn wait_for_locale_change(device: &Device, log: &Path) -> Result<()> {
    let system_server = |device: &Device| {
        device
            .shell("pidof system_server")
            .ok()
            .map(|pid| pid.trim().to_string())
    };
    let before = system_server(device);
    let deadline = Instant::now() + Duration::from_secs(90);
    while !current_run_log(log).contains("Restarting framework.") {
        if Instant::now() >= deadline {
            // Nothing to wait for; the caller checks the locale itself.
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // The log line comes before the old framework stops, so wait for a new system_server.
    let restart_deadline = Instant::now() + Duration::from_secs(30);
    while before.is_some() && system_server(device) == before && Instant::now() < restart_deadline {
        std::thread::sleep(Duration::from_millis(500));
    }
    while !framework_ready(device) {
        if Instant::now() >= deadline {
            fail!(
                BootTimeout,
                "{} did not come back after changing its locale",
                device.serial
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    settle(device);
    Ok(())
}

/// Waits for the broadcasts a (re)started framework sends, such as BOOT_COMPLETED, to finish.
pub fn settle(device: &Device) {
    let _ = device.shell_within("am wait-for-broadcast-idle", Duration::from_secs(60));
    std::thread::sleep(Duration::from_secs(2));
}

/// Sectors written to the device mounted at `/data`, from `/proc/self/mountinfo` and
/// `/proc/diskstats`.
fn data_sectors_written(mountinfo: &str, diskstats: &str) -> Option<u64> {
    let device = mountinfo.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        (fields.get(4) == Some(&"/data")).then(|| fields.get(2).copied())?
    })?;
    let (major, minor) = device.split_once(':')?;
    diskstats.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.first() == Some(&major) && fields.get(1) == Some(&minor) {
            fields.get(9)?.parse().ok()
        } else {
            None
        }
    })
}

/// Waits until the guest writes almost nothing to `/data` for 30 seconds, or `max` passes.
/// For a minute or two after boot, apps download and unpack data; a snapshot saved before
/// that ends makes every instance started from it do it all again, into its own temporary
/// files. Returns whether the disk went quiet.
pub fn wait_for_quiet_disk(device: &Device, max: Duration) -> bool {
    const INTERVAL: Duration = Duration::from_secs(10);
    const QUIET_ROUNDS: u32 = 3;
    // 2 MB in 512-byte sectors, per interval.
    const QUIET_SECTORS: u64 = 4096;
    let deadline = Instant::now() + max;
    let mut last = None;
    let mut quiet = 0;
    loop {
        let written = device
            .shell_within(
                "cat /proc/self/mountinfo; echo ---; cat /proc/diskstats",
                Duration::from_secs(10),
            )
            .ok()
            .and_then(|text| {
                let (mountinfo, diskstats) = text.split_once("\n---")?;
                data_sectors_written(mountinfo, diskstats)
            });
        quiet = match (last, written) {
            (Some(before), Some(now)) if now.saturating_sub(before) <= QUIET_SECTORS => quiet + 1,
            _ => 0,
        };
        if quiet >= QUIET_ROUNDS {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        last = written;
        std::thread::sleep(INTERVAL);
    }
}

/// Whether the services provisioning uses answer.
fn framework_ready(device: &Device) -> bool {
    let script = "pm path android && service check settings && service check lock_settings && service check wifi";
    device
        .shell_within(script, Duration::from_secs(10))
        .is_ok_and(|out| out.contains("package:") && !out.contains("not found"))
}

/// The last `lines` lines of a log file.
pub fn log_tail(path: &Path, lines: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Waits for `sys.boot_completed`, failing fast if the emulator process exits.
pub fn wait_for_boot(
    device: &Device,
    emulator: &Spawned,
    timeout: Duration,
    log: &Path,
) -> Result<()> {
    let start = Instant::now();
    loop {
        if let Some(status) = emulator.exit_status() {
            fail!(
                EmulatorExited,
                "The emulator for {} exited while booting ({status}). Last lines of {}:\n{}",
                device.serial,
                log.display(),
                log_tail(log, 25)
            );
        }
        if device.boot_completed() {
            return Ok(());
        }
        if start.elapsed() >= timeout {
            fail!(
                BootTimeout,
                "{} did not finish booting within {}s. Last lines of {}:\n{}\nRaise boot_timeout_secs in \
                 ~/.droidtree/config.toml if this machine is busy.",
                device.serial,
                timeout.as_secs(),
                log.display(),
                log_tail(log, 25)
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Stops an emulator: `emu kill`, then signals. Read-only instances lose nothing; a writable
/// AVD loses what the guest had not written to disk, so those use `power_off`.
pub fn stop(device: &Device, pid: Option<u32>) {
    let _ = device.emu(&["kill"]);
    if let Some(pid) = pid
        && !process::wait_gone(pid, Duration::from_secs(20))
    {
        process::terminate(pid, Duration::from_secs(10));
    }
}

/// Shuts Android down cleanly so everything written reaches the disk image. `emu kill` does not
/// flush the guest's disk, and settings are written a moment after `settings put`.
/// `next_step` ends the message when it times out.
pub fn power_off(device: &Device, pid: u32, next_step: &str) -> Result<()> {
    std::thread::sleep(Duration::from_secs(5));
    device
        .shell("sync")
        .context("syncing the emulator's disk")?;
    // The shell connection drops as Android powers off, so the result is not checked.
    let _ = device.shell_within("reboot -p", Duration::from_secs(20));
    if !process::wait_gone(pid, Duration::from_secs(120)) {
        fail!(
            Failure,
            "{} did not power off within 120s, so its changes may not be saved. droidtree stopped it; \
             {next_step}",
            device.serial
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch() -> Launch<'static> {
        Launch {
            avd: "t",
            avd_home: Path::new("/avd"),
            port: 5556,
            read_only: true,
            window: false,
            boot: Boot::Cold,
            gpu: Gpu::Host,
            ram_mb: 2048,
            locale: None,
        }
    }

    #[test]
    fn instance_args() {
        let args = launch().args().join(" ");
        assert!(args.contains("-avd t -port 5556 -gpu host"));
        for flag in [
            "-no-window",
            "-read-only",
            "-no-snapshot-load",
            "-no-snapshot-save",
            "-lowram",
        ] {
            assert!(args.contains(flag), "{flag} missing from {args}");
        }
    }

    #[test]
    fn reads_data_partition_writes() {
        let mountinfo = "28 1 254:0 / / ro,relatime shared:1 - ext4 /dev/block/dm-0 ro\n\
                         254 5 254:5 / /data rw,nosuid shared:40 - ext4 /dev/block/dm-5 rw\n\
                         70 28 253:49 / /metadata rw shared:9 - ext4 /dev/block/vdd1 rw\n";
        let diskstats = " 254       0 dm-0 100 0 2000 0 0 0 0 0 0 0 0\n\
                          253      32 vdc 50 0 900 0 30 0 7777 0 0 0 0\n\
                          254       5 dm-5 40 0 800 0 25 0 1200448 0 0 0 0\n";
        assert_eq!(data_sectors_written(mountinfo, diskstats), Some(1_200_448));
        assert_eq!(data_sectors_written("", diskstats), None);
        assert_eq!(data_sectors_written(mountinfo, ""), None);
    }

    #[test]
    fn snapshot_window_and_big_ram() {
        let args = Launch {
            window: true,
            boot: Boot::Snapshot,
            ram_mb: 4096,
            gpu: Gpu::Software,
            ..launch()
        }
        .args()
        .join(" ");
        assert!(args.contains("-snapshot default_boot"));
        assert!(args.contains("-gpu swiftshader_indirect"));
        assert!(args.contains("-no-snapshot-save"));
        assert!(!args.contains("-no-window"));
        assert!(!args.contains("-lowram"));
        assert!(!args.contains("-no-snapshot-load"));
    }
}
