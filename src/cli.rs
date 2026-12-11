//! Command-line interface.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "droidtree",
    version = crate::VERSION,
    about = "Android emulators per git worktree, for coding agents",
    after_help = "Exit codes: 0 ok, 1 failure, 2 usage, 3 not in a worktree, 4 SDK missing, 5 no template, \
                  6 limit reached, 7 not running, 8 boot timeout, 9 emulator exited, 10 template busy, \
                  11 root unavailable, 12 disk full, 13 bad config."
)]
pub struct Cli {
    /// Act for this worktree instead of the one holding the current folder.
    #[arg(long, global = true, value_name = "PATH")]
    pub worktree: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Build and manage templates: sealed AVDs that instances run from.
    #[command(subcommand)]
    Template(TemplateCommand),

    /// Start this worktree's emulator, or print it if it is already running.
    Up(UpArgs),

    /// Stop this worktree's emulator.
    Down,

    /// List running emulators.
    Ls(JsonArg),

    /// Print `export ANDROID_SERIAL=...` for this worktree's emulator, for direnv.
    Env,
}

#[derive(Debug, Subcommand)]
pub enum TemplateCommand {
    /// Create the template's AVD, cold boot it, provision it and seal it.
    Build {
        name: String,
        /// Also save a boot snapshot, so `up --snapshot` is ready in seconds.
        #[arg(long)]
        snapshot: bool,
    },
    /// List templates.
    Ls(JsonArg),
    /// Delete a template's AVD. Its TOML file is kept.
    Rm { name: String },
}

#[derive(Debug, Args)]
pub struct JsonArg {
    /// Print JSON (stable format).
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct UpArgs {
    /// Template to run; defaults to .droidtree.toml's, then config.toml's `default_template`.
    #[arg(long, short)]
    pub template: Option<String>,
    /// Boot from the template's snapshot (needs `template build --snapshot`).
    #[arg(long)]
    pub snapshot: bool,
    /// Show the emulator window.
    #[arg(long)]
    pub window: bool,
    /// Print JSON (stable format).
    #[arg(long)]
    pub json: bool,
}
