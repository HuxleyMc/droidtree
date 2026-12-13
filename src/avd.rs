//! droidtree's AVDs, one per template, in its own `ANDROID_AVD_HOME`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::error::fail;
use crate::paths::{Home, write_atomic};
use crate::process;
use crate::sdk::{Sdk, Tool};
use crate::template::{SystemImage, Template};

/// An ini file as ordered key/value pairs, the way the emulator writes them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ini(Vec<(String, String)>);

impl Ini {
    pub fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|line| {
                    let (key, value) = line.split_once('=')?;
                    let key = key.trim();
                    (!key.is_empty() && !key.starts_with('#'))
                        .then(|| (key.to_string(), value.trim().to_string()))
                })
                .collect(),
        )
    }

    pub fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Self::parse(&text))
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        write_atomic(path, self.render().as_bytes())
    }

    pub fn render(&self) -> String {
        use std::fmt::Write;
        let mut text = String::new();
        for (key, value) in &self.0 {
            let _ = writeln!(text, "{key}={value}");
        }
        text
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        match self.0.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.0.push((key.to_string(), value)),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key);
    }
}

/// What droidtree records about a template's AVD, in `droidtree.json` inside the AVD folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildInfo {
    /// False from the start of a build until the AVD is shut down cleanly; such an AVD is not used.
    pub sealed: bool,
    pub snapshot: bool,
    pub system_image: String,
    pub built_at: String,
    pub droidtree_version: String,
}

/// Files that belong to one run of an emulator, not to the AVD.
const RUN_FILES: [&str; 5] = [
    "hardware-qemu.ini",
    "multiinstance.lock",
    "read-snapshot.txt",
    "emu-launch-params.txt",
    "tmpAdbCmds",
];

/// The files an emulator running an AVD writable keeps its process ID in.
const LOCK_FILES: [&str; 2] = ["hardware-qemu.ini.lock", "userdata-qemu.img.lock"];

#[derive(Debug, Clone)]
pub struct Avd {
    pub name: String,
    pub dir: PathBuf,
    pub ini: PathBuf,
}

impl Avd {
    /// A template's AVD.
    pub fn new(home: &Home, name: &str) -> Self {
        Self::in_dir(&home.avd_dir(), name)
    }

    /// An AVD in the given `ANDROID_AVD_HOME`.
    pub fn in_dir(avd_home: &Path, name: &str) -> Self {
        Self {
            name: name.to_string(),
            dir: avd_home.join(format!("{name}.avd")),
            ini: avd_home.join(format!("{name}.ini")),
        }
    }

    /// The `ANDROID_AVD_HOME` this AVD lives in.
    pub fn home_dir(&self) -> &Path {
        self.ini.parent().unwrap_or(Path::new("."))
    }

    pub fn exists(&self) -> bool {
        self.dir.join("config.ini").exists() && self.ini.exists()
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config.ini")
    }

    fn info_path(&self) -> PathBuf {
        self.dir.join("droidtree.json")
    }

    pub fn build_info(&self) -> Option<BuildInfo> {
        let bytes = std::fs::read(self.info_path()).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn write_build_info(&self, info: &BuildInfo) -> Result<()> {
        write_atomic(&self.info_path(), &serde_json::to_vec_pretty(info)?)
    }

    /// Whether the AVD finished building and is safe to run read-only.
    pub fn sealed(&self) -> bool {
        self.exists() && self.build_info().is_some_and(|info| info.sealed)
    }

    /// RAM the emulator really gave the guest on its last writable run, in MB.
    pub fn real_ram_mb(&self) -> Option<u32> {
        let ini = Ini::read(&self.dir.join("hardware-qemu.ini")).ok()?;
        ini.get("hw.ramSize")?
            .trim_end_matches(['M', 'm'])
            .parse()
            .ok()
    }

    /// The PID of an emulator running this AVD writable. Deletes a lock left by a dead process.
    pub fn writable_pid(&self) -> Option<u32> {
        let mut found = None;
        for name in LOCK_FILES {
            let path = self.dir.join(name);
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let pid = text
                .split('\0')
                .next()
                .and_then(|s| s.trim().parse::<u32>().ok());
            match pid {
                Some(pid) if pid > 0 && process::alive(pid) => found = Some(pid),
                _ => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        found
    }

    pub fn delete(&self) -> Result<()> {
        if self.dir.exists() {
            std::fs::remove_dir_all(&self.dir)
                .with_context(|| format!("deleting {}", self.dir.display()))?;
        }
        if self.ini.exists() {
            std::fs::remove_file(&self.ini)?;
        }
        Ok(())
    }

    /// Creates a new AVD with avdmanager.
    pub fn create(
        &self,
        sdk: &Sdk,
        home: &Home,
        image: &SystemImage,
        device: Option<&str>,
    ) -> Result<()> {
        crate::paths::ensure_dir(&home.avd_dir())?;
        let mut command = sdk.java_tool(Tool::Avdmanager, home)?;
        command.args([
            "create",
            "avd",
            "--force",
            "-n",
            &self.name,
            "-k",
            &image.package,
        ]);
        if let Some(device) = device {
            command.args(["-d", device]);
        }
        // avdmanager asks whether to create a custom hardware profile.
        let out = run_with_input(&mut command, b"no\n")?;
        if !out.status.success() || !self.exists() {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let detail: Vec<&str> = text
                .lines()
                .filter(|line| !line.contains("devices.xml") && !line.trim().is_empty())
                .collect();
            fail!(
                Failure,
                "avdmanager could not create the AVD for {}:\n{}\nCheck the device id with: avdmanager list device",
                self.name,
                detail.join("\n")
            );
        }
        Ok(())
    }

    /// Copies another AVD, sharing blocks where the file system allows, then makes the copy its own.
    pub fn clone_from(&self, source: &Avd) -> Result<()> {
        self.delete()?;
        crate::paths::ensure_dir(self.home_dir())?;
        crate::host::clone_dir(&source.dir, &self.dir)?;
        let old = source.dir.to_string_lossy().into_owned();
        let new = self.dir.to_string_lossy().into_owned();
        for entry in std::fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let rewritable = path
                .extension()
                .is_some_and(|ext| ext == "ini" || ext == "txt" || ext == "conf");
            if rewritable && path.is_file() {
                let text = std::fs::read_to_string(&path)?;
                if text.contains(&old) {
                    std::fs::write(&path, text.replace(&old, &new))?;
                }
            }
        }
        let source_ini = std::fs::read_to_string(&source.ini)?;
        write_atomic(&self.ini, source_ini.replace(&old, &new).as_bytes())?;
        let mut config = Ini::read(&self.config_path())?;
        config.set("AvdId", &self.name);
        config.set("avd.ini.displayname", &self.name);
        config.write(&self.config_path())?;
        for name in RUN_FILES.iter().chain(LOCK_FILES.iter()) {
            let path = self.dir.join(name);
            if path.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else if path.exists() {
                std::fs::remove_file(&path)?;
            }
        }
        let snapshots = self.dir.join("snapshots");
        if snapshots.exists() {
            std::fs::remove_dir_all(snapshots)?;
        }
        let _ = std::fs::remove_file(self.info_path());
        Ok(())
    }

    /// Deletes the snapshots stored inside the AVD's qcow2 disk images, which a copy inherits from
    /// a template built with `--snapshot`. While one exists, every cluster the guest rewrites is
    /// copied instead of overwritten, so the image grows several times faster. Does nothing when
    /// the SDK has no qemu-img.
    pub fn drop_disk_snapshots(&self, qemu_img: &Path) -> Result<()> {
        if !qemu_img.exists() {
            return Ok(());
        }
        for entry in std::fs::read_dir(&self.dir)? {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "qcow2") {
                continue;
            }
            let list =
                process::output_text(Command::new(qemu_img).args(["snapshot", "-l"]).arg(&path))
                    .with_context(|| format!("listing the snapshots in {}", path.display()))?;
            for tag in qcow2_snapshot_tags(&list) {
                process::output_text(
                    Command::new(qemu_img)
                        .args(["snapshot", "-d", tag])
                        .arg(&path),
                )
                .with_context(|| format!("deleting snapshot {tag} from {}", path.display()))?;
            }
        }
        Ok(())
    }

    /// Applies the template's hardware to `config.ini`.
    pub fn configure(&self, template: &Template) -> Result<()> {
        let image = template.image()?;
        let mut config = Ini::read(&self.config_path())?;
        apply_template(&mut config, &self.name, template, &image);
        config.write(&self.config_path())?;
        if !template.sdcard {
            let _ = std::fs::remove_file(self.dir.join("sdcard.img"));
        }
        Ok(())
    }

    fn snapshot_dir(&self) -> PathBuf {
        self.dir.join("snapshots/default_boot")
    }

    pub fn snapshot_exists(&self) -> bool {
        self.snapshot_dir().join("snapshot.pb").exists()
    }

    pub fn remove_snapshot(&self) -> Result<()> {
        let dir = self.snapshot_dir();
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("deleting {}", dir.display()))?;
        }
        Ok(())
    }

    /// Makes the snapshot's files read-only. Loading a snapshot rewrites its metadata
    /// (`snapshot.pb`) even with `-read-only`; this keeps a sealed template unchanged. The
    /// emulator loads it all the same.
    pub fn freeze_snapshot(&self) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        for entry in std::fs::read_dir(self.snapshot_dir())? {
            let path = entry?.path();
            if path.is_file() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))?;
            }
        }
        Ok(())
    }
}

/// The tags in `qemu-img snapshot -l` output: the second column of each row that starts with an ID.
fn qcow2_snapshot_tags(list: &str) -> Vec<&str> {
    list.lines()
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let id = columns.next()?;
            id.chars()
                .all(|c| c.is_ascii_digit())
                .then(|| columns.next())?
        })
        .collect()
}

fn apply_template(config: &mut Ini, name: &str, template: &Template, image: &SystemImage) {
    config.set("AvdId", name);
    config.set("avd.ini.displayname", name);
    // avdmanager makes the data partition temporary, which would throw provisioning away.
    config.remove("disk.dataPartition.path");
    config.set("disk.dataPartition.size", template.data_partition());
    config.set("hw.ramSize", format!("{}M", template.ram_mb()));
    config.set("hw.sdCard", if template.sdcard { "yes" } else { "no" });
    if !template.sdcard {
        config.remove("sdcard.size");
        config.remove("sdcard.path");
    }
    // So the Mac keyboard types into the emulator with --window.
    config.set("hw.keyboard", "yes");
    config.set("hw.gpu.enabled", "yes");
    config.set("hw.gpu.mode", template.gpu.emulator_mode());
    config.set(
        "PlayStore.enabled",
        if image.play_store() { "yes" } else { "no" },
    );
    config.set("firstboot.bootFromDownloadableSnapshot", "no");
}

fn run_with_input(command: &mut Command, input: &[u8]) -> Result<std::process::Output> {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {}", command.get_program().to_string_lossy()))?;
    if let Some(mut stdin) = child.stdin.take() {
        // The tool may exit without reading; a broken pipe is not an error here.
        let _ = stdin.write_all(input);
    }
    Ok(child.wait_with_output()?)
}

/// Pipes `y` lines into a command that asks to accept licences, such as `sdkmanager --install`.
pub fn run_accepting_licences(command: &mut Command) -> Result<std::process::Output> {
    run_with_input(command, "y\n".repeat(50).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_round_trip_keeps_order_and_edits() {
        let mut ini = Ini::parse("a=1\n# comment\nb = two\ndisk.dataPartition.path=<temp>\n");
        assert_eq!(ini.get("b"), Some("two"));
        ini.set("a", "3");
        ini.set("c", "4");
        ini.remove("disk.dataPartition.path");
        assert_eq!(ini.render(), "a=3\nb=two\nc=4\n");
    }

    #[test]
    fn template_config_removes_temporary_data_partition() {
        let template = Template::parse(
            "t",
            "system_image = \"system-images;android-36;google_apis_playstore;arm64-v8a\"\nram_mb = 3072\ngpu = \"software\"",
        )
        .unwrap();
        let mut config = Ini::parse(
            "disk.dataPartition.path=<temp>\nhw.sdCard=yes\nsdcard.size=512 MB\nhw.keyboard=no\n",
        );
        apply_template(&mut config, "t", &template, &template.image().unwrap());
        assert_eq!(config.get("disk.dataPartition.path"), None);
        assert_eq!(config.get("hw.ramSize"), Some("3072M"));
        assert_eq!(config.get("hw.sdCard"), Some("no"));
        assert_eq!(config.get("sdcard.size"), None);
        assert_eq!(config.get("hw.keyboard"), Some("yes"));
        assert_eq!(config.get("hw.gpu.mode"), Some("swiftshader_indirect"));
        assert_eq!(config.get("PlayStore.enabled"), Some("yes"));
    }

    #[test]
    fn reads_qcow2_snapshot_tags() {
        let list = "Snapshot list:\n\
                    ID        TAG                 VM SIZE                DATE       VM CLOCK\n\
                    1         default_boot            67M 2026-12-12 09:06:48   00:00:28.722\n\
                    2         other                     0 2026-12-12 09:07:00   00:00:01.000\n";
        assert_eq!(qcow2_snapshot_tags(list), ["default_boot", "other"]);
        assert_eq!(qcow2_snapshot_tags(""), Vec::<&str>::new());
    }

    #[test]
    fn stale_lock_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let avd = Avd::new(&home, "t");
        std::fs::create_dir_all(&avd.dir).unwrap();
        std::fs::write(
            avd.dir.join("hardware-qemu.ini.lock"),
            format!("{}\0", u32::MAX - 1),
        )
        .unwrap();
        assert_eq!(avd.writable_pid(), None);
        assert!(!avd.dir.join("hardware-qemu.ini.lock").exists());

        std::fs::write(
            avd.dir.join("hardware-qemu.ini.lock"),
            std::process::id().to_string(),
        )
        .unwrap();
        assert_eq!(avd.writable_pid(), Some(std::process::id()));
    }
}
