//! `~/.droidtree/config.toml`: host-wide settings.

use std::time::Duration;

use anyhow::Result;
use serde::Deserialize;

use crate::error::fail;
use crate::paths::Home;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// How many emulators droidtree runs at once, template builds included.
    pub max_running: Option<u32>,
    /// Used by `up` when neither `--template` nor `.droidtree.toml` names one.
    pub default_template: Option<String>,
    pub boot_timeout_secs: Option<u64>,
}

/// Host memory each emulator takes right after boot was ~2.6 GB in the spike, and macOS plus
/// desktop apps take ~6 GB. Leave room for both and round down: 3 on 16 GB, 8 on 32 GB.
pub fn default_max_running(ram_bytes: Option<u64>) -> u32 {
    let Some(bytes) = ram_bytes else { return 2 };
    let gib = bytes / (1024 * 1024 * 1024);
    u32::try_from(gib.saturating_sub(6) / 3)
        .unwrap_or(u32::MAX)
        .max(1)
}

impl Config {
    pub fn load(home: &Home) -> Result<Self> {
        let path = home.config_file();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        match toml::from_str(&text) {
            Ok(config) => Ok(config),
            Err(error) => fail!(
                BadConfig,
                "{} is not valid: {}",
                path.display(),
                error.message()
            ),
        }
    }

    pub fn max_running(&self) -> u32 {
        self.max_running
            .unwrap_or_else(|| default_max_running(crate::host::ram_bytes()))
    }

    pub fn boot_timeout(&self) -> Duration {
        Duration::from_secs(self.boot_timeout_secs.unwrap_or(240))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn default_limit_follows_host_ram() {
        assert_eq!(default_max_running(Some(16 * GIB)), 3);
        assert_eq!(default_max_running(Some(32 * GIB)), 8);
        assert_eq!(default_max_running(Some(8 * GIB)), 1);
        assert_eq!(default_max_running(Some(4 * GIB)), 1);
        assert_eq!(default_max_running(None), 2);
    }

    #[test]
    fn rejects_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(home.config_file(), "max_runing = 2\n").unwrap();
        let error = Config::load(&home).unwrap_err();
        assert_eq!(
            crate::error::classify(&error).0,
            crate::error::Code::BadConfig
        );
    }
}
