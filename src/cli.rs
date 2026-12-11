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

    /// Stop this worktree's emulator. A kept one is shut down cleanly and its copy stays.
    Down {
        /// Also delete this worktree's kept copy, so the next up starts clean.
        #[arg(long)]
        discard: bool,
    },

    /// List running emulators.
    Ls(JsonArg),

    /// Print "export ANDROID_SERIAL=..." for this worktree's emulator, for direnv.
    Env,

    /// Install APKs (several are installed together as splits), then apply the template's grants.
    Install {
        #[arg(required = true, value_name = "APK")]
        apks: Vec<PathBuf>,
    },

    /// Run adb against this worktree's emulator. Exits with adb's exit code.
    #[command(disable_help_flag = true)]
    Adb {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "ARGS"
        )]
        args: Vec<String>,
    },

    /// Run a command with ANDROID_SERIAL set to this worktree's emulator. Exits with its exit code.
    Exec {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            required = true,
            value_name = "CMD"
        )]
        command: Vec<String>,
    },

    /// Stop emulators whose worktree is gone, forget stopped ones, and delete kept copies of deleted
    /// worktrees and temp files crashed emulators left.
    Gc {
        /// Only print what would be done.
        #[arg(long)]
        dry_run: bool,
    },

    /// Check the SDK, templates, limits and the installed skill.
    Doctor {
        /// Print JSON (stable format).
        #[arg(long)]
        json: bool,
        /// Also print the last 60 lines of the adb server's log.
        #[arg(long)]
        adb_log: bool,
    },

    /// Install or print the agent skill (SKILL.md) built into this binary.
    #[command(subcommand)]
    Skill(SkillCommand),

    /// Open a prefilled GitHub issue about a droidtree bug. Nothing is sent: you review and submit it.
    Report(ReportArgs),

    #[command(subcommand, hide = true)]
    Internal(InternalCommand),
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// Write the skill to ~/.claude/skills/droidtree/SKILL.md.
    Install {
        /// Write it to this worktree's .claude/skills/droidtree/ instead.
        #[arg(long, conflicts_with = "dir")]
        project: bool,
        /// Write it to <DIR>/droidtree/SKILL.md instead, for other agents' skill folders.
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// Print the skill.
    Show,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum FiledBy {
    Agent,
    Human,
}

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Issue title.
    #[arg(long)]
    pub title: String,
    /// What was run and what happened, in plain words; "-" reads it from stdin.
    #[arg(long)]
    pub summary: String,
    /// What should have happened.
    #[arg(long)]
    pub expected: Option<String>,
    /// Print the URL and report instead of opening the browser.
    #[arg(long)]
    pub print: bool,
    /// Who is filing; by default an agent when stdout is not a terminal.
    #[arg(long, value_enum)]
    pub filed_by: Option<FiledBy>,
}

/// Used by droidtree itself.
#[derive(Debug, Subcommand)]
pub enum InternalCommand {
    /// Follow an instance's log for the WebView graphics crash.
    WatchGpu {
        #[arg(long)]
        serial: String,
        #[arg(long)]
        template: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum TemplateCommand {
    /// Create the template's AVD, cold boot it, provision it and seal it.
    Build {
        name: String,
        /// Also save a boot snapshot, so up --snapshot is ready in seconds.
        #[arg(long)]
        snapshot: bool,
    },
    /// Boot a template with a window for changes by hand, then seal it again.
    Edit { name: String },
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
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an independent command-line flag"
)]
pub struct UpArgs {
    /// Template to run; defaults to .droidtree.toml's, then config.toml's default_template.
    #[arg(long, short)]
    pub template: Option<String>,
    /// Boot from the template's snapshot (needs template build --snapshot).
    #[arg(long, conflicts_with = "keep")]
    pub snapshot: bool,
    /// Run a copy of the template that this worktree keeps across down and up. Once made, every
    /// up uses it until down --discard.
    #[arg(long)]
    pub keep: bool,
    /// Show the emulator window.
    #[arg(long)]
    pub window: bool,
    /// Print JSON (stable format).
    #[arg(long)]
    pub json: bool,
}
