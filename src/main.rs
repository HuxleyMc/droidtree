mod avd;
mod cli;
mod commands;
mod config;
mod device;
mod emulator;
mod error;
mod gpu;
mod host;
mod kept;
mod onboot;
mod paths;
mod process;
mod provision;
mod redact;
mod sdk;
mod skill;
mod state;
mod template;
mod worktree;

use std::process::ExitCode;

use clap::Parser;
use serde::Serialize;

use crate::error::Code;
use crate::paths::Home;

pub const VERSION: &str = env!("DROIDTREE_BUILD_VERSION");

/// What `report` reads to describe the last failure.
#[derive(Debug, Serialize, serde::Deserialize)]
pub struct LastError {
    pub command: Vec<String>,
    pub exit_code: i32,
    pub error: String,
    pub time: String,
}

fn record_error(home: &Home, code: i32, message: &str) {
    let record = LastError {
        command: std::env::args().collect(),
        exit_code: code,
        error: message.to_string(),
        time: process::now_rfc3339(),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&record) {
        let _ = paths::write_atomic(&home.last_error_file(), &bytes);
    }
}

/// A one-line issue title from an error message.
fn report_title(message: &str) -> String {
    let first = message.lines().next().unwrap_or("droidtree failed");
    let mut title: String = first.chars().take(80).collect();
    if first.chars().count() > 80 {
        title.push('…');
    }
    title.replace('"', "'")
}

fn main() -> ExitCode {
    let home = Home::locate();
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            if error.use_stderr() {
                record_error(&home, Code::Usage.number(), &error.to_string());
            }
            error.exit();
        }
    };
    match commands::run(&home, cli) {
        Ok(code) => code,
        Err(error) => {
            let (code, unexpected) = error::classify(&error);
            let message = format!("{error:#}");
            eprintln!("droidtree: {message}");
            if unexpected {
                eprintln!(
                    "If this looks like a droidtree bug, run: droidtree report --title \"{}\" --summary -",
                    report_title(&message)
                );
            }
            record_error(&home, code.number(), &message);
            ExitCode::from(u8::try_from(code.number()).unwrap_or(1))
        }
    }
}
