# droidtree

Android emulators per git worktree, for coding agents. Runs on Apple Silicon Macs and x86_64 Linux.

An Android Virtual Device grows to 15–20 GB, and running one per worktree multiplies that. droidtree builds each emulator configuration once as a sealed **template**, then runs **instances** of it with the emulator's `-read-only` flag. Instances write only to temporary files that are deleted when they stop. Every `up` starts clean, and several worktrees can run the same template at once.

When a worktree needs its emulator state to last, `up --keep` gives it its own copy of the template instead (see [Kept instances](#kept-instances)).

## Install

```sh
brew install huxleymc/tap/droidtree
droidtree skill install     # teach Claude Code (and other agents) how to use it
droidtree doctor            # check the Android SDK and tools
```

Homebrew works on both macOS and Linux. Without it, download the archive for your system from the [releases](https://github.com/HuxleyMc/droidtree/releases) and put `droidtree` on your `PATH`.

droidtree finds the Android SDK through `ANDROID_HOME`, or where Android Studio puts it: `~/Library/Android/sdk` on macOS, `~/Android/Sdk` on Linux. It needs the `emulator`, `platform-tools` and `cmdline-tools;latest` packages, and a JDK for `avdmanager` (Android Studio's own is found by itself, or set `JAVA_HOME`).

On Linux the emulator needs KVM: virtualization turned on in the firmware, and your user in the `kvm` group (`sudo usermod -aG kvm $USER`, then log in again). `droidtree doctor` checks it.

## Quick start

Write a template to `~/.droidtree/templates/<name>.toml`:

```toml
# ~/.droidtree/templates/pixel-sydney.toml
system_image = "system-images;android-37.0;google_apis"   # droidtree adds this machine's ABI
device = "pixel_9"
ram_mb = 2048         # raised to the image's minimum if lower
data_partition = "4G"
sdcard = false
gpu = "host"          # or "software": if WebViews crash (Android 17+ on a Mac), or on a machine with no GPU
reverse = [8081]      # adb reverse on every up; a worktree's .droidtree.toml can override

[location]            # applied after every boot
lat = -33.8688
lon = 151.2093
network = false       # also mock network/fused location, for apps that don't use GPS

[settings]            # baked into the template at build time
animations = false
locale = "en-AU"
show_taps = true

[[grants]]            # applied by `droidtree install`
package = "com.example.app"
permissions = ["ACCESS_FINE_LOCATION", "POST_NOTIFICATIONS"]

[provision]           # runs once while building the template
apks = ["~/apks/test-helper.apk"]
shell = ["settings put secure immersive_mode_confirmations confirmed"]
root_shell = []       # run after `adb root`; not possible on Play Store images
```

Then build it and run it from a worktree:

```sh
droidtree template build pixel-sydney     # add --snapshot for ~5 s boots
cd ~/code/my-app-feature-x
droidtree up
droidtree install app/build/outputs/apk/debug/app-debug.apk
droidtree adb logcat
droidtree down
```

A template can start from another one with `from = "<template>"`: droidtree clones its AVD (nearly free on APFS, btrfs or XFS, which share the unchanged blocks; a full copy elsewhere) and applies the new template's settings and provisioning on top.

## Commands

| Command | |
|---|---|
| `template build <name> [--snapshot]` | Create the AVD, cold boot, provision, optionally save a boot snapshot, and seal it. With `--snapshot` it waits (up to 5 minutes) for Android to finish its post-boot downloads before saving, so instances started from the snapshot do not repeat them into their temporary files. |
| `template edit <name>` | Boot a template with a window for changes by hand; press Enter to seal it again. |
| `template ls [--json]` / `template rm <name>` | List templates; delete a template's AVD (its TOML file is kept). |
| `up [--template T] [--snapshot \| --keep] [--window] [--json]` | Start this worktree's emulator, or print it if it is running. |
| `down [--discard]` | Stop this worktree's emulator; `--discard` also deletes its kept copy. |
| `install <apk>...` | Install an APK (several are installed as splits), then apply the grants. |
| `adb <args>` | adb with this worktree's serial. |
| `exec -- <cmd>` | Run a command with `ANDROID_SERIAL` set. |
| `env` | Print `export ANDROID_SERIAL=...`, for direnv. |
| `ls [--json]` | List running emulators, and kept copies. |
| `gc [--dry-run]` | Stop emulators whose worktree is gone, forget stopped ones, and delete kept copies of deleted worktrees and temp files crashed emulators left behind. |
| `doctor [--json] [--adb-log]` | Check the SDK, tools, templates, limits and the installed skill. |
| `skill install [--project \| --dir <path>]` / `skill show` | Install or print the agent skill. |
| `report --title <t> --summary <text \| -> [--expected <text>] [--print]` | Open a prefilled GitHub issue; nothing is sent until you submit it. |

All commands act on the worktree holding the current folder; `--worktree <path>` picks another. Results go to stdout, and progress and errors to stderr. `--json` output is stable.

### Kept instances

`up --keep` copies the template's AVD for this worktree (on APFS, btrfs or XFS the copy uses disk only for what changes) and runs the copy writable, so installed apps, logins and data survive `down`. After that, every `up` in the worktree runs the copy, with or without `--keep`, until `down --discard` deletes it.

- `down` powers Android off cleanly so the copy saves everything, which takes a few seconds longer than stopping a clean instance. A crashed emulator can lose recent changes; `down --discard` starts fresh.
- Kept instances always cold boot: `--snapshot` does not apply.
- The copy no longer depends on the template. Rebuilding or editing the template leaves it as it was (`up` says so); `down --discard` and `up --keep` start again from the new build. Removing the template's AVD leaves it working, but its TOML file is still needed.
- `up --template <other>` fails with exit code 2 while the worktree has a copy of a different template.
- A copy grows as the instance writes, up to about the template's `data_partition`, and never shrinks. `gc` deletes the copies of deleted worktrees.
- A running clean emulator cannot become a kept one: `down`, then `up --keep`.

### Per-worktree settings

`.droidtree.toml` at the worktree root:

```toml
template = "pixel-sydney"
reverse = [8082]       # replaces the template's list, e.g. when this worktree's Metro runs on 8082
[[grants]]             # added to the template's grants
package = "com.example.app.debug"
permissions = ["CAMERA"]
```

### Host settings

`~/.droidtree/config.toml`:

```toml
max_running = 3              # default: worked out from host RAM (3 with 16 GB)
default_template = "pixel-sydney"
boot_timeout_secs = 240
```

At the limit, `up` fails with exit code 6 and lists what is running. It never stops another worktree's emulator.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Failure |
| 2 | Wrong usage |
| 3 | Not in a git worktree |
| 4 | Android SDK or a tool is missing |
| 5 | No template, or it is not built |
| 6 | `max_running` reached |
| 7 | No emulator running for this worktree |
| 8 | Boot timeout |
| 9 | Emulator exited while booting |
| 10 | Template busy (in use by instances, or being built or edited) |
| 11 | Root needed on a Play Store image |
| 12 | Not enough disk space |
| 13 | Invalid template or config file |

`adb` and `exec` exit with the code of the command they ran.

## Where things live

Everything is under `~/.droidtree` (or `DROIDTREE_HOME`): `templates/`, the AVDs in `avd/` (droidtree's own `ANDROID_AVD_HOME`, so Android Studio neither lists nor changes them), kept copies in `kept/`, emulator logs in `logs/`, `state.json`, `config.toml` and `last-error.json`.

## Development

```sh
scripts/check.sh                                  # what CI runs: fmt, clippy (warnings fail), tests
ln -s ../../scripts/pre-commit .git/hooks/pre-commit
```

The toolchain is pinned in `rust-toolchain.toml`. Lints are set in `Cargo.toml` (clippy pedantic, no unsafe code). CI runs the checks on Ubuntu and macOS.

`scripts/e2e.sh target/debug/droidtree` builds a template and runs clean and kept instances on real emulators. `.github/workflows/emulator.yml` runs it on a Linux runner with KVM, since macOS runners cannot run the emulator. It runs on pushes to `main`, before a release publishes, and by hand from the Actions tab (pull requests skip it, as it takes about six minutes). Locally, `E2E_IMAGE` and `E2E_GPU` pick an image already installed, such as `E2E_IMAGE="system-images;android-37.0;google_apis" E2E_GPU=host`.

### Releasing

Releases come from git tags, and the binary's version comes from the tag:

```sh
scripts/release.sh 0.2.0            # sets Cargo.toml's version, runs the checks, commits, tags v0.2.0
git push origin main v0.2.0
```

Pushing the tag runs `.github/workflows/release.yml`. It fails unless the tag matches `Cargo.toml`, then runs the checks and the emulator tests and builds the binaries for Apple Silicon macOS and x86_64 Linux (a static musl build) with that version, attaches them to a GitHub release, and commits their URLs and SHA-256s to `Formula/droidtree.rb` in `HuxleyMc/homebrew-tap` (rendered from `packaging/droidtree.rb.in`). That push needs a repository secret, `HOMEBREW_TAP_TOKEN`: a fine-grained token with contents write access to `homebrew-tap` only.

Untagged builds report `git describe` against the latest tag (such as `0.2.0-3-gabc1234`), or the `Cargo.toml` version and commit before the first tag.

## Licence

MIT. See [LICENSE](LICENSE).
