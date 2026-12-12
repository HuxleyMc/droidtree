//! The Android SDK: found through `ANDROID_HOME`, or where Android Studio puts it
//! (`~/Library/Android/sdk` on macOS, `~/Android/Sdk` on Linux), never `PATH`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Result;

use crate::error::fail;
use crate::paths::{Home, user_home};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Emulator,
    Adb,
    Avdmanager,
    Sdkmanager,
}

impl Tool {
    pub const ALL: [Tool; 4] = [
        Tool::Emulator,
        Tool::Adb,
        Tool::Avdmanager,
        Tool::Sdkmanager,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Emulator => "emulator",
            Tool::Adb => "adb",
            Tool::Avdmanager => "avdmanager",
            Tool::Sdkmanager => "sdkmanager",
        }
    }

    /// The SDK package that provides the tool, for install hints.
    fn package(self) -> &'static str {
        match self {
            Tool::Emulator => "emulator",
            Tool::Adb => "platform-tools",
            Tool::Avdmanager | Tool::Sdkmanager => "cmdline-tools;latest",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Sdk {
    root: PathBuf,
}

/// Android Studio's bundled JDK, used for avdmanager and sdkmanager when no `JAVA_HOME` is set.
fn studio_jbr() -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec!["/Applications/Android Studio.app/Contents/jbr/Contents/Home".into()]
    } else {
        vec![
            "/opt/android-studio/jbr".into(),
            user_home().join("android-studio/jbr"),
            "/snap/android-studio/current/jbr".into(),
            "/usr/local/android-studio/jbr".into(),
        ]
    };
    candidates
        .into_iter()
        .find(|dir| dir.join("bin/java").exists())
}

impl Sdk {
    pub fn candidates() -> Vec<PathBuf> {
        let mut found = Vec::new();
        for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) {
                found.push(PathBuf::from(value));
            }
        }
        found.push(user_home().join(if cfg!(target_os = "macos") {
            "Library/Android/sdk"
        } else {
            "Android/Sdk"
        }));
        found
    }

    pub fn locate() -> Result<Self> {
        let candidates = Self::candidates();
        match candidates.iter().find(|dir| dir.is_dir()) {
            Some(root) => Ok(Self { root: root.clone() }),
            None => fail!(
                SdkMissing,
                "No Android SDK found (looked in {}). Install Android Studio or the command-line tools, \
                 or set ANDROID_HOME. Check with: droidtree doctor",
                candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The installed version of the SDK package that provides the tool, from its `source.properties`.
    pub fn version(&self, tool: Tool) -> Option<String> {
        let dir = self.path(tool).parent()?.to_path_buf();
        // emulator and platform-tools keep it beside the binary; cmdline-tools one level up.
        let file = [
            dir.join("source.properties"),
            dir.parent()?.join("source.properties"),
        ]
        .into_iter()
        .find(|path| path.exists())?;
        let text = std::fs::read_to_string(file).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("Pkg.Revision="))
            .map(|value| value.trim().to_string())
    }

    /// The JDK avdmanager and sdkmanager will use, if any.
    pub fn java_home() -> Option<PathBuf> {
        std::env::var_os("JAVA_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(studio_jbr)
    }

    pub fn path(&self, tool: Tool) -> PathBuf {
        match tool {
            Tool::Emulator => self.root.join("emulator/emulator"),
            Tool::Adb => self.root.join("platform-tools/adb"),
            Tool::Avdmanager => self.cmdline_tool("avdmanager"),
            Tool::Sdkmanager => self.cmdline_tool("sdkmanager"),
        }
    }

    /// The emulator package's qemu-img, which droidtree uses to edit AVD disk images.
    pub fn qemu_img(&self) -> PathBuf {
        self.root.join("emulator/qemu-img")
    }

    fn cmdline_tool(&self, name: &str) -> PathBuf {
        let latest = self.root.join("cmdline-tools/latest/bin").join(name);
        if latest.exists() {
            return latest;
        }
        // Some installs only have a versioned folder, such as cmdline-tools/19.0.
        let versioned = std::fs::read_dir(self.root.join("cmdline-tools"))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("bin").join(name))
            .filter(|path| path.exists())
            .max();
        versioned.unwrap_or(latest)
    }

    pub fn require(&self, tool: Tool) -> Result<PathBuf> {
        let path = self.path(tool);
        if !path.exists() {
            fail!(
                SdkMissing,
                "{} is missing from the Android SDK at {} (expected {}). Install the \"{}\" package \
                 with Android Studio's SDK Manager or sdkmanager.",
                tool.name(),
                self.root.display(),
                path.display(),
                tool.package()
            );
        }
        Ok(path)
    }

    fn with_env(&self, mut command: Command, home: &Home) -> Command {
        command
            .env("ANDROID_HOME", &self.root)
            .env("ANDROID_SDK_ROOT", &self.root)
            .env("ANDROID_AVD_HOME", home.avd_dir());
        command
    }

    pub fn emulator(&self, home: &Home) -> Result<Command> {
        Ok(self.with_env(Command::new(self.require(Tool::Emulator)?), home))
    }

    /// avdmanager or sdkmanager, with a JDK.
    pub fn java_tool(&self, tool: Tool, home: &Home) -> Result<Command> {
        let mut command = self.with_env(Command::new(self.require(tool)?), home);
        if std::env::var_os("JAVA_HOME").is_none()
            && let Some(jbr) = studio_jbr()
        {
            command.env("JAVA_HOME", jbr);
        }
        Ok(command)
    }

    pub fn image_installed(&self, image: &crate::template::SystemImage) -> bool {
        self.root
            .join(image.relative_dir())
            .join("system.img")
            .exists()
    }
}
