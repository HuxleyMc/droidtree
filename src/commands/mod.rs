//! Command implementations.

mod device;
mod doctor;
pub mod gc;
mod instance;
mod report;
mod skill;
mod template;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;

use crate::cli::{Cli, Command, InternalCommand, SkillCommand, TemplateCommand};
use crate::config::Config;
use crate::error::{Code, fail, failure};
use crate::paths::Home;
use crate::state::{self, Entry, Kind};

/// Progress goes to stderr; stdout carries only results.
macro_rules! progress {
    ($($arg:tt)+) => {
        eprintln!("droidtree: {}", format!($($arg)+))
    };
}
pub(crate) use progress;

pub struct Ctx<'a> {
    pub home: &'a Home,
    pub config: Config,
    worktree_arg: Option<PathBuf>,
}

impl Ctx<'_> {
    /// The worktree this command acts for.
    pub fn worktree(&self) -> Result<PathBuf> {
        let start = match &self.worktree_arg {
            Some(path) => path.clone(),
            None => std::env::current_dir()?,
        };
        crate::worktree::find_root(&start)
    }

    /// This worktree's running instance.
    pub fn instance(&self) -> Result<(PathBuf, Entry)> {
        let worktree = self.worktree()?;
        let state = state::read(self.home)?;
        match state.for_worktree(&worktree) {
            Some(entry) if !entry.stale() && entry.pid.is_some() => Ok((worktree, entry.clone())),
            _ => Err(failure(
                Code::NotRunning,
                format!(
                    "No droidtree emulator is running for {}. Start one with: droidtree up",
                    worktree.display()
                ),
            )),
        }
    }
}

pub fn run(home: &Home, cli: Cli) -> Result<ExitCode> {
    let ctx = Ctx {
        home,
        config: Config::load(home)?,
        worktree_arg: cli.worktree,
    };
    match cli.command {
        Command::Template(command) => match command {
            TemplateCommand::Build { name, snapshot } => template::build(&ctx, &name, snapshot)?,
            TemplateCommand::Edit { name } => template::edit(&ctx, &name)?,
            TemplateCommand::Ls(args) => template::ls(&ctx, args.json)?,
            TemplateCommand::Rm { name } => template::rm(&ctx, &name)?,
        },
        Command::Up(args) => instance::up(&ctx, &args)?,
        Command::Down { discard } => instance::down(&ctx, discard)?,
        Command::Ls(args) => instance::ls(&ctx, args.json)?,
        Command::Env => instance::env(&ctx)?,
        Command::Install { apks } => device::install(&ctx, &apks)?,
        Command::Adb { args } => return device::adb(&ctx, &args),
        Command::Exec { command } => return device::exec(&ctx, &command),
        Command::Gc { dry_run } => gc::run(&ctx, dry_run)?,
        Command::Doctor { json, adb_log } => doctor::run(&ctx, json, adb_log)?,
        Command::Skill(SkillCommand::Install { project, dir }) => {
            skill::install(&ctx, project, dir)?;
        }
        Command::Skill(SkillCommand::Show) => skill::show(),
        Command::Report(args) => report::run(&ctx, &args)?,
        Command::Internal(InternalCommand::WatchGpu { serial, template }) => {
            crate::gpu::watch(home, &serial, &template)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub enum Reserved {
    New(Entry),
    /// This worktree already has an instance, started by another command.
    Existing(Entry),
}

pub struct Reservation<'a> {
    pub kind: Kind,
    pub worktree: Option<&'a Path>,
    pub template: &'a str,
    pub snapshot: bool,
    pub window: bool,
    pub kept: bool,
}

fn describe_entry(entry: &Entry) -> String {
    let owner = match &entry.worktree {
        Some(dir) => dir.display().to_string(),
        None => "(building template)".into(),
    };
    format!("  {}  {}  {owner}", entry.serial(), entry.template)
}

/// Takes a port for a new emulator under the state lock, enforcing `max_running`.
pub fn reserve(ctx: &Ctx<'_>, request: &Reservation<'_>) -> Result<Reserved> {
    let max = ctx.config.max_running();
    let logs = ctx.home.logs_dir();
    state::update(ctx.home, |state| {
        state.entries.retain(Entry::process_alive);
        if let Some(worktree) = request.worktree
            && let Some(entry) = state.for_worktree(worktree)
        {
            return Ok(Reserved::Existing(entry.clone()));
        }
        if state.entries.len() >= usize::try_from(max).unwrap_or(usize::MAX) {
            let running: Vec<String> = state.entries.iter().map(describe_entry).collect();
            fail!(
                LimitReached,
                "droidtree is already running {} emulator(s), its limit (max_running = {max}):\n{}\n\
                 Stop your own with droidtree down, or raise max_running in ~/.droidtree/config.toml if this \
                 machine has memory to spare. droidtree never stops another worktree's emulator.",
                state.entries.len(),
                running.join("\n")
            );
        }
        let Some(port) = state.free_port(state::port_in_use) else {
            fail!(
                LimitReached,
                "No free emulator console port between {} and {}.",
                state::FIRST_PORT,
                state::LAST_PORT
            );
        };
        let log_name = match request.kind {
            Kind::Instance => format!("emulator-{port}.log"),
            Kind::Template => format!("template-{}.log", request.template),
        };
        let entry = Entry {
            kind: request.kind,
            worktree: request.worktree.map(Path::to_path_buf),
            template: request.template.to_string(),
            port,
            pid: None,
            snapshot: request.snapshot,
            window: request.window,
            kept: request.kept,
            started_at: crate::process::now_rfc3339(),
            reserved_unix: state::unix_now(),
            discovery_path: None,
            log: logs.join(log_name),
        };
        state.entries.push(entry.clone());
        Ok(Reserved::New(entry))
    })
}

pub fn set_pid(ctx: &Ctx<'_>, port: u16, pid: u32) -> Result<()> {
    state::update(ctx.home, |state| {
        if let Some(entry) = state.entry_mut(port) {
            entry.pid = Some(pid);
        }
        Ok(())
    })
}

pub fn release(ctx: &Ctx<'_>, port: u16) -> Result<()> {
    state::update(ctx.home, |state| {
        state.remove_port(port);
        Ok(())
    })
}

/// Fails when a template's AVD cannot be written: instances run from it, or an emulator runs it writable.
pub fn ensure_template_idle(ctx: &Ctx<'_>, name: &str) -> Result<()> {
    let state = state::read(ctx.home)?;
    // A kept instance reads the template only while copying it, before its emulator starts.
    let users: Vec<String> = state
        .using_template(name)
        .filter(|entry| entry.process_alive() && !(entry.kept && entry.pid.is_some()))
        .map(describe_entry)
        .collect();
    if !users.is_empty() {
        fail!(
            TemplateBusy,
            "Template {name} is in use; writing to it would corrupt these emulators:\n{}\n\
             Wait for them to stop (each worktree runs droidtree down) and try again.",
            users.join("\n")
        );
    }
    if let Some(pid) = crate::avd::Avd::new(ctx.home, name).writable_pid() {
        fail!(
            TemplateBusy,
            "Template {name} is running writable as process {pid} (a template build or edit). \
             Wait for it to finish and try again."
        );
    }
    Ok(())
}
