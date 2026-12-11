//! Sets `DROIDTREE_BUILD_VERSION`. Releases come from git tags (`v1.2.3`): the release job sets
//! `DROIDTREE_VERSION` from the tag. Other builds use `git describe` against the latest tag, or
//! the Cargo.toml version and commit when there is no tag.

use std::path::Path;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|text| !text.is_empty())
}

fn main() {
    println!("cargo:rerun-if-env-changed=DROIDTREE_VERSION");
    if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
        for name in ["HEAD", "packed-refs", "refs/tags"] {
            let path = Path::new(&git_dir).join(name);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
    let package = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let version = std::env::var("DROIDTREE_VERSION")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|v| v.trim_start_matches('v').to_string())
        .or_else(|| {
            git(&["describe", "--tags", "--match", "v[0-9]*"])
                .map(|d| d.trim_start_matches('v').to_string())
        })
        .or_else(|| git(&["rev-parse", "--short", "HEAD"]).map(|sha| format!("{package}+g{sha}")))
        .unwrap_or(package);
    println!("cargo:rustc-env=DROIDTREE_BUILD_VERSION={version}");
}
