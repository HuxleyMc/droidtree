//! `droidtree gc`: forget stopped emulators, stop orphaned ones, delete kept copies of deleted
//! worktrees and crashed runs' temp files.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::Result;

use super::{Ctx, instance, progress};
use crate::state::{self, Entry};

/// Files in `dir` that some process has open.
fn open_files(dir: &Path) -> HashSet<PathBuf> {
    if cfg!(target_os = "linux") {
        return proc_open_files(dir);
    }
    let Ok(out) = crate::process::output(Command::new("lsof").arg("-Fn").arg("+d").arg(dir)) else {
        return HashSet::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .map(PathBuf::from)
        .collect()
}

/// Files in `dir` held open by this user's processes, from `/proc/<pid>/fd`, so Linux needs no lsof.
fn proc_open_files(dir: &Path) -> HashSet<PathBuf> {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return HashSet::new();
    };
    processes
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().parse::<u32>().is_ok())
        .filter_map(|entry| std::fs::read_dir(entry.path().join("fd")).ok())
        .flat_map(|fds| fds.filter_map(Result::ok))
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter(|target| target.starts_with(dir))
        .collect()
}

#[derive(Debug)]
pub struct Leftover {
    pub path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
struct TempFile {
    path: PathBuf,
    bytes: u64,
    created: SystemTime,
    overlay: bool,
}

/// Files younger than this may belong to an emulator that is still starting.
const MIN_AGE: Duration = Duration::from_secs(120);
/// An emulator creates its hardware ini and its overlays together.
const SAME_RUN: Duration = Duration::from_secs(120);

fn apart(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b)
        .or_else(|_| b.duration_since(a))
        .unwrap_or_default()
}

/// Decides which temp files are left over: overlays no process has open, and hardware inis
/// with no open overlay from the same run (a running emulator does not keep its ini open).
fn leftovers(files: &[TempFile], open: &HashSet<PathBuf>, now: SystemTime) -> Vec<Leftover> {
    let live_runs: Vec<SystemTime> = files
        .iter()
        .filter(|file| file.overlay && open.contains(&file.path))
        .map(|file| file.created)
        .collect();
    files
        .iter()
        .filter(|file| apart(now, file.created) >= MIN_AGE && !open.contains(&file.path))
        .filter(|file| {
            file.overlay
                || !live_runs
                    .iter()
                    .any(|&run| apart(run, file.created) < SAME_RUN)
        })
        .map(|file| Leftover {
            path: file.path.clone(),
            bytes: file.bytes,
        })
        .collect()
}

pub fn orphaned_overlays() -> Vec<Leftover> {
    let dir = crate::host::emulator_temp_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let files: Vec<TempFile> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("emulator-"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| TempFile {
                overlay: entry.path().extension().is_some_and(|ext| ext == "qcow2"),
                path: entry.path(),
                bytes: meta.len(),
                created: meta
                    .created()
                    .or_else(|_| meta.modified())
                    .unwrap_or(SystemTime::now()),
            })
        })
        .collect();
    leftovers(&files, &open_files(&dir), SystemTime::now())
}

/// Leftover watcher files for serials droidtree no longer runs.
fn stray_run_files(ctx: &Ctx<'_>, serials: &HashSet<String>) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(ctx.home.run_dir()) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let name = path
                .file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned());
            let serial = name.split('.').next().unwrap_or_default();
            !serials.contains(serial)
        })
        .collect()
}

pub fn run(ctx: &Ctx<'_>, dry_run: bool) -> Result<()> {
    // Dry runs say what would happen; real runs report what happened.
    let said = |would: &str, did: &str| {
        if dry_run {
            format!("would {would}")
        } else {
            did.to_string()
        }
    };
    let entries = state::read(ctx.home)?.entries;
    let mut actions = 0;

    for entry in &entries {
        let (reason, action) = if !entry.process_alive() {
            ("has stopped", said("forget it", "forgot it"))
        } else if entry.worktree.as_deref().is_some_and(|dir| !dir.is_dir()) {
            (
                "belongs to a deleted worktree",
                said("stop it", "stopped it"),
            )
        } else {
            continue;
        };
        actions += 1;
        if !dry_run {
            // The copy of a deleted worktree is deleted below, so nothing needs saving.
            instance::stop_entry(ctx, entry, true)?;
        }
        progress!(
            "{} ({}) {reason}; {action}",
            entry.serial(),
            describe(entry)
        );
    }

    let live: HashSet<String> = state::read(ctx.home)?
        .entries
        .iter()
        .map(Entry::serial)
        .collect();
    for path in stray_run_files(ctx, &live) {
        actions += 1;
        if !dry_run {
            let _ = std::fs::remove_file(&path);
        }
    }

    for name in crate::template::list_names(ctx.home)? {
        // Reading the lock deletes it when the process that held it is gone.
        if !dry_run {
            crate::avd::Avd::new(ctx.home, &name).writable_pid();
        }
    }

    for kept in crate::kept::list(ctx.home) {
        if kept.info.worktree.is_dir() || !dry_run && kept.avd.writable_pid().is_some() {
            continue;
        }
        actions += 1;
        if !dry_run {
            kept.avd.delete()?;
        }
        progress!(
            "{} the kept copy of template {} for deleted worktree {}",
            said("delete", "deleted"),
            kept.info.template,
            kept.info.worktree.display()
        );
    }

    let leftovers = orphaned_overlays();
    let bytes: u64 = leftovers.iter().map(|l| l.bytes).sum();
    for leftover in &leftovers {
        actions += 1;
        if !dry_run {
            std::fs::remove_file(&leftover.path)?;
        }
        progress!("{} {}", said("delete", "deleted"), leftover.path.display());
    }
    if !leftovers.is_empty() {
        progress!(
            "{} {} of temp files crashed emulators left behind",
            if dry_run { "would free" } else { "freed" },
            crate::host::human_size(bytes)
        );
    }
    if actions == 0 {
        progress!("nothing to clean up");
    }
    Ok(())
}

fn describe(entry: &Entry) -> String {
    match &entry.worktree {
        Some(dir) => format!("template {}, {}", entry.template, dir.display()),
        None => format!("building template {}", entry.template),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, minutes_ago: u64, now: SystemTime) -> TempFile {
        TempFile {
            path: PathBuf::from(format!("/tmp/android-x/{name}")),
            bytes: 1,
            created: now - Duration::from_secs(minutes_ago * 60),
            overlay: Path::new(name)
                .extension()
                .is_some_and(|ext| ext == "qcow2"),
        }
    }

    #[test]
    fn keeps_running_runs_and_new_files() {
        let now = SystemTime::now();
        let files = vec![
            // A running emulator from an hour ago: overlays open, ini not.
            file("emulator-run.qcow2", 60, now),
            file("emulator-run", 60, now),
            // A crashed run from yesterday.
            file("emulator-dead.qcow2", 1440, now),
            file("emulator-dead", 1440, now),
            // Just created by an emulator that is starting.
            file("emulator-new.qcow2", 0, now),
        ];
        let open: HashSet<PathBuf> = [PathBuf::from("/tmp/android-x/emulator-run.qcow2")].into();
        let names: Vec<String> = leftovers(&files, &open, now)
            .iter()
            .map(|l| l.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["emulator-dead.qcow2", "emulator-dead"]);
    }
}
