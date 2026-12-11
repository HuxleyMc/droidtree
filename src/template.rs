//! Template files: `~/.droidtree/templates/<name>.toml`.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::error::fail;
use crate::paths::{Home, expand_tilde};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Gpu {
    #[default]
    Host,
    /// Software rendering: slower and uses more host memory, but web views work on Android 17+.
    Software,
}

impl Gpu {
    pub fn emulator_mode(self) -> &'static str {
        match self {
            Gpu::Host => "host",
            Gpu::Software => "swiftshader_indirect",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    /// Also mock the network and fused providers, for apps that don't use GPS.
    #[serde(default)]
    pub network: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub animations: Option<bool>,
    pub locale: Option<String>,
    pub show_taps: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub package: String,
    pub permissions: Vec<String>,
}

impl Grant {
    /// Permissions as Android names them: `CAMERA` becomes `android.permission.CAMERA`.
    pub fn qualified_permissions(&self) -> impl Iterator<Item = String> + '_ {
        self.permissions.iter().map(|permission| {
            if permission.contains('.') {
                permission.clone()
            } else {
                format!("android.permission.{permission}")
            }
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provision {
    #[serde(default)]
    pub apks: Vec<String>,
    #[serde(default)]
    pub shell: Vec<String>,
    /// Run as root (`adb root`). Not possible on Play Store images.
    #[serde(default)]
    pub root_shell: Vec<String>,
}

impl Provision {
    pub fn apk_paths(&self) -> Vec<PathBuf> {
        self.apks.iter().map(|apk| expand_tilde(apk)).collect()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// Required unless `from` names a template to start from.
    pub system_image: Option<String>,
    /// Build from a copy of another template's AVD instead of a new one.
    pub from: Option<String>,
    /// An `avdmanager` device id, such as `pixel_9`.
    pub device: Option<String>,
    pub ram_mb: Option<u32>,
    pub data_partition: Option<String>,
    #[serde(default)]
    pub sdcard: bool,
    #[serde(default)]
    pub gpu: Gpu,
    #[serde(default)]
    pub reverse: Vec<u16>,
    pub location: Option<Location>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub grants: Vec<Grant>,
    #[serde(default)]
    pub provision: Provision,
}

pub const DEFAULT_RAM_MB: u32 = 2048;
pub const DEFAULT_DATA_PARTITION: &str = "4G";

/// A system image package path: `system-images;android-37.0;google_apis;arm64-v8a`. Without the
/// ABI, droidtree uses this machine's, so one template file works on a Mac and on a Linux PC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemImage {
    pub package: String,
    pub platform: String,
    pub tag: String,
    pub abi: String,
}

impl SystemImage {
    pub fn parse(package: &str) -> Result<Self> {
        let parts: Vec<&str> = package.split(';').collect();
        let (platform, tag, abi) = match parts.as_slice() {
            ["system-images", platform, tag] => (*platform, *tag, crate::host::image_abi()),
            ["system-images", platform, tag, abi] => (*platform, *tag, *abi),
            _ => ("", "", ""),
        };
        if platform.is_empty() || tag.is_empty() || abi.is_empty() {
            fail!(
                BadConfig,
                "system_image \"{package}\" should look like \"system-images;android-37.0;google_apis\" (droidtree \
                 adds this machine's ABI, {}). List installed and available images with: sdkmanager --list",
                crate::host::image_abi()
            );
        }
        Ok(Self {
            package: format!("system-images;{platform};{tag};{abi}"),
            platform: platform.to_string(),
            tag: tag.to_string(),
            abi: abi.to_string(),
        })
    }

    /// Play Store images cannot run `adb root`.
    pub fn play_store(&self) -> bool {
        self.tag.contains("playstore")
    }

    /// The image's folder relative to the SDK root.
    pub fn relative_dir(&self) -> PathBuf {
        ["system-images", &self.platform, &self.tag, &self.abi]
            .iter()
            .collect()
    }
}

pub fn validate_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        && !name.starts_with(['.', '-']);
    if !valid {
        fail!(
            BadConfig,
            "\"{name}\" is not a valid template name: use letters, digits, '-', '_' and '.'"
        );
    }
    Ok(())
}

/// Parses a size such as `4G`, `800M` or `4096` (megabytes) into bytes.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let (digits, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, "M"),
    };
    let value: u64 = digits.parse().ok()?;
    let multiplier: u64 = match unit.to_ascii_uppercase().as_str() {
        "K" | "KB" => 1024,
        "M" | "MB" => 1024 * 1024,
        "G" | "GB" => 1024 * 1024 * 1024,
        _ => return None,
    };
    value.checked_mul(multiplier)
}

impl Template {
    pub fn parse(name: &str, text: &str) -> Result<Self> {
        match toml::from_str::<Self>(text) {
            Ok(template) => {
                template.validate(name)?;
                Ok(template)
            }
            Err(error) => fail!(
                BadConfig,
                "template {name} is not valid: {}",
                error.message()
            ),
        }
    }

    pub fn load(home: &Home, name: &str) -> Result<Self> {
        validate_name(name)?;
        let path = home.template_file(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(name, &text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => fail!(
                NoTemplate,
                "No template named {name}: {} does not exist. List templates with: droidtree template ls",
                path.display()
            ),
            Err(error) => Err(error.into()),
        }
    }

    fn validate(&self, name: &str) -> Result<()> {
        if self.system_image.is_none() && self.from.is_none() {
            fail!(
                BadConfig,
                "template {name} needs system_image (or from = \"<template>\")"
            );
        }
        if self.from.as_deref() == Some(name) {
            fail!(BadConfig, "template {name} cannot be built from itself");
        }
        if let Some(image) = &self.system_image {
            SystemImage::parse(image)?;
        }
        if let Some(ram) = self.ram_mb
            && !(512..=65536).contains(&ram)
        {
            fail!(
                BadConfig,
                "template {name}: ram_mb {ram} should be between 512 and 65536"
            );
        }
        if let Some(size) = &self.data_partition
            && parse_size(size).is_none()
        {
            fail!(
                BadConfig,
                "template {name}: data_partition \"{size}\" should look like \"4G\" or \"800M\""
            );
        }
        if let Some(location) = &self.location
            && (!(-90.0..=90.0).contains(&location.lat)
                || !(-180.0..=180.0).contains(&location.lon))
        {
            fail!(
                BadConfig,
                "template {name}: location lat must be within ±90 and lon within ±180"
            );
        }
        for grant in &self.grants {
            if grant.package.trim().is_empty() {
                fail!(
                    BadConfig,
                    "template {name}: a [[grants]] entry has an empty package"
                );
            }
        }
        Ok(())
    }

    /// Fills what this template leaves out from the template it is built from.
    pub fn inherit(&mut self, parent: &Template) {
        if self.system_image.is_none() {
            self.system_image.clone_from(&parent.system_image);
        }
        if self.device.is_none() {
            self.device.clone_from(&parent.device);
        }
        if self.ram_mb.is_none() {
            self.ram_mb = parent.ram_mb;
        }
        if self.data_partition.is_none() {
            self.data_partition.clone_from(&parent.data_partition);
        }
    }

    pub fn image(&self) -> Result<SystemImage> {
        match &self.system_image {
            Some(image) => SystemImage::parse(image),
            None => fail!(BadConfig, "template has no system_image"),
        }
    }

    pub fn ram_mb(&self) -> u32 {
        self.ram_mb.unwrap_or(DEFAULT_RAM_MB)
    }

    pub fn data_partition(&self) -> &str {
        self.data_partition
            .as_deref()
            .unwrap_or(DEFAULT_DATA_PARTITION)
    }

    /// Fails early when provisioning needs root on an image that cannot have it.
    pub fn check_root(&self, name: &str) -> Result<()> {
        let image = self.image()?;
        if image.play_store() && !self.provision.root_shell.is_empty() {
            fail!(
                RootUnavailable,
                "template {name} uses a Play Store image ({}), which cannot run adb root, but [provision] root_shell \
                 needs it. Use a google_apis image, or move those commands to [provision] shell.",
                image.package
            );
        }
        Ok(())
    }
}

/// Names of all template files, sorted.
pub fn list_names(home: &Home) -> Result<Vec<String>> {
    let dir = home.templates_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension()? == "toml").then(|| path.file_stem()?.to_str().map(String::from))?
        })
        .collect();
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Code, classify};

    const FULL: &str = r#"
system_image = "system-images;android-37.0;google_apis;arm64-v8a"
device = "pixel_9"
ram_mb = 2048
data_partition = "4G"
sdcard = false
gpu = "software"
reverse = [8081]

[location]
lat = -33.8688
lon = 151.2093
network = true

[settings]
animations = false
locale = "en-AU"
show_taps = true

[[grants]]
package = "com.example.app"
permissions = ["ACCESS_FINE_LOCATION", "com.example.CUSTOM"]

[provision]
apks = ["~/apks/test-helper.apk"]
shell = ["settings put secure immersive_mode_confirmations confirmed"]
"#;

    #[test]
    fn parses_the_documented_example() {
        let template = Template::parse("pixel-sydney", FULL).unwrap();
        assert_eq!(template.gpu, Gpu::Software);
        assert_eq!(template.reverse, vec![8081]);
        assert!(template.location.as_ref().unwrap().network);
        assert_eq!(template.settings.locale.as_deref(), Some("en-AU"));
        let permissions: Vec<String> = template.grants[0].qualified_permissions().collect();
        assert_eq!(
            permissions,
            [
                "android.permission.ACCESS_FINE_LOCATION",
                "com.example.CUSTOM"
            ]
        );
        assert_eq!(template.image().unwrap().tag, "google_apis");
    }

    #[test]
    fn image_without_abi_uses_this_machines() {
        let image = SystemImage::parse("system-images;android-35;google_apis").unwrap();
        let abi = crate::host::image_abi();
        assert_eq!(image.abi, abi);
        assert_eq!(
            image.package,
            format!("system-images;android-35;google_apis;{abi}")
        );
        assert_eq!(
            image.relative_dir(),
            PathBuf::from(format!("system-images/android-35/google_apis/{abi}"))
        );
        assert!(SystemImage::parse("system-images;android-35").is_err());
        assert!(SystemImage::parse("system-images;;google_apis").is_err());
    }

    #[test]
    fn rejects_typos_and_bad_values() {
        let cases = [
            "system_image = \"android-37\"",
            "system_image = \"system-images;android-37.0;google_apis;arm64-v8a\"\nram = 2048",
            "system_image = \"system-images;android-37.0;google_apis;arm64-v8a\"\ndata_partition = \"lots\"",
            "system_image = \"system-images;android-37.0;google_apis;arm64-v8a\"\ngpu = \"metal\"",
            "device = \"pixel_9\"",
        ];
        for text in cases {
            let error = Template::parse("t", text).unwrap_err();
            assert_eq!(classify(&error).0, Code::BadConfig, "{text}");
        }
    }

    #[test]
    fn root_on_play_store_fails_early() {
        let text = "system_image = \"system-images;android-36;google_apis_playstore;arm64-v8a\"\n\
                    [provision]\nroot_shell = [\"setprop x y\"]";
        let template = Template::parse("t", text).unwrap();
        assert_eq!(
            classify(&template.check_root("t").unwrap_err()).0,
            Code::RootUnavailable
        );

        let rootable = text.replace("google_apis_playstore", "google_apis");
        Template::parse("t", &rootable)
            .unwrap()
            .check_root("t")
            .unwrap();
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("4G"), Some(4 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("800M"), Some(800 * 1024 * 1024));
        assert_eq!(parse_size("2048"), Some(2048 * 1024 * 1024));
        assert_eq!(parse_size("4T"), None);
        assert_eq!(parse_size("G"), None);
    }

    #[test]
    fn names() {
        for good in ["pixel-sydney", "api37_play", "a.b"] {
            validate_name(good).unwrap();
        }
        for bad in ["", "../x", "a b", "-x", ".hidden", "x/y"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn inherits_from_parent() {
        let parent = Template::parse("base", FULL).unwrap();
        let mut child = Template::parse("child", "from = \"base\"\nram_mb = 3072").unwrap();
        child.inherit(&parent);
        assert_eq!(child.system_image, parent.system_image);
        assert_eq!(child.ram_mb(), 3072);
        assert_eq!(child.data_partition(), "4G");
        assert_eq!(child.gpu, Gpu::Host, "runtime options are not inherited");
    }
}
