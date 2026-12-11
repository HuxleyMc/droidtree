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
    // HEAD only names the branch; a commit changes the branch's ref file. --git-path finds
    // each in the right place for linked worktrees too.
    let mut watched = vec!["HEAD".to_string(), "packed-refs".into(), "refs/tags".into()];
    watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for name in watched {
        if let Some(path) = git(&["rev-parse", "--git-path", &name])
            && Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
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
