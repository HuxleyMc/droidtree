//! The agent skill, compiled into the binary so the installed copy always matches it.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::paths::{user_home, write_atomic};

pub const SKILL: &str = include_str!("../skill/SKILL.md");

/// Appended to the installed copy so `doctor` can tell which droidtree wrote it.
const VERSION_MARKER: &str = "<!-- droidtree-version: ";

pub fn contents() -> String {
    format!("{SKILL}\n{VERSION_MARKER}{} -->\n", crate::VERSION)
}

pub fn user_dir() -> PathBuf {
    user_home().join(".claude/skills/droidtree")
}

pub fn project_dir(worktree: &Path) -> PathBuf {
    worktree.join(".claude/skills/droidtree")
}

pub fn install(dir: &Path) -> Result<PathBuf> {
    let path = dir.join("SKILL.md");
    write_atomic(&path, contents().as_bytes())?;
    Ok(path)
}

/// The droidtree version that wrote an installed skill, if the file has a marker.
pub fn installed_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let start = text.rfind(VERSION_MARKER)? + VERSION_MARKER.len();
    let rest = &text[start..];
    Some(rest[..rest.find(" -->")?].trim().to_string())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    Missing,
    Current,
    /// Written by another droidtree version, or edited.
    Outdated(Option<String>),
}

pub fn check(path: &Path) -> Installed {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Installed::Missing;
    };
    if text == contents() {
        Installed::Current
    } else {
        Installed::Outdated(installed_version(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_copy_is_current_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = install(dir.path()).unwrap();
        assert_eq!(check(&path), Installed::Current);
        assert_eq!(installed_version(&path).as_deref(), Some(crate::VERSION));

        let old = contents().replace(crate::VERSION, "0.0.1");
        std::fs::write(&path, old).unwrap();
        assert_eq!(check(&path), Installed::Outdated(Some("0.0.1".into())));
        assert_eq!(check(&dir.path().join("nope.md")), Installed::Missing);
    }

    #[test]
    fn skill_has_frontmatter() {
        assert!(SKILL.starts_with("---\nname: droidtree\ndescription: "));
    }
}
