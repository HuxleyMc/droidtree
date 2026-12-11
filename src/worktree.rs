//! The git worktree that owns an instance, and its optional `.droidtree.toml`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Deserialize;

use crate::error::fail;
use crate::template::Grant;

/// The worktree root: the nearest folder holding `.git`, which is a file in linked worktrees
/// and a folder in the main checkout.
pub fn find_root(start: &Path) -> Result<PathBuf> {
    let start = std::path::absolute(start)?;
    match start.ancestors().find(|dir| dir.join(".git").exists()) {
        Some(root) => Ok(root.to_path_buf()),
        None => fail!(
            NotInWorktree,
            "{} is not inside a git worktree. Run droidtree from your project, or pass --worktree <path>.",
            start.display()
        ),
    }
}

/// `.droidtree.toml` at the worktree root.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeConfig {
    pub template: Option<String>,
    /// Replaces the template's `reverse` ports, for worktrees running their dev server elsewhere.
    pub reverse: Option<Vec<u16>>,
    /// Added to the template's grants.
    #[serde(default)]
    pub grants: Vec<Grant>,
}

pub const FILE_NAME: &str = ".droidtree.toml";

impl WorktreeConfig {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(FILE_NAME);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        match toml::from_str(&text) {
            Ok(config) => Ok(config),
            Err(error) => fail!(
                BadConfig,
                "{} is not valid: {}",
                path.display(),
                error.message()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_main_checkout_and_linked_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        std::fs::create_dir_all(main.join(".git")).unwrap();
        std::fs::create_dir_all(main.join("src/deep")).unwrap();
        assert_eq!(find_root(&main.join("src/deep")).unwrap(), main);

        let linked = main.join("worktrees/feature");
        std::fs::create_dir_all(linked.join("app")).unwrap();
        std::fs::write(
            linked.join(".git"),
            "gitdir: ../../.git/worktrees/feature\n",
        )
        .unwrap();
        assert_eq!(find_root(&linked.join("app")).unwrap(), linked);
    }

    #[test]
    fn outside_a_worktree_has_its_own_code() {
        let dir = tempfile::tempdir().unwrap();
        let error = find_root(dir.path()).unwrap_err();
        assert_eq!(
            crate::error::classify(&error).0,
            crate::error::Code::NotInWorktree
        );
    }
}
