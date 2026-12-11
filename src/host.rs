//! Facts about the Mac droidtree runs on.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::process::output_text;

/// Physical memory in bytes, from `sysctl hw.memsize`.
pub fn ram_bytes() -> Option<u64> {
    output_text(Command::new("sysctl").args(["-n", "hw.memsize"]))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub fn macos_version() -> Option<String> {
    output_text(Command::new("sw_vers").arg("-productVersion"))
        .ok()
        .map(|text| text.trim().to_string())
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
