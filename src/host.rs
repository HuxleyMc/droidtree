//! Facts about the Mac droidtree runs on.

use std::path::Path;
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

/// Bytes free to an unprivileged user on the volume holding `path` (or its nearest existing ancestor).
pub fn free_bytes(path: &Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    let stat = rustix::fs::statvfs(existing).ok()?;
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

pub fn gib(bytes: u64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    value / (1024.0 * 1024.0 * 1024.0)
}
