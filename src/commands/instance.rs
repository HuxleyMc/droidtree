//! `droidtree up | down | ls | env`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::Serialize;

use super::{Ctx, Reservation, Reserved, progress, release, reserve, set_pid};
use crate::avd::Avd;
use crate::cli::UpArgs;
use crate::device::{self, Device};
use crate::emulator::{self, Boot, Launch};
use crate::error::{Code, fail, failure};
use crate::sdk::Sdk;
use crate::state::{self, Entry, Kind};
use crate::template::{self, Gpu, Template};
use crate::worktree::WorktreeConfig;

/// An instance as `ls --json` and `up --json` print it. Field names are a stable interface.
#[derive(Debug, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct InstanceRow {
    pub kind: Kind,
    pub serial: String,
    pub port: u16,
    pub worktree: Option<PathBuf>,
    pub template: String,
    /// running, booting, orphaned (worktree deleted) or stopped.
    pub status: &'static str,
    pub pid: Option<u32>,
    pub snapshot: bool,
    pub window: bool,
    pub ram_mb: Option<u32>,
    pub started_at: String,
    pub log: PathBuf,
    pub current: bool,
    /// A WebView crashed for lack of OpenGL ES 3.1: switch the template to gpu = "software".
    pub webview_gpu_crash: bool,
}

fn status(entry: &Entry) -> &'static str {
    if !entry.process_alive() {
        "stopped"
    } else if entry.worktree.as_deref().is_some_and(|dir| !dir.is_dir()) {
        "orphaned"
    } else if entry.pid.is_none() || entry.discovery_path.is_none() && entry.kind == Kind::Instance
    {
        "booting"
    } else {
        "running"
    }
}

pub fn row(ctx: &Ctx<'_>, entry: &Entry, current: Option<&Path>) -> InstanceRow {
    InstanceRow {
        kind: entry.kind,
        serial: entry.serial(),
        port: entry.port,
        worktree: entry.worktree.clone(),
        template: entry.template.clone(),
        status: status(entry),
        pid: entry.pid,
        snapshot: entry.snapshot,
        window: entry.window,
        ram_mb: Avd::new(ctx.home, &entry.template).real_ram_mb(),
        started_at: entry.started_at.clone(),
        log: entry.log.clone(),
        current: current.is_some() && entry.worktree.as_deref() == current,
        webview_gpu_crash: crate::gpu::marker(ctx.home, &entry.serial()).exists(),
    }
}

fn print_instance(ctx: &Ctx<'_>, entry: &Entry, json: bool) -> Result<()> {
    let row = row(ctx, entry, entry.worktree.as_deref());
    if json {
        println!("{}", serde_json::to_string_pretty(&row)?);
    } else {
        println!("serial: {}", row.serial);
        println!("template: {}", row.template);
        if let Some(worktree) = &row.worktree {
            println!("worktree: {}", worktree.display());
        }
        if let Some(ram) = row.ram_mb {
            println!("ram_mb: {ram}");
        }
    }
    Ok(())
}

/// The template `up` runs: --template, then .droidtree.toml, then config.toml, then the only built one.
fn choose_template(
    ctx: &Ctx<'_>,
    args: &UpArgs,
    worktree_config: &WorktreeConfig,
) -> Result<String> {
    if let Some(name) = args
        .template
        .clone()
        .or_else(|| worktree_config.template.clone())
        .or_else(|| ctx.config.default_template.clone())
    {
        return Ok(name);
    }
    let built: Vec<String> = template::list_names(ctx.home)?
        .into_iter()
        .filter(|name| Avd::new(ctx.home, name).sealed())
        .collect();
    match built.as_slice() {
        [only] => Ok(only.clone()),
        [] => fail!(
            NoTemplate,
            "No template is built. Write one to {}/<name>.toml and run: droidtree template build <name>",
            ctx.home.templates_dir().display()
        ),
        several => fail!(
            NoTemplate,
            "Several templates are built ({}); pick one with --template, or set template in {}",
            several.join(", "),
            crate::worktree::FILE_NAME
        ),
    }
}

/// Waits for an instance another command is starting for this worktree.
fn wait_for_existing(ctx: &Ctx<'_>, port: u16) -> Result<Entry> {
    let deadline = Instant::now() + ctx.config.boot_timeout() + Duration::from_secs(60);
    loop {
        let state = state::read(ctx.home)?;
        let Some(entry) = state.entries.iter().find(|e| e.port == port) else {
            fail!(
                EmulatorExited,
                "Another droidtree command was starting this worktree's emulator, and it stopped. Run droidtree up again."
            );
        };
        if entry.discovery_path.is_some() {
            return Ok(entry.clone());
        }
        if !entry.process_alive() || Instant::now() >= deadline {
            fail!(
                BootTimeout,
                "Another droidtree command is starting this worktree's emulator ({}) and it has not finished. \
                 Check it with droidtree ls.",
                entry.serial()
            );
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn up(ctx: &Ctx<'_>, args: &UpArgs) -> Result<()> {
    let worktree = ctx.worktree()?;
    let worktree_config = WorktreeConfig::load(&worktree)?;

    // Idempotent: a running instance is printed, whatever was asked.
    let state = state::read(ctx.home)?;
    if let Some(entry) = state.for_worktree(&worktree).filter(|e| !e.stale()) {
        let entry = if entry.discovery_path.is_some() {
            entry.clone()
        } else {
            progress!(
                "{} is starting in another command; waiting for it",
                entry.serial()
            );
            wait_for_existing(ctx, entry.port)?
        };
        if let Some(asked) = &args.template
            && *asked != entry.template
        {
            progress!(
                "this worktree already runs template {}; run droidtree down first to switch to {asked}",
                entry.template
            );
        }
        return print_instance(ctx, &entry, args.json);
    }

    let name = choose_template(ctx, args, &worktree_config)?;
    let template = Template::load(ctx.home, &name)?;
    let avd = Avd::new(ctx.home, &name);
    if !avd.sealed() {
        let reason = if avd.exists() {
            "its last build did not finish"
        } else {
            "it is not built"
        };
        fail!(
            NoTemplate,
            "Template {name} cannot run: {reason}. Run: droidtree template build {name}"
        );
    }
    if args.snapshot && !avd.snapshot_exists() {
        fail!(
            NoTemplate,
            "Template {name} has no boot snapshot. Run droidtree up without --snapshot, or rebuild it with: \
             droidtree template build {name} --snapshot"
        );
    }
    if let Some(pid) = avd.writable_pid() {
        fail!(
            TemplateBusy,
            "Template {name} is being built or edited (process {pid}). Wait for that to finish and try again."
        );
    }
    let sdk = Sdk::locate()?;
    device::start_server(&sdk)?;

    let reserved = reserve(
        ctx,
        &Reservation {
            kind: Kind::Instance,
            worktree: Some(&worktree),
            template: &name,
            snapshot: args.snapshot,
            window: args.window,
        },
    )?;
    let entry = match reserved {
        Reserved::New(entry) => entry,
        Reserved::Existing(entry) => {
            progress!(
                "{} was started by another command; waiting for it",
                entry.serial()
            );
            let entry = wait_for_existing(ctx, entry.port)?;
            return print_instance(ctx, &entry, args.json);
        }
    };
    match start(ctx, &sdk, &template, &worktree_config, &entry, args) {
        Ok(entry) => print_instance(ctx, &entry, args.json),
        Err(error) => {
            release(ctx, entry.port)?;
            Err(error)
        }
    }
}

fn start(
    ctx: &Ctx<'_>,
    sdk: &Sdk,
    template: &Template,
    worktree_config: &WorktreeConfig,
    entry: &Entry,
    args: &UpArgs,
) -> Result<Entry> {
    let launch = Launch {
        avd: &entry.template,
        port: entry.port,
        read_only: true,
        window: args.window,
        boot: if args.snapshot {
            Boot::Snapshot
        } else {
            Boot::Cold
        },
        gpu: template.gpu,
        ram_mb: template.ram_mb(),
        locale: None,
    };
    progress!(
        "starting {} from template {} ({}; log: {})",
        entry.serial(),
        entry.template,
        if args.snapshot {
            "snapshot"
        } else {
            "cold boot"
        },
        entry.log.display()
    );
    let emulator = emulator::spawn(sdk, ctx.home, &launch, &entry.log)?;
    let pid = emulator.pid;
    set_pid(ctx, entry.port, pid)?;
    let device = Device::new(sdk, entry.serial())?;
    let booted = emulator::wait_for_boot(&device, &emulator, ctx.config.boot_timeout(), &entry.log)
        .and_then(|()| {
            device.discovery_path().ok_or_else(|| {
                failure(
                    Code::EmulatorExited,
                    format!("{} booted but its console does not answer", entry.serial()),
                )
            })
        })
        .and_then(|path| {
            crate::onboot::run(&device, template, worktree_config)?;
            Ok(path)
        });
    let discovery_path = match booted {
        Ok(path) => path,
        Err(error) => {
            emulator::stop(&device, Some(pid));
            return Err(error);
        }
    };
    if template.gpu == Gpu::Host
        && device.api_level().unwrap_or(0) >= crate::gpu::FIRST_AFFECTED_API
        && let Err(error) = crate::gpu::start_watcher(ctx.home, &entry.serial(), &entry.template)
    {
        progress!("warning: {error:#}");
    }
    state::update(ctx.home, |state| {
        let stored = state.entry_mut(entry.port).ok_or_else(|| {
            anyhow::anyhow!(
                "{} vanished from droidtree's state while booting",
                entry.serial()
            )
        })?;
        stored.discovery_path = Some(discovery_path);
        Ok(stored.clone())
    })
}

pub fn down(ctx: &Ctx<'_>) -> Result<()> {
    let worktree = ctx.worktree()?;
    let state = state::read(ctx.home)?;
    let Some(entry) = state.for_worktree(&worktree).cloned() else {
        progress!("no emulator is running for {}", worktree.display());
        return Ok(());
    };
    stop_entry(ctx, &entry)?;
    progress!("stopped {}", entry.serial());
    Ok(())
}

/// Stops an instance, if its process is still ours, and forgets it.
pub fn stop_entry(ctx: &Ctx<'_>, entry: &Entry) -> Result<()> {
    if entry.pid.is_some_and(crate::process::alive) {
        let sdk = Sdk::locate()?;
        let device = Device::new(&sdk, entry.serial())?;
        // Only stop the emulator on that port if it is still the run droidtree started.
        let same_run = match (&entry.discovery_path, device.discovery_path()) {
            (Some(recorded), Some(current)) => *recorded == current,
            _ => true,
        };
        if same_run {
            emulator::stop(&device, entry.pid);
        } else if let Some(pid) = entry.pid {
            crate::process::terminate(pid, Duration::from_secs(10));
        }
    }
    release(ctx, entry.port)?;
    crate::gpu::stop_watcher(ctx.home, &entry.serial());
    Ok(())
}

#[derive(Debug, Serialize)]
struct InstanceList {
    version: u32,
    max_running: u32,
    instances: Vec<InstanceRow>,
}

pub fn ls(ctx: &Ctx<'_>, json: bool) -> Result<()> {
    let current = ctx.worktree().ok();
    let state = state::read(ctx.home)?;
    let rows: Vec<InstanceRow> = state
        .entries
        .iter()
        .map(|entry| row(ctx, entry, current.as_deref()))
        .collect();
    let max_running = ctx.config.max_running();
    if json {
        let list = InstanceList {
            version: 1,
            max_running,
            instances: rows,
        };
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if rows.is_empty() {
        eprintln!("No droidtree emulators are running (limit {max_running}).");
        return Ok(());
    }
    println!(
        "  {:<15} {:<9} {:<18} {:<7} WORKTREE",
        "SERIAL", "STATUS", "TEMPLATE", "RAM"
    );
    for row in &rows {
        let marker = if row.current { "*" } else { " " };
        let owner = match (&row.worktree, row.kind) {
            (Some(dir), _) => dir.display().to_string(),
            (None, _) => "(template build)".into(),
        };
        let ram = row.ram_mb.map_or_else(|| "-".into(), |mb| format!("{mb}M"));
        println!(
            "{marker} {:<15} {:<9} {:<18} {ram:<7} {owner}",
            row.serial, row.status, row.template
        );
    }
    let running = rows.iter().filter(|row| row.status != "stopped").count();
    eprintln!("{running} of {max_running} running.");
    for row in rows.iter().filter(|row| row.webview_gpu_crash) {
        crate::gpu::report_crash(ctx.home, &row.serial);
    }
    Ok(())
}

pub fn env(ctx: &Ctx<'_>) -> Result<()> {
    let (_, entry) = ctx.instance()?;
    println!("export ANDROID_SERIAL={}", entry.serial());
    Ok(())
}
