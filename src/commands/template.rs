//! `droidtree template build | ls | rm`.

use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

use super::{
    Ctx, Reservation, Reserved, ensure_template_idle, progress, release, reserve, set_pid,
};
use crate::avd::{Avd, BuildInfo, run_accepting_licences};
use crate::device::{self, Device};
use crate::emulator::{self, Boot, Launch};
use crate::error::{Code, fail, failure};
use crate::sdk::{Sdk, Tool};
use crate::state::{self, Entry, Kind};
use crate::template::{self, Template, parse_size};

/// The emulator refuses to set up a data partition unless 120% of its size is free, even though
/// the file is sparse.
fn check_disk(ctx: &Ctx<'_>, template: &Template, snapshot: bool) -> Result<()> {
    let partition = parse_size(template.data_partition()).unwrap_or(0);
    let mut needed = partition / 5 * 6;
    if snapshot {
        // A boot snapshot holds the guest's RAM and then some.
        needed += u64::from(template.ram_mb()) * 1024 * 1024 * 2;
    }
    let dir = ctx.home.avd_dir();
    if let Some(free) = crate::host::free_bytes(&dir)
        && free < needed
    {
        fail!(
            DiskFull,
            "Building needs {:.1} GB free on the disk holding {}, but only {:.1} GB is free. \
             Free some space, or lower data_partition in the template.",
            crate::host::gib(needed),
            dir.display(),
            crate::host::gib(free)
        );
    }
    Ok(())
}

fn ensure_image(ctx: &Ctx<'_>, sdk: &Sdk, template: &Template) -> Result<()> {
    let image = template.image()?;
    let host_abi = crate::host::image_abi();
    if image.abi != host_abi {
        fail!(
            BadConfig,
            "system_image {} is for {}, but this machine runs {host_abi} images at full speed. Leave the ABI off \
             (\"system-images;{};{}\") and droidtree uses this machine's.",
            image.package,
            image.abi,
            image.platform,
            image.tag
        );
    }
    if sdk.image_installed(&image) {
        return Ok(());
    }
    progress!(
        "installing system image {} (this can take several minutes)",
        image.package
    );
    let mut command = sdk.java_tool(Tool::Sdkmanager, ctx.home)?;
    command.args(["--install", &image.package]);
    let out = run_accepting_licences(&mut command)?;
    if !out.status.success() || !sdk.image_installed(&image) {
        fail!(
            SdkMissing,
            "sdkmanager could not install {}:\n{}{}",
            image.package,
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .rev()
                .take(10)
                .collect::<Vec<_>>()
                .join("\n"),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

/// The template with what it inherits filled in, and the AVD it is built from, if any.
fn resolve(ctx: &Ctx<'_>, name: &str) -> Result<(Template, Option<Avd>)> {
    let mut template = Template::load(ctx.home, name)?;
    let Some(from) = template.from.clone() else {
        return Ok((template, None));
    };
    let parent = Template::load(ctx.home, &from)?;
    if template.data_partition.is_some() && template.data_partition != parent.data_partition {
        fail!(
            BadConfig,
            "template {name} is built from {from}, so it keeps {from}'s data_partition; remove data_partition from it"
        );
    }
    if template.system_image.is_some() && template.system_image != parent.system_image {
        fail!(
            BadConfig,
            "template {name} is built from {from}, so it keeps {from}'s system_image; remove system_image from it"
        );
    }
    template.inherit(&parent);
    let parent_avd = Avd::new(ctx.home, &from);
    if !parent_avd.sealed() {
        fail!(
            NoTemplate,
            "template {name} is built from {from}, which is not built. Run: droidtree template build {from}"
        );
    }
    Ok((template, Some(parent_avd)))
}

struct Run {
    pid: u32,
    device: Device,
}

fn launch(ctx: &Ctx<'_>, sdk: &Sdk, entry: &Entry, launch: &Launch<'_>) -> Result<Run> {
    let emulator = emulator::spawn(sdk, ctx.home, launch, &entry.log)?;
    let pid = emulator.pid;
    set_pid(ctx, entry.port, pid)?;
    let device = Device::new(sdk, entry.serial())?;
    let mut booted =
        emulator::wait_for_boot(&device, &emulator, ctx.config.boot_timeout(), &entry.log);
    if booted.is_ok() {
        if launch.locale.is_some() {
            progress!("waiting for Android to apply the locale");
            booted = emulator::wait_for_locale_change(&device, &entry.log);
        } else {
            emulator::settle(&device);
        }
    }
    if let Err(error) = booted {
        emulator::stop(&device, Some(pid));
        return Err(error);
    }
    Ok(Run { pid, device })
}

/// Shuts the emulator down cleanly so the AVD keeps every change.
fn seal(run: &Run) -> Result<()> {
    progress!("shutting down to seal the template");
    let result = emulator::power_off(&run.device, run.pid, "build the template again.");
    if result.is_err() {
        emulator::stop(&run.device, Some(run.pid));
    }
    result
}

/// The first time any emulator opens an image holding a snapshot, it rewrites part of the
/// image's metadata, even with `-read-only`. Doing that here, before any instance shares the
/// template, means instances never write to it.
fn settle_snapshot_image(ctx: &Ctx<'_>, sdk: &Sdk, entry: &Entry, base: &Launch<'_>) -> Result<()> {
    let launch = Launch {
        read_only: true,
        boot: Boot::Cold,
        ..base.clone()
    };
    let emulator = emulator::spawn(sdk, ctx.home, &launch, &entry.log)?;
    set_pid(ctx, entry.port, emulator.pid)?;
    let device = Device::new(sdk, entry.serial())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    // The console answers once qemu has opened its disks.
    while device.emu(&["avd", "name"]).is_err() {
        if emulator.exit_status().is_some() || std::time::Instant::now() >= deadline {
            emulator::stop(&device, Some(emulator.pid));
            fail!(
                EmulatorExited,
                "The emulator did not start read-only from the new snapshot. Its log: {}",
                entry.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    std::thread::sleep(Duration::from_secs(3));
    emulator::stop(&device, Some(emulator.pid));
    Ok(())
}

/// Boots the sealed AVD once more and saves the boot snapshot instances load.
fn save_snapshot(ctx: &Ctx<'_>, sdk: &Sdk, entry: &Entry, base: &Launch<'_>) -> Result<()> {
    progress!("booting again to save a snapshot");
    let avd = Avd::new(ctx.home, &entry.template);
    avd.remove_snapshot()?;
    let launch_args = Launch {
        locale: None,
        ..base.clone()
    };
    let run = launch(ctx, sdk, entry, &launch_args)?;
    progress!("waiting for Android to finish writing after boot (up to 5 minutes)");
    if !emulator::wait_for_quiet_disk(&run.device, Duration::from_secs(300)) {
        progress!("Android is still writing to disk; saving the snapshot anyway");
    }
    progress!("saving snapshot default_boot");
    let saved = run.device.emu_within(
        &["avd", "snapshot", "save", "default_boot"],
        Duration::from_secs(600),
    );
    if let Err(error) = saved {
        emulator::stop(&run.device, Some(run.pid));
        return Err(error.context("saving the boot snapshot"));
    }
    // Power off rather than `emu kill`, so the disk is closed cleanly: cold boots use the state
    // after this point.
    seal(&run)?;
    settle_snapshot_image(ctx, sdk, entry, &launch_args)?;
    if !avd.snapshot_exists() {
        fail!(
            Failure,
            "the emulator reported saving the boot snapshot, but {} has none",
            avd.dir.display()
        );
    }
    avd.freeze_snapshot()
}

pub fn build(ctx: &Ctx<'_>, name: &str, snapshot: bool) -> Result<()> {
    let (template, parent) = resolve(ctx, name)?;
    template.check_root(name)?;
    crate::provision::check_files(name, &template)?;
    let sdk = Sdk::locate()?;
    for tool in [Tool::Emulator, Tool::Adb] {
        sdk.require(tool)?;
    }
    if parent.is_none() {
        sdk.require(Tool::Avdmanager)?;
    }
    ensure_template_idle(ctx, name)?;
    check_disk(ctx, &template, snapshot)?;
    if parent.is_none() {
        ensure_image(ctx, &sdk, &template)?;
    }
    device::start_server(&sdk)?;

    let reserved = reserve(
        ctx,
        &Reservation {
            kind: Kind::Template,
            worktree: None,
            template: name,
            snapshot,
            window: false,
            kept: false,
        },
    )?;
    let Reserved::New(entry) = reserved else {
        unreachable!("template builds have no worktree")
    };
    let result = build_reserved(
        ctx,
        &sdk,
        name,
        &template,
        parent.as_ref(),
        snapshot,
        &entry,
    );
    release(ctx, entry.port)?;
    result?;
    let avd = Avd::new(ctx.home, name);
    let ram = avd
        .real_ram_mb()
        .map_or_else(|| "unknown".into(), |mb| format!("{mb} MB"));
    progress!(
        "template {name} is built (guest RAM {ram}{})",
        if snapshot { ", with snapshot" } else { "" }
    );
    println!("{name}");
    Ok(())
}

fn build_reserved(
    ctx: &Ctx<'_>,
    sdk: &Sdk,
    name: &str,
    template: &Template,
    parent: Option<&Avd>,
    snapshot: bool,
    entry: &Entry,
) -> Result<()> {
    let avd = Avd::new(ctx.home, name);
    let image = template.image()?;
    if let Some(parent) = parent {
        progress!("copying template {}", parent.name);
        avd.clone_from(parent)?;
        // The parent's boot snapshot is of no use here, and keeping it inside the disk images
        // makes them grow faster.
        avd.drop_disk_snapshots(&sdk.qemu_img())?;
    } else {
        progress!("creating AVD {name} from {}", image.package);
        avd.delete()?;
        avd.create(sdk, ctx.home, &image, template.device.as_deref())?;
    }
    avd.configure(template)?;
    let mut info = BuildInfo {
        sealed: false,
        snapshot: false,
        system_image: image.package.clone(),
        built_at: crate::process::now_rfc3339(),
        droidtree_version: crate::VERSION.to_string(),
    };
    avd.write_build_info(&info)?;

    let avd_home = ctx.home.avd_dir();
    let base = Launch {
        avd: name,
        avd_home: &avd_home,
        port: entry.port,
        read_only: false,
        window: false,
        boot: Boot::Cold,
        gpu: template.gpu,
        ram_mb: template.ram_mb(),
        locale: template.settings.locale.as_deref(),
    };
    progress!(
        "cold booting {} on {} (log: {})",
        name,
        entry.serial(),
        entry.log.display()
    );
    let run = launch(ctx, sdk, entry, &base)?;
    progress!("provisioning");
    if let Err(error) = crate::provision::run(&run.device, template) {
        emulator::stop(&run.device, Some(run.pid));
        return Err(error);
    }
    seal(&run)?;
    if snapshot {
        save_snapshot(ctx, sdk, entry, &base)?;
        info.snapshot = true;
    }
    info.sealed = true;
    avd.write_build_info(&info)
}

pub fn edit(ctx: &Ctx<'_>, name: &str) -> Result<()> {
    use std::io::IsTerminal;
    let template = Template::load(ctx.home, name)?;
    let avd = Avd::new(ctx.home, name);
    let Some(mut info) = avd.build_info().filter(|info| info.sealed && avd.exists()) else {
        fail!(
            NoTemplate,
            "Template {name} is not built. Run: droidtree template build {name}"
        );
    };
    if !std::io::stdin().is_terminal() {
        fail!(
            Usage,
            "template edit waits for you to press Enter, so it needs a terminal. Agents should not edit templates."
        );
    }
    let sdk = Sdk::locate()?;
    ensure_template_idle(ctx, name)?;
    device::start_server(&sdk)?;
    let Reserved::New(entry) = reserve(
        ctx,
        &Reservation {
            kind: Kind::Template,
            worktree: None,
            template: name,
            snapshot: false,
            window: true,
            kept: false,
        },
    )?
    else {
        unreachable!("template edits have no worktree")
    };
    info.sealed = false;
    avd.write_build_info(&info)?;
    let result = edit_reserved(ctx, &sdk, &template, &entry, &mut info);
    release(ctx, entry.port)?;
    result
}

fn edit_reserved(
    ctx: &Ctx<'_>,
    sdk: &Sdk,
    template: &Template,
    entry: &Entry,
    info: &mut BuildInfo,
) -> Result<()> {
    let avd = Avd::new(ctx.home, &entry.template);
    let avd_home = ctx.home.avd_dir();
    let base = Launch {
        avd: &entry.template,
        avd_home: &avd_home,
        port: entry.port,
        read_only: false,
        window: true,
        boot: Boot::Cold,
        gpu: template.gpu,
        ram_mb: template.ram_mb(),
        locale: None,
    };
    progress!(
        "booting {} with a window on {}",
        entry.template,
        entry.serial()
    );
    let run = launch(ctx, sdk, entry, &base)?;
    progress!(
        "make your changes in the emulator window, then press Enter here to seal the template"
    );
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
        let _ = sender.send(());
    });
    loop {
        if receiver.recv_timeout(Duration::from_millis(500)).is_ok() {
            break;
        }
        if !crate::process::alive(run.pid) {
            // Closing the window stops the emulator without flushing Android's disk.
            info.sealed = true;
            avd.write_build_info(info)?;
            fail!(
                Failure,
                "The emulator window was closed before sealing, so the last changes may be lost. \
                 Next time press Enter here instead of closing the window. Check the template with \
                 droidtree template edit {}",
                entry.template
            );
        }
    }
    seal(&run)?;
    if info.snapshot {
        let headless = Launch {
            window: false,
            ..base.clone()
        };
        save_snapshot(ctx, sdk, entry, &headless)?;
    }
    info.sealed = true;
    info.built_at = crate::process::now_rfc3339();
    avd.write_build_info(info)?;
    progress!("template {} is sealed", entry.template);
    Ok(())
}

#[derive(Debug, Serialize)]
struct TemplateRow {
    name: String,
    system_image: Option<String>,
    from: Option<String>,
    play_store: bool,
    built: bool,
    snapshot: bool,
    gpu: template::Gpu,
    ram_mb: u32,
    /// What the emulator really gave the guest, from the last writable run.
    real_ram_mb: Option<u32>,
    running: usize,
    built_at: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct TemplateList {
    version: u32,
    templates: Vec<TemplateRow>,
}

pub fn ls(ctx: &Ctx<'_>, json: bool) -> Result<()> {
    let state = state::read(ctx.home)?;
    let mut rows = Vec::new();
    for name in template::list_names(ctx.home)? {
        let avd = Avd::new(ctx.home, &name);
        let info = avd.build_info().filter(|_| avd.exists());
        let running = state
            .using_template(&name)
            .filter(|entry| entry.process_alive())
            .count();
        let row = match resolve(ctx, &name) {
            Ok((template, _)) => TemplateRow {
                play_store: template.image().is_ok_and(|image| image.play_store()),
                system_image: template.system_image.clone(),
                from: template.from.clone(),
                built: info.as_ref().is_some_and(|i| i.sealed),
                snapshot: info.as_ref().is_some_and(|i| i.snapshot) && avd.snapshot_exists(),
                gpu: template.gpu,
                ram_mb: template.ram_mb(),
                real_ram_mb: avd.real_ram_mb(),
                running,
                built_at: info.map(|i| i.built_at),
                error: None,
                name,
            },
            Err(error) => TemplateRow {
                system_image: None,
                from: None,
                play_store: false,
                built: info.as_ref().is_some_and(|i| i.sealed),
                snapshot: false,
                gpu: template::Gpu::Host,
                ram_mb: 0,
                real_ram_mb: None,
                running,
                built_at: info.map(|i| i.built_at),
                error: Some(format!("{error:#}")),
                name,
            },
        };
        rows.push(row);
    }
    if json {
        let list = TemplateList {
            version: 1,
            templates: rows,
        };
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if rows.is_empty() {
        eprintln!(
            "No templates. Write one to {}/<name>.toml, then run: droidtree template build <name>",
            ctx.home.templates_dir().display()
        );
        return Ok(());
    }
    println!(
        "{:<20} {:<9} {:<8} {:<8} {:<7} SYSTEM IMAGE",
        "NAME", "BUILT", "RAM", "GPU", "RUNNING"
    );
    for row in rows {
        let built = match (row.built, row.snapshot) {
            (true, true) => "snapshot",
            (true, false) => "yes",
            _ => "no",
        };
        let ram = row.real_ram_mb.unwrap_or(row.ram_mb);
        let gpu = match row.gpu {
            template::Gpu::Host => "host",
            template::Gpu::Software => "software",
        };
        let image = row.error.as_deref().map_or_else(
            || row.system_image.clone().unwrap_or_default(),
            |error| format!("invalid: {error}"),
        );
        println!(
            "{:<20} {built:<9} {:<8} {gpu:<8} {:<7} {image}",
            row.name,
            format!("{ram}M"),
            row.running
        );
    }
    Ok(())
}

pub fn rm(ctx: &Ctx<'_>, name: &str) -> Result<()> {
    template::validate_name(name)?;
    let avd = Avd::new(ctx.home, name);
    if !avd.dir.exists() && !avd.ini.exists() {
        return Err(failure(
            Code::NoTemplate,
            format!(
                "Template {name} has no AVD to delete. List templates with: droidtree template ls"
            ),
        ));
    }
    ensure_template_idle(ctx, name)?;
    avd.delete()?;
    progress!(
        "deleted template {name}'s AVD; {} is kept, so it can be built again",
        ctx.home.template_file(name).display()
    );
    Ok(())
}
