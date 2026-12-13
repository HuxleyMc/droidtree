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
use crate::kept::{self, Kept};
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
    /// Runs the worktree's kept copy, whose changes survive down.
    pub kept: bool,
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
        kept: entry.kept,
        ram_mb: running_avd(ctx, entry).real_ram_mb(),
        started_at: entry.started_at.clone(),
        log: entry.log.clone(),
        current: current.is_some() && entry.worktree.as_deref() == current,
        webview_gpu_crash: crate::gpu::marker(ctx.home, &entry.serial()).exists(),
    }
}

/// The AVD an entry's emulator runs: the worktree's kept copy, or the template.
fn running_avd(ctx: &Ctx<'_>, entry: &Entry) -> Avd {
    match (&entry.worktree, entry.kept) {
        (Some(worktree), true) => kept::avd_for(ctx.home, worktree),
        _ => Avd::new(ctx.home, &entry.template),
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
        if row.kept {
            println!("kept: true");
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
        if args.keep && !entry.kept {
            progress!(
                "this worktree's emulator runs without --keep; run droidtree down, then droidtree up --keep"
            );
        }
        return print_instance(ctx, &entry, args.json);
    }

    let kept = kept::find(ctx.home, &worktree);
    let name = match &kept {
        Some(kept) => {
            if let Some(asked) = &args.template
                && *asked != kept.info.template
            {
                fail!(
                    Usage,
                    "This worktree keeps a copy of template {}, so up runs that. To run {asked} instead, delete \
                     the copy and its changes with droidtree down --discard, then run droidtree up --template {asked}.",
                    kept.info.template
                );
            }
            kept.info.template.clone()
        }
        None => choose_template(ctx, args, &worktree_config)?,
    };
    let template = Template::load(ctx.home, &name)?;
    match &kept {
        Some(kept) => check_kept(ctx, kept, args)?,
        None => check_template(ctx, &name, args)?,
    }
    let keep = args.keep || kept.is_some();
    let sdk = Sdk::locate()?;
    device::start_server(&sdk)?;

    let reserved = reserve(
        ctx,
        &Reservation {
            kind: Kind::Instance,
            worktree: Some(&worktree),
            template: &name,
            snapshot: args.snapshot && !keep,
            window: args.window,
            kept: keep,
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
    match start(ctx, &sdk, &template, &worktree_config, &entry) {
        Ok(entry) => print_instance(ctx, &entry, args.json),
        Err(error) => {
            release(ctx, entry.port)?;
            Err(error)
        }
    }
}

/// Fails unless the template can run, or be copied for --keep.
fn check_template(ctx: &Ctx<'_>, name: &str, args: &UpArgs) -> Result<()> {
    let avd = Avd::new(ctx.home, name);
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
    Ok(())
}

/// Fails if something outside droidtree runs the worktree's kept copy; notes what up ignores.
fn check_kept(ctx: &Ctx<'_>, kept: &Kept, args: &UpArgs) -> Result<()> {
    if let Some(pid) = kept.avd.writable_pid() {
        fail!(
            Failure,
            "Process {pid} is already running this worktree's kept copy, outside droidtree's records. \
             Stop that process, then run droidtree up again."
        );
    }
    if args.snapshot {
        progress!("ignoring --snapshot: this worktree's kept copy always cold boots");
    }
    let built_at = Avd::new(ctx.home, &kept.info.template)
        .build_info()
        .filter(|info| info.sealed)
        .map(|info| info.built_at);
    if built_at.is_some() && built_at != kept.info.template_built_at {
        progress!(
            "template {} was rebuilt or edited after this worktree's copy was made, and the copy keeps the old build; \
             droidtree down --discard starts fresh from the new one",
            kept.info.template
        );
    }
    Ok(())
}

fn start(
    ctx: &Ctx<'_>,
    sdk: &Sdk,
    template: &Template,
    worktree_config: &WorktreeConfig,
    entry: &Entry,
) -> Result<Entry> {
    let (avd, source) = match (&entry.worktree, entry.kept) {
        (Some(worktree), true) => {
            let kept = if let Some(kept) = kept::find(ctx.home, worktree) {
                kept
            } else {
                progress!(
                    "copying template {} for this worktree to keep",
                    entry.template
                );
                kept::create(ctx.home, worktree, &entry.template, &sdk.qemu_img())?
            };
            (
                kept.avd,
                format!("this worktree's kept copy of template {}", entry.template),
            )
        }
        _ => (
            Avd::new(ctx.home, &entry.template),
            format!("template {}", entry.template),
        ),
    };
    let launch = Launch {
        avd: &avd.name,
        avd_home: avd.home_dir(),
        port: entry.port,
        read_only: !entry.kept,
        window: entry.window,
        boot: if entry.snapshot {
            Boot::Snapshot
        } else {
            Boot::Cold
        },
        gpu: template.gpu,
        ram_mb: template.ram_mb(),
        locale: None,
    };
    progress!(
        "starting {} from {source} ({}; log: {})",
        entry.serial(),
        if entry.snapshot {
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
    // Only the Mac's host GPU path lacks the OpenGL ES 3.1 that WebViews on Android 17+ need.
    if cfg!(target_os = "macos")
        && template.gpu == Gpu::Host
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

pub fn down(ctx: &Ctx<'_>, discard: bool) -> Result<()> {
    let worktree = ctx.worktree()?;
    let state = state::read(ctx.home)?;
    match state.for_worktree(&worktree).cloned() {
        Some(entry) => {
            stop_entry(ctx, &entry, discard)?;
            progress!("stopped {}", entry.serial());
        }
        None => progress!("no emulator is running for {}", worktree.display()),
    }
    if discard {
        // Also deletes a copy left unfinished by an interrupted up --keep.
        let avd = kept::avd_for(ctx.home, &worktree);
        if avd.dir.exists() {
            if let Some(pid) = avd.writable_pid() {
                fail!(
                    Failure,
                    "Process {pid} is still running this worktree's kept copy, so droidtree did not delete it. \
                     Stop that process, then run droidtree down --discard again."
                );
            }
            avd.delete()?;
            progress!("deleted this worktree's kept copy; the next up starts clean");
        }
    } else if let Some(kept) = kept::find(ctx.home, &worktree) {
        progress!(
            "this worktree's kept copy of template {} stays for the next up; droidtree down --discard deletes it",
            kept.info.template
        );
    }
    Ok(())
}

/// Stops an instance, if its process is still ours, and forgets it. A kept instance is powered
/// off cleanly so its copy keeps every change, unless `discard` says the copy is going away.
pub fn stop_entry(ctx: &Ctx<'_>, entry: &Entry, discard: bool) -> Result<()> {
    let mut stopped = Ok(());
    if entry.pid.is_some_and(crate::process::alive) {
        let sdk = Sdk::locate()?;
        let device = Device::new(&sdk, entry.serial())?;
        // Only stop the emulator on that port if it is still the run droidtree started.
        let same_run = match (&entry.discovery_path, device.discovery_path()) {
            (Some(recorded), Some(current)) => *recorded == current,
            _ => true,
        };
        match entry.pid {
            Some(pid) if same_run && entry.kept && !discard => {
                progress!(
                    "shutting {} down cleanly so its kept copy saves every change",
                    entry.serial()
                );
                stopped = emulator::power_off(
                    &device,
                    pid,
                    "if it misbehaves after the next up, start fresh with droidtree down --discard.",
                );
                if stopped.is_err() {
                    emulator::stop(&device, Some(pid));
                }
            }
            _ if same_run => emulator::stop(&device, entry.pid),
            Some(pid) => crate::process::terminate(pid, Duration::from_secs(10)),
            None => {}
        }
    }
    release(ctx, entry.port)?;
    crate::gpu::stop_watcher(ctx.home, &entry.serial());
    stopped
}

#[derive(Debug, Serialize)]
struct InstanceList {
    version: u32,
    max_running: u32,
    instances: Vec<InstanceRow>,
    kept: Vec<KeptRow>,
}

/// A worktree's kept copy, running or not, as `ls --json` prints it. Field names are a stable interface.
#[derive(Debug, Serialize)]
struct KeptRow {
    worktree: PathBuf,
    template: String,
    path: PathBuf,
    created_at: String,
    running: bool,
    /// Its worktree is gone; droidtree gc deletes it.
    orphaned: bool,
    /// It belongs to the worktree ls ran in.
    current: bool,
}

fn kept_rows(ctx: &Ctx<'_>, state: &state::State, current: Option<&Path>) -> Vec<KeptRow> {
    kept::list(ctx.home)
        .into_iter()
        .map(|kept| KeptRow {
            current: current == Some(kept.info.worktree.as_path()),
            running: state.entries.iter().any(|entry| {
                entry.kept
                    && entry.process_alive()
                    && entry.worktree.as_deref() == Some(kept.info.worktree.as_path())
            }),
            orphaned: !kept.info.worktree.is_dir(),
            worktree: kept.info.worktree,
            template: kept.info.template,
            path: kept.avd.dir,
            created_at: kept.info.created_at,
        })
        .collect()
}

pub fn ls(ctx: &Ctx<'_>, json: bool) -> Result<()> {
    let current = ctx.worktree().ok();
    let state = state::read(ctx.home)?;
    let rows: Vec<InstanceRow> = state
        .entries
        .iter()
        .map(|entry| row(ctx, entry, current.as_deref()))
        .collect();
    let kept = kept_rows(ctx, &state, current.as_deref());
    let max_running = ctx.config.max_running();
    if json {
        let list = InstanceList {
            version: 1,
            max_running,
            instances: rows,
            kept,
        };
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if rows.is_empty() {
        eprintln!("No droidtree emulators are running (limit {max_running}).");
        print_kept(&kept);
        return Ok(());
    }
    println!(
        "  {:<15} {:<9} {:<18} {:<7} WORKTREE",
        "SERIAL", "STATUS", "TEMPLATE", "RAM"
    );
    for row in &rows {
        let marker = if row.current { "*" } else { " " };
        let owner = match (&row.worktree, row.kept) {
            (Some(dir), true) => format!("{} (kept)", dir.display()),
            (Some(dir), false) => dir.display().to_string(),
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
    print_kept(&kept);
    for row in rows.iter().filter(|row| row.webview_gpu_crash) {
        crate::gpu::report_crash(ctx.home, &row.serial);
    }
    Ok(())
}

/// Lists kept copies that are not running; running ones are in the table already.
fn print_kept(kept: &[KeptRow]) {
    let stopped: Vec<&KeptRow> = kept.iter().filter(|row| !row.running).collect();
    if stopped.is_empty() {
        return;
    }
    println!();
    println!("Kept copies, stopped:");
    for row in stopped {
        let note = if row.orphaned {
            "  (worktree deleted; droidtree gc removes it)"
        } else {
            ""
        };
        println!("  {:<18} {}{note}", row.template, row.worktree.display());
    }
}

pub fn env(ctx: &Ctx<'_>) -> Result<()> {
    let (_, entry) = ctx.instance()?;
    println!("export ANDROID_SERIAL={}", entry.serial());
    Ok(())
}
