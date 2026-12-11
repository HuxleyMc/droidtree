//! Facts about the machine droidtree runs on, and the few things done differently on macOS and Linux.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::process::output_text;

/// Physical memory in bytes.
pub fn ram_bytes() -> Option<u64> {
    if cfg!(target_os = "macos") {
        output_text(Command::new("sysctl").args(["-n", "hw.memsize"]))
            .ok()?
            .trim()
            .parse()
            .ok()
    } else {
        meminfo_total(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
}

/// `MemTotal` from `/proc/meminfo`, in bytes.
fn meminfo_total(text: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

/// The operating system and its version, such as "macOS 26.5" or "Ubuntu 24.04.1 LTS".
pub fn os_name() -> String {
    if cfg!(target_os = "macos") {
        let version = output_text(Command::new("sw_vers").arg("-productVersion"))
            .map_or_else(|_| "unknown".into(), |text| text.trim().to_string());
        format!("macOS {version}")
    } else {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| pretty_name(&text))
            .unwrap_or_else(|| "Linux".into())
    }
}

/// `PRETTY_NAME` from `/etc/os-release`.
fn pretty_name(text: &str) -> Option<String> {
    let value = text
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
    let value = value.trim().trim_matches('"').trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Whether droidtree supports this OS and CPU: Apple Silicon Macs and x86_64 Linux.
pub fn supported() -> bool {
    matches!(
        (std::env::consts::OS, std::env::consts::ARCH),
        ("macos", "aarch64") | ("linux", "x86_64")
    )
}

/// The system image ABI this machine runs at full speed.
pub fn image_abi() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64-v8a"
    } else {
        "x86_64"
    }
}

/// On Linux, whether this user can use KVM, which the emulator needs. `None` elsewhere.
pub fn kvm_usable() -> Option<bool> {
    cfg!(target_os = "linux").then(|| {
        use rustix::fs::{Access, access};
        access("/dev/kvm", Access::READ_OK | Access::WRITE_OK).is_ok()
    })
}

pub fn username() -> Option<String> {
    std::env::var("USER")
        .ok()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            output_text(Command::new("id").arg("-un"))
                .ok()
                .map(|text| text.trim().to_string())
        })
}

/// Where read-only emulators keep their writes: `ANDROID_TMP`, or the emulator's default.
pub fn emulator_temp_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ANDROID_TMP").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let user = username().unwrap_or_default();
    // macOS's /tmp is a link to /private/tmp, and the emulator reports the resolved path.
    let tmp = if cfg!(target_os = "macos") {
        "/private/tmp"
    } else {
        "/tmp"
    };
    PathBuf::from(format!("{tmp}/android-{user}"))
}

/// The adb server's own log, which explains disconnects.
pub fn adb_server_log() -> PathBuf {
    let tmp = std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    tmp.join(format!("adb.{}.log", rustix::process::getuid().as_raw()))
}

/// Bytes free to an unprivileged user on the volume holding `path` (or its nearest existing ancestor).
pub fn free_bytes(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let stat = rustix::fs::statvfs(existing).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// Opens a URL in the default browser. Returns whether the opener ran and succeeded.
pub fn open_url(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(opener)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Copies text to the clipboard. Returns false when no clipboard tool is available.
pub fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    let tools: &[&[&str]] = if cfg!(target_os = "macos") {
        &[&["pbcopy"]]
    } else {
        &[
            &["wl-copy"],
            &["xclip", "-selection", "clipboard"],
            &["xsel", "--clipboard", "--input"],
        ]
    };
    tools.iter().any(|tool| {
        let Ok(mut child) = Command::new(tool[0])
            .args(&tool[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let written = child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
        child.wait().is_ok_and(|status| status.success()) && written
    })
}

/// Copies a folder, sharing blocks with the original where the file system allows: APFS clones
/// on macOS, reflinks on Linux (btrfs, XFS). Elsewhere it is a plain copy.
pub fn clone_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    if cfg!(target_os = "macos") {
        let cloned = Command::new("cp")
            .arg("-cR")
            .arg(from)
            .arg(to)
            .status()
            .is_ok_and(|status| status.success());
        if cloned {
            return Ok(());
        }
        // Not on APFS: a plain copy works, only slower and larger.
        let _ = std::fs::remove_dir_all(to);
        output_text(Command::new("cp").arg("-R").arg(from).arg(to))?;
    } else {
        output_text(
            Command::new("cp")
                .arg("-R")
                .arg("--reflink=auto")
                .arg(from)
                .arg(to),
        )?;
    }
    Ok(())
}

/// A size for people: "312 MB", "3.5 GB".
pub fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", gib(bytes))
    } else {
        format!("{} MB", bytes.div_ceil(1024 * 1024))
    }
}

pub fn gib(bytes: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    value / (1024.0 * 1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_linux_memory_and_os_name() {
        let meminfo = "MemTotal:       16318412 kB\nMemFree:         1234 kB\n";
        assert_eq!(meminfo_total(meminfo), Some(16_318_412 * 1024));
        assert_eq!(meminfo_total("MemFree: 1 kB\n"), None);

        let release = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n";
        assert_eq!(pretty_name(release).as_deref(), Some("Ubuntu 24.04.1 LTS"));
        assert_eq!(pretty_name("PRETTY_NAME=\n"), None);
    }

    #[test]
    fn clone_dir_copies_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a.avd");
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::write(from.join("sub/f"), b"x").unwrap();
        let to = dir.path().join("b.avd");
        clone_dir(&from, &to).unwrap();
        assert_eq!(std::fs::read(to.join("sub/f")).unwrap(), b"x");
    }
}
