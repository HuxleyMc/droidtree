//! Runtime state applied after every boot: instances start clean, so nothing here survives `down`.

use anyhow::{Context, Result};

use crate::device::Device;
use crate::template::{Location, Template};
use crate::worktree::WorktreeConfig;

macro_rules! step {
    ($($arg:tt)+) => {
        eprintln!("droidtree:   {}", format!($($arg)+))
    };
}

/// The ports to reverse: the worktree's `.droidtree.toml` replaces the template's list.
pub fn reverse_ports(template: &Template, worktree: &WorktreeConfig) -> Vec<u16> {
    worktree
        .reverse
        .clone()
        .unwrap_or_else(|| template.reverse.clone())
}

pub fn run(device: &Device, template: &Template, worktree: &WorktreeConfig) -> Result<()> {
    for port in reverse_ports(template, worktree) {
        step!("adb reverse tcp:{port}");
        let spec = format!("tcp:{port}");
        device
            .run(&["reverse", &spec, &spec])
            .with_context(|| format!("forwarding port {port} from the emulator to this machine"))?;
    }
    if let Some(location) = &template.location {
        // Location is a convenience: a failure is reported, not fatal.
        if let Err(error) = set_location(device, location) {
            step!("warning: could not set the location: {error:#}");
        }
    }
    Ok(())
}

pub fn location_commands(location: &Location) -> Vec<String> {
    let mut commands = vec![
        "cmd appops set --user current com.android.shell android:mock_location allow".to_string(),
    ];
    for provider in ["network", "fused"] {
        let requirement = if provider == "network" {
            " --requiresNetwork"
        } else {
            ""
        };
        commands.push(format!(
            "cmd location providers add-test-provider {provider}{requirement} --accuracy 1"
        ));
        commands.push(format!(
            "cmd location providers set-test-provider-enabled {provider} true"
        ));
        commands.push(format!(
            "cmd location providers set-test-provider-location {provider} --location {},{} --accuracy 5",
            location.lat, location.lon
        ));
    }
    commands
}

fn set_location(device: &Device, location: &Location) -> Result<()> {
    step!("location {}, {}", location.lat, location.lon);
    if device.api_level().unwrap_or(0) >= 28 {
        device.shell("cmd location set-location-enabled true --user current")?;
    }
    // geo fix takes longitude first.
    device.emu(&[
        "geo",
        "fix",
        &location.lon.to_string(),
        &location.lat.to_string(),
    ])?;
    if location.network {
        for command in location_commands(location) {
            device.shell(&command)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_reverse_replaces_template_reverse() {
        let template = Template {
            reverse: vec![8081],
            ..Template::default()
        };
        assert_eq!(reverse_ports(&template, &WorktreeConfig::default()), [8081]);
        let worktree = WorktreeConfig {
            reverse: Some(vec![8082, 3000]),
            ..WorktreeConfig::default()
        };
        assert_eq!(reverse_ports(&template, &worktree), [8082, 3000]);
    }

    #[test]
    fn mocks_network_and_fused_providers_with_lat_lon_order() {
        let commands = location_commands(&Location {
            lat: -33.8688,
            lon: 151.2093,
            network: true,
        });
        assert!(
            commands
                .iter()
                .any(|c| c.contains("add-test-provider network --requiresNetwork"))
        );
        assert!(
            commands.iter().any(
                |c| c.contains("set-test-provider-location fused --location -33.8688,151.2093")
            )
        );
    }
}
