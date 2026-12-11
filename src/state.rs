//! Which emulators droidtree runs: worktree → port, serial, PID and template.
//!
//! Changed only under an exclusive file lock, and written through a temp file and a rename, so two
//! agents never take the same port and a crash never leaves it half-written.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::{Home, write_atomic};
use crate::process;

pub const FIRST_PORT: u16 = 5554;
/// The emulator accepts console ports 5554–5682.
pub const LAST_PORT: u16 = 5682;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A read-only instance for a worktree.
    Instance,
    /// A template being built or edited, writable.
    Template,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub kind: Kind,
    /// The owning worktree; `None` for template builds.
    pub worktree: Option<PathBuf>,
    pub template: String,
    pub port: u16,
    /// The emulator process; `None` until it has been started.
    pub pid: Option<u32>,
    #[serde(default)]
    pub snapshot: bool,
    #[serde(default)]
    pub window: bool,
    /// Runs the worktree's kept copy writable, instead of the template read-only.
    #[serde(default)]
    pub kept: bool,
    pub started_at: String,
    /// When the entry was made, in Unix seconds: a reservation never given a PID expires.
    #[serde(default)]
    pub reserved_unix: u64,
    /// Identifies this run of the emulator: it changes every time one starts, so a port reused
    /// after a crash is never mistaken for ours.
    pub discovery_path: Option<String>,
    pub log: PathBuf,
}

impl Entry {
    pub fn serial(&self) -> String {
        serial(self.port)
    }

    /// Whether the process this entry started is still running. Entries without a PID belong to
    /// a launch in progress and count as alive.
    pub fn process_alive(&self) -> bool {
        match self.pid {
            Some(pid) => process::alive(pid),
            None => unix_now().saturating_sub(self.reserved_unix) < RESERVATION_TTL_SECS,
        }
    }

    /// Whether the entry no longer stands for a running emulator, judged without adb.
    pub fn stale(&self) -> bool {
        let owner_gone = self.worktree.as_deref().is_some_and(|dir| !dir.is_dir());
        owner_gone || !self.process_alive()
    }
}

/// A launch that has not recorded its PID after this long was interrupted.
const RESERVATION_TTL_SECS: u64 = 15 * 60;

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn serial(port: u16) -> String {
    format!("emulator-{port}")
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub entries: Vec<Entry>,
}

impl State {
    pub fn for_worktree(&self, worktree: &Path) -> Option<&Entry> {
        self.entries.iter().find(|entry| {
            entry.kind == Kind::Instance && entry.worktree.as_deref() == Some(worktree)
        })
    }

    pub fn remove_port(&mut self, port: u16) -> Option<Entry> {
        let index = self.entries.iter().position(|entry| entry.port == port)?;
        Some(self.entries.remove(index))
    }

    pub fn entry_mut(&mut self, port: u16) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.port == port)
    }

    /// Entries that use a template, of either kind.
    pub fn using_template<'a>(&'a self, template: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.template == template)
    }

    /// The lowest free even console port. A port is free when no entry holds it and nothing on
    /// the host listens on it or on the adb port after it.
    pub fn free_port(&self, in_use: impl Fn(u16) -> bool) -> Option<u16> {
        (FIRST_PORT..=LAST_PORT).step_by(2).find(|&port| {
            !self.entries.iter().any(|entry| entry.port == port)
                && !in_use(port)
                && !in_use(port + 1)
        })
    }
}

/// Whether something already listens on a local TCP port.
pub fn port_in_use(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
}

fn open_lock(home: &Home) -> Result<fd_lock::RwLock<std::fs::File>> {
    crate::paths::ensure_dir(home.root())?;
    let path = home.state_lock();
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    Ok(fd_lock::RwLock::new(file))
}

fn read_unlocked(home: &Home) -> Result<State> {
    let path = home.state_file();
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| {
            format!(
                "{} is corrupt; delete it and run droidtree gc",
                path.display()
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Reads the state under a shared lock.
pub fn read(home: &Home) -> Result<State> {
    let lock = open_lock(home)?;
    let _guard = lock.read().context("locking droidtree state")?;
    read_unlocked(home)
}

/// Changes the state under an exclusive lock. The closure must not block for long: other
/// droidtree commands wait for it.
pub fn update<T>(home: &Home, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
    let mut lock = open_lock(home)?;
    let _guard = lock.write().context("locking droidtree state")?;
    let mut state = read_unlocked(home)?;
    let result = change(&mut state)?;
    let bytes = serde_json::to_vec_pretty(&state)?;
    write_atomic(&home.state_file(), &bytes)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(port: u16, worktree: Option<&Path>) -> Entry {
        Entry {
            kind: if worktree.is_some() {
                Kind::Instance
            } else {
                Kind::Template
            },
            worktree: worktree.map(Path::to_path_buf),
            template: "t".into(),
            port,
            pid: None,
            snapshot: false,
            window: false,
            kept: false,
            started_at: String::new(),
            reserved_unix: unix_now(),
            discovery_path: None,
            log: PathBuf::new(),
        }
    }

    #[test]
    fn free_port_skips_taken_and_busy_ports() {
        let state = State {
            entries: vec![entry(5554, None), entry(5558, None)],
        };
        assert_eq!(state.free_port(|_| false), Some(5556));
        // 5557 is 5556's adb port, so 5556 is skipped as well.
        assert_eq!(state.free_port(|port| port == 5557), Some(5560));
        assert_eq!(state.free_port(|_| true), None);
    }

    #[test]
    fn concurrent_updates_never_share_a_port() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let home = home.clone();
                std::thread::spawn(move || {
                    update(&home, |state| {
                        let port = state.free_port(|_| false).unwrap();
                        state.entries.push(entry(port, None));
                        Ok(port)
                    })
                    .unwrap()
                })
            })
            .collect();
        let mut ports: Vec<u16> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(ports.len(), 8);
        assert_eq!(read(&home).unwrap().entries.len(), 8);
    }

    #[test]
    fn entry_is_stale_when_its_worktree_is_gone_or_process_died() {
        let dir = tempfile::tempdir().unwrap();
        let mut live = entry(5554, Some(dir.path()));
        live.pid = Some(std::process::id());
        assert!(!live.stale());

        let mut gone = live.clone();
        gone.worktree = Some(dir.path().join("deleted"));
        assert!(gone.stale());

        let mut dead = live.clone();
        dead.pid = Some(u32::MAX - 1);
        assert!(dead.stale());
    }
}
