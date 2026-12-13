//! Kept instances: a worktree's own writable copy of a template, made by `up --keep`, which
//! survives `down`. Each is an APFS clone of the template's AVD in `~/.droidtree/kept/`, so it
//! costs only the blocks it changes, and rebuilding or removing the template leaves it working.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::avd::Avd;
use crate::paths::{Home, write_atomic};

/// Written last when a copy is made: a copy without it is unfinished and is never run.
const INFO_FILE: &str = "kept.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeptInfo {
    pub worktree: PathBuf,
    pub template: String,
    /// The template build it was copied from, to tell when the template has been rebuilt since.
    pub template_built_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct Kept {
    pub avd: Avd,
    pub info: KeptInfo,
}

/// The AVD name of a worktree's copy: its folder name, made safe for an AVD name, and a hash of
/// its whole path so two worktrees with the same folder name never share one.
pub fn avd_name(worktree: &Path) -> String {
    let base: String = worktree
        .file_name()
        .map_or_default(|name| name.to_string_lossy().into_owned())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let base = if base.is_empty() { "worktree" } else { &base };
    format!("{base}-{:016x}", fnv1a(worktree.as_os_str().as_bytes()))
}

/// FNV-1a: stable across Rust versions, unlike `DefaultHasher`, so names never change.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Where a worktree's copy lives, whether or not it exists.
pub fn avd_for(home: &Home, worktree: &Path) -> Avd {
    Avd::in_dir(&home.kept_dir(), &avd_name(worktree))
}

fn read_info(avd: &Avd) -> Option<KeptInfo> {
    let bytes = std::fs::read(avd.dir.join(INFO_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// This worktree's copy, if it has a finished one.
pub fn find(home: &Home, worktree: &Path) -> Option<Kept> {
    let avd = avd_for(home, worktree);
    let info = read_info(&avd)?;
    (avd.exists() && info.worktree == worktree).then_some(Kept { avd, info })
}

/// Copies a template's AVD for a worktree, replacing any unfinished copy.
pub fn create(home: &Home, worktree: &Path, template: &str, qemu_img: &Path) -> Result<Kept> {
    let source = Avd::new(home, template);
    let avd = avd_for(home, worktree);
    avd.clone_from(&source)?;
    // Kept copies always cold boot, so the template's boot snapshot is of no use to them.
    avd.drop_disk_snapshots(qemu_img)?;
    let info = KeptInfo {
        worktree: worktree.to_path_buf(),
        template: template.to_string(),
        template_built_at: source.build_info().map(|info| info.built_at),
        created_at: crate::process::now_rfc3339(),
    };
    write_atomic(&avd.dir.join(INFO_FILE), &serde_json::to_vec_pretty(&info)?)?;
    Ok(Kept { avd, info })
}

/// Every finished copy, sorted by worktree.
pub fn list(home: &Home) -> Vec<Kept> {
    let Ok(entries) = std::fs::read_dir(home.kept_dir()) else {
        return Vec::new();
    };
    let mut kept: Vec<Kept> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            let avd = Avd::in_dir(&home.kept_dir(), name.strip_suffix(".avd")?);
            let info = read_info(&avd)?;
            avd.exists().then_some(Kept { avd, info })
        })
        .collect();
    kept.sort_by(|a, b| a.info.worktree.cmp(&b.info.worktree));
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_differ_by_path() {
        let a = avd_name(Path::new("/src/app/my feature!"));
        let b = avd_name(Path::new("/other/app/my feature!"));
        assert!(a.starts_with("my-feature--"), "{a}");
        assert_ne!(a, b);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_eq!(a, avd_name(Path::new("/src/app/my feature!")));
    }

    fn fake_template(home: &Home, name: &str) -> Avd {
        let avd = Avd::new(home, name);
        std::fs::create_dir_all(&avd.dir).unwrap();
        let dir = avd.dir.display().to_string();
        std::fs::write(
            avd.config_path(),
            format!("AvdId={name}\nskin.path={dir}/skin\n"),
        )
        .unwrap();
        std::fs::write(&avd.ini, format!("path={dir}\ntarget=android-37\n")).unwrap();
        std::fs::write(avd.dir.join("userdata-qemu.img.qcow2"), b"data").unwrap();
        avd
    }

    #[test]
    fn create_makes_a_copy_that_find_and_list_return() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let template = fake_template(&home, "pixel");
        let worktree = dir.path().join("work/feature");
        std::fs::create_dir_all(&worktree).unwrap();

        assert!(find(&home, &worktree).is_none());
        let kept = create(&home, &worktree, "pixel", Path::new("/no/qemu-img")).unwrap();
        assert!(kept.avd.dir.starts_with(home.kept_dir()));
        assert_eq!(
            std::fs::read(kept.avd.dir.join("userdata-qemu.img.qcow2")).unwrap(),
            b"data"
        );
        let config = std::fs::read_to_string(kept.avd.config_path()).unwrap();
        assert!(config.contains(&format!("AvdId={}", kept.avd.name)));
        assert!(!config.contains(&template.dir.display().to_string()));
        let ini = std::fs::read_to_string(&kept.avd.ini).unwrap();
        assert!(ini.contains(&format!("path={}", kept.avd.dir.display())));

        let found = find(&home, &worktree).unwrap();
        assert_eq!(found.info.template, "pixel");
        assert_eq!(list(&home).len(), 1);
        assert!(find(&home, &dir.path().join("work/other")).is_none());
    }

    #[test]
    fn an_unfinished_copy_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        fake_template(&home, "pixel");
        let worktree = dir.path().join("feature");
        let kept = create(&home, &worktree, "pixel", Path::new("/no/qemu-img")).unwrap();
        std::fs::remove_file(kept.avd.dir.join(INFO_FILE)).unwrap();
        assert!(find(&home, &worktree).is_none());
        assert!(list(&home).is_empty());
    }
}
