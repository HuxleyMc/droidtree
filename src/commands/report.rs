//! `droidtree report`: a prefilled GitHub issue the user reviews and submits.
//!
//! droidtree makes no network calls: it builds a URL and opens it in the browser.

use std::fmt::Write as _;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

use super::{Ctx, doctor, progress};
use crate::avd::{Avd, Ini};
use crate::cli::{FiledBy, ReportArgs};
use crate::error::fail;
use crate::host;
use crate::paths::write_atomic;
use crate::redact::Redactor;
use crate::sdk::{Sdk, Tool};
use crate::state::{self, Entry};
use crate::template::{self, Template};
use crate::worktree::WorktreeConfig;

const REPOSITORY: &str = "HuxleyMc/droidtree";
/// GitHub rejects issue URLs longer than about 8 KB.
const MAX_URL: usize = 8000;
const EMULATOR_LOG_LINES: usize = 40;
const ADB_LOG_LINES: usize = 60;

/// The issue form's fields, in `.github/ISSUE_TEMPLATE/bug.yml`.
#[derive(Debug, Clone)]
struct Fields {
    title: String,
    summary: String,
    expected: String,
    system: String,
    last_error: String,
    log: String,
    agent: &'static str,
}

impl Fields {
    fn url(&self) -> String {
        let params = [
            ("template", "bug.yml"),
            ("title", self.title.as_str()),
            ("summary", self.summary.as_str()),
            ("expected", self.expected.as_str()),
            ("system", self.system.as_str()),
            ("last-error", self.last_error.as_str()),
            ("log", self.log.as_str()),
            ("agent", self.agent),
        ];
        let query: Vec<String> = params
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .map(|(key, value)| format!("{key}={}", percent_encode(value)))
            .collect();
        format!(
            "https://github.com/{REPOSITORY}/issues/new?{}",
            query.join("&")
        )
    }

    fn markdown(&self) -> String {
        let mut out = format!("# {}\n\n## What happened\n\n{}\n", self.title, self.summary);
        for (heading, body) in [
            ("What you expected", &self.expected),
            ("System", &self.system),
            ("Last error", &self.last_error),
            ("Log", &self.log),
        ] {
            if !body.is_empty() {
                let _ = write!(out, "\n## {heading}\n\n```\n{body}\n```\n");
            }
        }
        let _ = write!(out, "\nFiled by an agent: {}\n", self.agent);
        out
    }
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Cuts to fit the URL limit: the log goes first, then the summary is shortened.
fn fit(fields: &Fields, note: &str) -> Fields {
    let mut cut = fields.clone();
    let lines: Vec<&str> = fields.log.lines().collect();
    let mut keep = lines.len();
    while cut.url().len() > MAX_URL && keep > 0 {
        keep /= 2;
        let tail = lines[lines.len() - keep..].join("\n");
        cut.log = if keep == 0 {
            note.to_string()
        } else {
            format!("{note}\n…\n{tail}")
        };
    }
    if cut.url().len() > MAX_URL {
        cut.last_error = String::new();
    }
    while cut.url().len() > MAX_URL && !cut.system.is_empty() {
        let lines: Vec<&str> = cut.system.lines().collect();
        cut.system = lines[..lines.len() / 2].join("\n");
    }
    let mut chars: Vec<char> = fields.summary.chars().collect();
    while cut.url().len() > MAX_URL && !chars.is_empty() {
        chars.truncate(chars.len() * 3 / 4);
        cut.summary = format!("{}…\n\n{note}", chars.iter().collect::<String>());
    }
    cut
}

/// The instance this worktree runs, or else the template `up` would pick.
/// The template in use, and whether the instance boots from its snapshot and runs a kept copy.
fn template_in_use(ctx: &Ctx<'_>, instance: Option<&Entry>) -> Option<(String, bool, bool)> {
    if let Some(entry) = instance {
        return Some((entry.template.clone(), entry.snapshot, entry.kept));
    }
    let worktree = ctx.worktree().ok()?;
    let name = WorktreeConfig::load(&worktree)
        .ok()
        .and_then(|config| config.template)
        .or_else(|| ctx.config.default_template.clone())?;
    Some((name, false, false))
}

fn system_section(ctx: &Ctx<'_>, instance: Option<&Entry>, running: usize) -> Result<String> {
    let mut lines = vec![format!("droidtree {}", crate::VERSION)];
    lines.push(format!(
        "macOS {}, {}, {}",
        host::macos_version().unwrap_or_else(|| "unknown".into()),
        std::env::consts::ARCH,
        host::ram_bytes().map_or_else(
            || "unknown RAM".into(),
            |b| format!("{:.0} GB RAM", host::gib(b))
        )
    ));
    if let Ok(sdk) = Sdk::locate() {
        let versions: Vec<String> = [
            (Tool::Emulator, "emulator"),
            (Tool::Adb, "platform-tools"),
            (Tool::Sdkmanager, "cmdline-tools"),
        ]
        .iter()
        .map(|(tool, label)| {
            format!(
                "{label} {}",
                sdk.version(*tool).unwrap_or_else(|| "missing".into())
            )
        })
        .collect();
        lines.push(versions.join(", "));
    }
    if let Some((name, snapshot, kept)) = template_in_use(ctx, instance) {
        let avd = Avd::new(ctx.home, &name);
        let config = Ini::read(&avd.config_path()).unwrap_or_default();
        let image = Template::load(ctx.home, &name)
            .ok()
            .and_then(|t| t.system_image)
            .unwrap_or_else(|| "unknown image".into());
        lines.push(format!(
            "template: {image}, real RAM {}, gpu {}, snapshot {}, kept {}",
            avd.real_ram_mb()
                .map_or_else(|| "unknown".into(), |mb| format!("{mb} MB")),
            config.get("hw.gpu.mode").unwrap_or("unknown"),
            if snapshot { "yes" } else { "no" },
            if kept { "yes" } else { "no" }
        ));
    }
    lines.push(format!(
        "running: {running} of max_running {}",
        ctx.config.max_running()
    ));
    lines.push(String::new());
    lines.push("doctor:".into());
    for check in doctor::checks(ctx)? {
        lines.push(doctor::line(&check));
    }
    Ok(lines.join("\n"))
}

/// The most recently written emulator log.
fn latest_log(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "log"))
        .max_by_key(|entry| entry.metadata().and_then(|m| m.modified()).ok())
        .map(|entry| entry.path())
}

fn log_section(ctx: &Ctx<'_>, instance: Option<&Entry>) -> String {
    let mut out = String::new();
    let log = instance
        .map(|entry| entry.log.clone())
        .or_else(|| latest_log(&ctx.home.logs_dir()));
    if let Some(log) = log {
        let _ = write!(
            out,
            "emulator log {} (last {EMULATOR_LOG_LINES} lines):\n{}\n\n",
            log.file_name().map_or_default(|n| n.to_string_lossy()),
            crate::emulator::log_tail(&log, EMULATOR_LOG_LINES)
        );
    }
    let adb_log = host::adb_server_log();
    if adb_log.exists() {
        let _ = write!(
            out,
            "adb server log (last {ADB_LOG_LINES} lines):\n{}",
            crate::emulator::log_tail(&adb_log, ADB_LOG_LINES)
        );
    }
    out.trim_end().to_string()
}

/// Everything that could name the user's projects or unreleased apps.
fn redactor(ctx: &Ctx<'_>, entries: &[Entry]) -> Redactor {
    let mut worktrees: Vec<PathBuf> = entries.iter().filter_map(|e| e.worktree.clone()).collect();
    if let Ok(worktree) = ctx.worktree() {
        worktrees.push(worktree);
    }
    let mut packages = Vec::new();
    let mut apks = Vec::new();
    let templates = template::list_names(ctx.home).unwrap_or_default();
    for name in &templates {
        if let Ok(template) = Template::load(ctx.home, name) {
            packages.extend(template.grants.iter().map(|g| g.package.clone()));
            apks.extend(
                template
                    .provision
                    .apk_paths()
                    .iter()
                    .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())),
            );
        }
    }
    for worktree in &worktrees {
        if let Ok(config) = WorktreeConfig::load(worktree) {
            packages.extend(config.grants.iter().map(|g| g.package.clone()));
        }
    }
    let worktree_refs: Vec<&Path> = worktrees.iter().map(PathBuf::as_path).collect();
    Redactor::new(
        &crate::paths::user_home(),
        host::username().as_deref(),
        &worktree_refs,
        &packages,
        &apks,
    )
}

fn read_summary(summary: &str) -> Result<String> {
    if summary != "-" {
        return Ok(summary.to_string());
    }
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context("reading the summary from stdin")?;
    Ok(text.trim().to_string())
}

fn copy_to_clipboard(text: &str) -> bool {
    let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn() else {
        return false;
    };
    let written = child
        .stdin
        .take()
        .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
    written && child.wait().is_ok_and(|status| status.success())
}

pub fn run(ctx: &Ctx<'_>, args: &ReportArgs) -> Result<()> {
    let summary = read_summary(&args.summary)?;
    if summary.is_empty() {
        fail!(
            Usage,
            "--summary is empty: say what you ran, what happened and what you expected"
        );
    }
    let entries = state::read(ctx.home)?.entries;
    let instance = ctx.worktree().ok().and_then(|worktree| {
        entries
            .iter()
            .find(|e| e.worktree.as_deref() == Some(&*worktree))
            .cloned()
    });
    let running = entries.iter().filter(|e| e.process_alive()).count();
    let filed_by = args.filed_by.unwrap_or(if std::io::stdout().is_terminal() {
        FiledBy::Human
    } else {
        FiledBy::Agent
    });
    let redactor = redactor(ctx, &entries);
    let fields = Fields {
        title: redactor.apply(&args.title),
        summary: redactor.apply(&summary),
        expected: redactor.apply(args.expected.as_deref().unwrap_or_default()),
        system: redactor.apply(&system_section(ctx, instance.as_ref(), running)?),
        last_error: std::fs::read_to_string(ctx.home.last_error_file())
            .map_or_default(|text| redactor.apply(text.trim())),
        log: redactor.apply(&log_section(ctx, instance.as_ref())),
        agent: match filed_by {
            FiledBy::Agent => "Yes",
            FiledBy::Human => "No",
        },
    };

    if args.print {
        let url = fit(&fields, "(cut to fit the URL; the full report is below)").url();
        println!("{url}\n\n{}", fields.markdown());
        return Ok(());
    }

    let mut written = None;
    let url = if fields.url().len() <= MAX_URL {
        fields.url()
    } else {
        let stamp = crate::process::now_rfc3339().replace(':', "-");
        let path = ctx.home.reports_dir().join(format!("{stamp}.md"));
        let markdown = fields.markdown();
        write_atomic(&path, markdown.as_bytes())?;
        let copied = copy_to_clipboard(&markdown);
        let note = if copied {
            "The full report is on the clipboard: paste it here, replacing this line."
        } else {
            "The report was too long for the link; attach the saved report file."
        };
        written = Some(path);
        fit(&fields, note).url()
    };
    let status = Command::new("open")
        .arg(&url)
        .status()
        .context("running open")?;
    if !status.success() {
        fail!(
            Failure,
            "Could not open the browser. Run droidtree report again with --print and open the URL yourself."
        );
    }
    if let Some(path) = written {
        progress!("the report was too long for a link; saved it and copied it to the clipboard");
        println!("{}", path.display());
    }
    println!("Opened a prefilled issue in your browser; review and submit it.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(log_lines: usize) -> Fields {
        Fields {
            title: "up hangs".into(),
            summary: "Ran droidtree up; it never returned.".into(),
            expected: "It returns after boot.".into(),
            system: "droidtree 0.1.0\nmacOS 26.1".into(),
            last_error: "{}".into(),
            log: (0..log_lines)
                .map(|i| format!("log line {i} with some text"))
                .collect::<Vec<_>>()
                .join("\n"),
            agent: "Yes",
        }
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(percent_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }

    #[test]
    fn url_uses_the_issue_form_fields() {
        let url = fields(1).url();
        assert!(url.starts_with(
            "https://github.com/HuxleyMc/droidtree/issues/new?template=bug.yml&title=up%20hangs"
        ));
        for key in [
            "&summary=",
            "&expected=",
            "&system=",
            "&last-error=",
            "&log=",
            "&agent=Yes",
        ] {
            assert!(url.contains(key), "{key}");
        }
    }

    #[test]
    fn long_reports_lose_log_before_summary() {
        let long = fields(2000);
        assert!(long.url().len() > MAX_URL);
        let cut = fit(&long, "see clipboard");
        assert!(cut.url().len() <= MAX_URL);
        assert_eq!(
            cut.summary, long.summary,
            "summary kept while the log can shrink"
        );
        assert!(cut.log.starts_with("see clipboard"));
        assert!(cut.log.ends_with("log line 1999 with some text"));
    }

    #[test]
    fn huge_summary_is_shortened_last() {
        let mut huge = fields(10);
        huge.summary = "x".repeat(20_000);
        let cut = fit(&huge, "see clipboard");
        assert!(cut.url().len() <= MAX_URL);
        assert!(cut.summary.ends_with("see clipboard"));
    }
}
