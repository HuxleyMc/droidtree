//! Changes made to a template while it is built: they are sealed into its AVD.

use std::time::Duration;

use anyhow::Result;

use crate::device::Device;
use crate::error::{Code, fail, failure};
use crate::template::Template;

macro_rules! step {
    ($($arg:tt)+) => {
        eprintln!("droidtree:   {}", format!($($arg)+))
    };
}

/// Steps every template gets: Wi-Fi on and no lock screen.
const DEFAULT_SHELL: [(&str, &str); 2] = [
    ("turning Wi-Fi on", "cmd wifi set-wifi-enabled enabled"),
    (
        "turning the lock screen off",
        "locksettings set-disabled true",
    ),
];

/// Fails before anything is built when a provisioning file is missing.
pub fn check_files(name: &str, template: &Template) -> Result<()> {
    for apk in template.provision.apk_paths() {
        if !apk.is_file() {
            fail!(
                BadConfig,
                "template {name}: [provision] apks lists {}, which does not exist",
                apk.display()
            );
        }
    }
    Ok(())
}

/// A provisioning step that fails is a problem in the template, not a droidtree bug.
fn step_failed(step: &str, error: &anyhow::Error) -> anyhow::Error {
    failure(
        Code::Failure,
        format!("{step} failed: {error:#}. Fix the template and build it again."),
    )
}

pub fn settings_commands(template: &Template) -> Vec<String> {
    let mut commands = Vec::new();
    if let Some(animations) = template.settings.animations {
        let scale = if animations { "1" } else { "0" };
        for key in [
            "window_animation_scale",
            "transition_animation_scale",
            "animator_duration_scale",
        ] {
            commands.push(format!("settings put global {key} {scale}"));
        }
    }
    if let Some(show_taps) = template.settings.show_taps {
        commands.push(format!(
            "settings put system show_touches {}",
            u8::from(show_taps)
        ));
    }
    commands
}

pub fn run(device: &Device, template: &Template) -> Result<()> {
    for (what, command) in DEFAULT_SHELL {
        step!("{what}");
        let mut result = device.shell(command);
        for _ in 0..3 {
            if result.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
            result = device.shell(command);
        }
        if let Err(error) = result {
            // Older images lack these commands; neither is essential.
            step!("skipped: {error:#}");
        }
    }
    for command in settings_commands(template) {
        step!("{command}");
        device.shell(&command)?;
    }
    if let Some(locale) = &template.settings.locale {
        let actual = device.getprop("persist.sys.locale").unwrap_or_default();
        if actual.eq_ignore_ascii_case(locale) {
            step!("locale is {locale}");
        } else {
            step!("warning: asked for locale {locale}, but the emulator reports \"{actual}\"");
        }
    }
    for apk in template.provision.apk_paths() {
        step!("installing {}", apk.display());
        let path = apk.to_string_lossy();
        device
            .run_long(&["install", "-r", "-g", &path], Duration::from_secs(300))
            .map_err(|error| step_failed(&format!("installing {}", apk.display()), &error))?;
    }
    for command in &template.provision.shell {
        step!("shell: {command}");
        device
            .shell_within(command, Duration::from_secs(120))
            .map_err(|error| {
                step_failed(&format!("[provision] shell step \"{command}\""), &error)
            })?;
    }
    if !template.provision.root_shell.is_empty() {
        step!("restarting adb as root");
        device.run(&["root"])?;
        device.wait_for_device(Duration::from_secs(60))?;
        for command in &template.provision.root_shell {
            step!("root shell: {command}");
            device
                .shell_within(command, Duration::from_secs(120))
                .map_err(|error| {
                    step_failed(
                        &format!("[provision] root_shell step \"{command}\""),
                        &error,
                    )
                })?;
        }
        device.run(&["unroot"])?;
        device.wait_for_device(Duration::from_secs(60))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_become_shell_commands() {
        let template = Template::parse(
            "t",
            "system_image = \"system-images;android-37.0;google_apis;arm64-v8a\"\n\
             [settings]\nanimations = false\nshow_taps = true",
        )
        .unwrap();
        assert_eq!(
            settings_commands(&template),
            [
                "settings put global window_animation_scale 0",
                "settings put global transition_animation_scale 0",
                "settings put global animator_duration_scale 0",
                "settings put system show_touches 1",
            ]
        );
    }
}
