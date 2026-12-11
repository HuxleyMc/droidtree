//! `droidtree skill install | show`.

use std::path::PathBuf;

use anyhow::Result;

use super::{Ctx, progress};
use crate::skill;

pub fn install(ctx: &Ctx<'_>, project: bool, dir: Option<PathBuf>) -> Result<()> {
    let target = match (project, dir) {
        (_, Some(dir)) => dir.join("droidtree"),
        (true, None) => skill::project_dir(&ctx.worktree()?),
        (false, None) => skill::user_dir(),
    };
    let path = skill::install(&target)?;
    progress!(
        "installed the droidtree skill for droidtree {}",
        crate::VERSION
    );
    println!("{}", path.display());
    Ok(())
}

pub fn show() {
    print!("{}", skill::SKILL);
}
