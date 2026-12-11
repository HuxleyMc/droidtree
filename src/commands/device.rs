//! `droidtree install | adb | exec`: commands aimed at this worktree's emulator.

use std::path::PathBuf;
use std::process::{Command, ExitCode, ExitStatus};

use anyhow::{Context, Result};

use super::{Ctx, progress};
use crate::device::{Device, shell_quote};
use crate::error::{Code, fail, failure};
use crate::sdk::{Sdk, Tool};
use crate::template::{Grant, Template};
use crate::worktree::WorktreeConfig;

/// The exit code a shell would report: the status, or 128 + signal.
fn exit_code(status: ExitStatus) -> ExitCode {
    use std::os::unix::process::ExitStatusExt;
    let code = status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

pub fn adb(ctx: &Ctx<'_>, args: &[String]) -> Result<ExitCode> {
    let (_, entry) = ctx.instance()?;
    let sdk = Sdk::locate()?;
    crate::gpu::report_crash(ctx.home, &entry.serial());
    let status = Command::new(sdk.require(Tool::Adb)?)
        .arg("-s")
        .arg(entry.serial())
        .args(args)
        .status()
        .context("running adb")?;
    Ok(exit_code(status))
}

pub fn exec(ctx: &Ctx<'_>, command: &[String]) -> Result<ExitCode> {
    let (_, entry) = ctx.instance()?;
    crate::gpu::report_crash(ctx.home, &entry.serial());
    let Some((program, args)) = command.split_first() else {
        fail!(
            Usage,
            "exec needs a command: droidtree exec -- <cmd> [args...]"
        );
    };
    let status = match Command::new(program)
        .args(args)
        .env("ANDROID_SERIAL", entry.serial())
        .status()
    {
        Ok(status) => status,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fail!(Failure, "{program}: command not found");
        }
        Err(error) => return Err(error).with_context(|| format!("running {program}")),
    };
    Ok(exit_code(status))
}

/// The template's grants plus the worktree's.
fn grants(template: &Template, worktree: &WorktreeConfig) -> Vec<Grant> {
    template
        .grants
        .iter()
        .chain(&worktree.grants)
        .cloned()
        .collect()
}

pub fn install(ctx: &Ctx<'_>, apks: &[PathBuf]) -> Result<()> {
    let (worktree, entry) = ctx.instance()?;
    for apk in apks {
        if !apk.is_file() {
            fail!(Failure, "{} does not exist", apk.display());
        }
    }
    let sdk = Sdk::locate()?;
    let device = Device::new(&sdk, entry.serial())?;
    let paths: Vec<String> = apks
        .iter()
        .map(|apk| apk.to_string_lossy().into_owned())
        .collect();
    let mut args = vec![
        if apks.len() > 1 {
            "install-multiple"
        } else {
            "install"
        },
        "-r",
        "-t",
    ];
    args.extend(paths.iter().map(String::as_str));
    progress!("installing on {}", entry.serial());
    let output = device
        .run_long(&args, std::time::Duration::from_secs(600))
        .map_err(|error| failure(Code::Failure, format!("adb install failed: {error:#}")))?;
    if !output.trim().is_empty() {
        eprintln!("{}", output.trim());
    }

    let template = Template::load(ctx.home, &entry.template)?;
    let worktree_config = WorktreeConfig::load(&worktree)?;
    let mut failures = Vec::new();
    let mut applied = false;
    for grant in grants(&template, &worktree_config) {
        if !device.package_installed(&grant.package) {
            continue;
        }
        applied = true;
        for permission in grant.qualified_permissions() {
            let command = format!(
                "pm grant {} {}",
                shell_quote(&grant.package),
                shell_quote(&permission)
            );
            match device.shell(&command) {
                Ok(_) => progress!("granted {permission} to {}", grant.package),
                Err(error) => {
                    failures.push(format!("{permission} for {}: {error:#}", grant.package));
                }
            }
        }
    }
    if !applied {
        progress!(
            "no permission grants to apply: template {} and {} name none for an installed package",
            entry.template,
            crate::worktree::FILE_NAME
        );
    }
    crate::gpu::report_crash(ctx.home, &entry.serial());
    if !failures.is_empty() {
        fail!(
            Failure,
            "Installed, but some grants failed (the app may not declare these permissions):\n  {}",
            failures.join("\n  ")
        );
    }
    Ok(())
}
