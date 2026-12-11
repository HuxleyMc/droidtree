//! `droidtree doctor`: what works on this machine and what to fix.

use std::path::PathBuf;
use std::process::Command;

use anyhow::Result;
use serde::Serialize;

use super::Ctx;
use crate::avd::Avd;
use crate::error::fail;
use crate::host;
use crate::sdk::{Sdk, Tool};
use crate::skill::{self, Installed};
use crate::state;
use crate::template::{self, Template};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub status: Status,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

fn check(name: &str, status: Status, detail: impl Into<String>, path: Option<PathBuf>) -> Check {
    Check {
        name: name.to_string(),
        status,
        detail: detail.into(),
        path,
    }
}

fn sdk_checks(checks: &mut Vec<Check>) {
    let sdk = match Sdk::locate() {
        Ok(sdk) => sdk,
        Err(error) => {
            checks.push(check(
                "android sdk",
                Status::Fail,
                format!("{error:#}"),
                None,
            ));
            return;
        }
    };
    checks.push(check(
        "android sdk",
        Status::Ok,
        "found",
        Some(sdk.root().to_path_buf()),
    ));
    for tool in Tool::ALL {
        let path = sdk.path(tool);
        // emulator and adb are needed for everything; the others only to build templates.
        let missing = if matches!(tool, Tool::Emulator | Tool::Adb) {
            Status::Fail
        } else {
            Status::Warn
        };
        let (status, detail) = if path.exists() {
            let version = sdk
                .version(tool)
                .unwrap_or_else(|| "unknown version".into());
            (Status::Ok, format!("available, {version}"))
        } else {
            (missing, "missing".to_string())
        };
        checks.push(check(tool.name(), status, detail, Some(path)));
    }
    let java_on_path = Command::new("java")
        .arg("-version")
        .output()
        .is_ok_and(|out| out.status.success());
    let java = match Sdk::java_home() {
        Some(home) => check(
            "java",
            Status::Ok,
            "available for avdmanager and sdkmanager",
            Some(home),
        ),
        None if java_on_path => check("java", Status::Ok, "java on PATH", None),
        None => check(
            "java",
            Status::Warn,
            "no JDK found; template build needs one for avdmanager. Install Android Studio or set JAVA_HOME.",
            None,
        ),
    };
    checks.push(java);
}

fn template_checks(ctx: &Ctx<'_>, checks: &mut Vec<Check>) -> Result<()> {
    let names = template::list_names(ctx.home)?;
    let built = names
        .iter()
        .filter(|name| Avd::new(ctx.home, name).sealed())
        .count();
    let status = if built == 0 { Status::Warn } else { Status::Ok };
    let detail = if names.is_empty() {
        "none; write one, then run droidtree template build <name>".to_string()
    } else {
        format!("{} defined, {built} built", names.len())
    };
    checks.push(check(
        "templates",
        status,
        detail,
        Some(ctx.home.templates_dir()),
    ));
    for name in &names {
        if let Err(error) = Template::load(ctx.home, name) {
            checks.push(check(
                &format!("template {name}"),
                Status::Warn,
                format!("{error:#}"),
                None,
            ));
        }
    }
    Ok(())
}

fn skill_check(name: &str, path: PathBuf, install_hint: &str) -> Check {
    match skill::check(&path) {
        Installed::Current => check(name, Status::Ok, "installed and current", Some(path)),
        Installed::Missing => check(
            name,
            Status::Warn,
            format!("not installed; run {install_hint}"),
            Some(path),
        ),
        Installed::Outdated(version) => check(
            name,
            Status::Warn,
            format!(
                "installed from droidtree {}, this is {}; run {install_hint}",
                version.as_deref().unwrap_or("(unknown)"),
                crate::VERSION
            ),
            Some(path),
        ),
    }
}

/// The limit, running instances, disk space and leftover temp files.
fn runtime_checks(ctx: &Ctx<'_>, checks: &mut Vec<Check>) -> Result<()> {
    let state = state::read(ctx.home)?;
    let max = ctx.config.max_running();
    let source = if ctx.config.max_running.is_some() {
        "config.toml"
    } else {
        "from host RAM"
    };
    checks.push(check(
        "limit",
        Status::Ok,
        format!(
            "{} of {max} running (max_running {source})",
            state.entries.len()
        ),
        Some(ctx.home.config_file()),
    ));
    let stopped = state.entries.iter().filter(|entry| entry.stale()).count();
    if stopped > 0 {
        checks.push(check(
            "instances",
            Status::Warn,
            format!("{stopped} stopped or orphaned (worktree deleted); run droidtree gc"),
            Some(ctx.home.state_file()),
        ));
    }

    let avd_dir = ctx.home.avd_dir();
    if let Some(free) = host::free_bytes(&avd_dir) {
        let status = if host::gib(free) < 10.0 {
            Status::Warn
        } else {
            Status::Ok
        };
        checks.push(check(
            "disk",
            status,
            format!("{:.0} GB free", host::gib(free)),
            Some(avd_dir),
        ));
    }

    let leftovers = crate::commands::gc::orphaned_overlays();
    if !leftovers.is_empty() {
        let bytes: u64 = leftovers.iter().map(|l| l.bytes).sum();
        checks.push(check(
            "temp files",
            Status::Warn,
            format!(
                "{} file(s), {}, left behind by crashed emulators; run droidtree gc",
                leftovers.len(),
                host::human_size(bytes)
            ),
            Some(host::emulator_temp_dir()),
        ));
    }

    Ok(())
}

pub fn checks(ctx: &Ctx<'_>) -> Result<Vec<Check>> {
    let mut checks = vec![check(
        "droidtree",
        Status::Ok,
        crate::VERSION,
        Some(ctx.home.root().to_path_buf()),
    )];

    let arch = std::env::consts::ARCH;
    let ram = host::ram_bytes().map_or_else(
        || "unknown RAM".into(),
        |b| format!("{:.0} GB RAM", host::gib(b)),
    );
    let (host_status, support) = if host::supported() {
        (Status::Ok, "")
    } else {
        (
            Status::Warn,
            "; droidtree supports Apple Silicon Macs and x86_64 Linux",
        )
    };
    checks.push(check(
        "host",
        host_status,
        format!("{}, {arch}, {ram}{support}", host::os_name()),
        None,
    ));
    if let Some(usable) = host::kvm_usable() {
        checks.push(if usable {
            check("kvm", Status::Ok, "usable", Some("/dev/kvm".into()))
        } else {
            check(
                "kvm",
                Status::Fail,
                "the emulator needs KVM: turn on virtualization in the firmware, then add yourself to the \
                 kvm group (sudo usermod -aG kvm $USER) and log in again",
                Some("/dev/kvm".into()),
            )
        });
    }

    sdk_checks(&mut checks);

    runtime_checks(ctx, &mut checks)?;
    template_checks(ctx, &mut checks)?;

    checks.push(skill_check(
        "skill (user)",
        skill::user_dir().join("SKILL.md"),
        "droidtree skill install",
    ));
    if let Ok(worktree) = ctx.worktree() {
        let path = skill::project_dir(&worktree).join("SKILL.md");
        if path.exists() {
            checks.push(skill_check(
                "skill (project)",
                path,
                "droidtree skill install --project",
            ));
        }
    }

    let adb_log = host::adb_server_log();
    checks.push(check(
        "adb server log",
        Status::Ok,
        if adb_log.exists() {
            "present"
        } else {
            "not written yet"
        },
        Some(adb_log),
    ));
    Ok(checks)
}

pub fn line(check: &Check) -> String {
    let status = match check.status {
        Status::Ok => "ok  ",
        Status::Warn => "warn",
        Status::Fail => "FAIL",
    };
    let path = check
        .path
        .as_ref()
        .map_or_default(|p| format!(" ({})", p.display()));
    format!("{status}  {}: {}{path}", check.name, check.detail)
}

#[derive(Serialize)]
struct Report<'a> {
    version: u32,
    checks: &'a [Check],
    #[serde(skip_serializing_if = "Option::is_none")]
    adb_log_tail: Option<String>,
}

pub fn run(ctx: &Ctx<'_>, json: bool, adb_log: bool) -> Result<()> {
    let checks = checks(ctx)?;
    let tail = adb_log.then(|| crate::emulator::log_tail(&host::adb_server_log(), 60));
    if json {
        let report = Report {
            version: 1,
            checks: &checks,
            adb_log_tail: tail,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for check in &checks {
            println!("{}", line(check));
        }
        if let Some(tail) = tail {
            println!("\nadb server log (last 60 lines):\n{tail}");
        }
    }
    let failed = checks.iter().filter(|c| c.status == Status::Fail).count();
    if failed > 0 {
        fail!(
            Failure,
            "doctor found {failed} problem(s) that stop droidtree from working"
        );
    }
    Ok(())
}
