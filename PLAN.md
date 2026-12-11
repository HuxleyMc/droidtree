# droidtree plan

A Rust CLI for running Android emulators per git worktree, built for coding agents. macOS (Apple Silicon) only for now.

## Problem

Each AVD grows to 15–20 GB. On this machine `Pixel_9.avd` is 16 GB:

| File | Size | Why |
|---|---|---|
| `userdata-qemu.img.qcow2` | 12 GB | qcow2 overlay on a 7.9 MB base; it only grows, even past `disk.dataPartition.size=8G` |
| `snapshots/default_boot` | 3 GB | Quick Boot RAM dump (~`hw.ramSize`), rewritten on every exit |
| `sdcard.img` | 512 MB | fully allocated |

The system image is already shared from the SDK, so the cost is user data growth and snapshots. Running one emulator per worktree multiplies it.

## Approach

- **Templates** are sealed AVDs: built once from a TOML file, provisioned, then never written to again.
- **Instances** run a template with the emulator's `-read-only` flag. Several can run from one AVD at once; writes go to temporary files deleted on exit. An instance uses no permanent disk, and every `up` starts clean.
- **No snapshots by default.** Instances cold boot. `--snapshot` opts in: the template stores a boot snapshot, and instances load it with `-no-snapshot-save` so it is never rewritten.
- **Play Store or not** is chosen per template (`google_apis` is rootable, `google_apis_playstore` is not). Building a template fails early if a provisioning step needs root on a Play Store image.
- droidtree keeps its AVDs in its own `ANDROID_AVD_HOME` (`~/.droidtree/avd`) so Android Studio neither lists nor changes them.
- The SDK is found through `ANDROID_HOME` or `~/Library/Android/sdk`, not `PATH`.

## Limits

`max_running` in `~/.droidtree/config.toml`, defaulting to a value worked out from host RAM (about 3 on a 16 GB Mac, see spike results). At the limit, `up` fails and lists what is running; it never stops another worktree's emulator.

droidtree passes `-lowram` when `ram_mb` is below 4096; without it the emulator raises newer images to their own minimum (4096 MB for API 37). `ls` shows the real value from `hardware-qemu.ini`.

## Template file

```toml
# ~/.droidtree/templates/pixel-sydney.toml
system_image = "system-images;android-37.0;google_apis;arm64-v8a"
device = "pixel_9"
ram_mb = 2048         # raised to the image's minimum if lower
data_partition = "4G"
sdcard = false
gpu = "host"          # or "software" if WebViews crash (Android 17+ on a Mac)
reverse = [8081]      # adb reverse on every up; a worktree's .droidtree.toml can override

[location]            # runtime state: applied after every boot
lat = -33.8688
lon = 151.2093
network = false       # also mock network/fused location, for apps that don't use GPS

[settings]            # baked into the template at build time
animations = false
locale = "en-AU"
show_taps = true

[[grants]]            # applied by `droidtree install`, since the app is not in the template
package = "com.example.app"
permissions = ["ACCESS_FINE_LOCATION", "POST_NOTIFICATIONS"]

[provision]           # runs once while building the template
apks = ["~/apks/test-helper.apk"]
shell = ["settings put secure immersive_mode_confirmations confirmed"]
```

## CLI

```
droidtree template build <name> [--snapshot]   # create AVD, cold boot, provision, (snapshot), seal
droidtree template edit <name>                 # boot it with a window for hand changes, then seal again
droidtree template ls | rm

droidtree up [--template T] [--snapshot | --keep] [--window]
droidtree down [--discard]                     # --discard deletes the kept copy
droidtree install <apk>                        # install, then apply the template's grants
droidtree adb <args>                           # adb with this worktree's serial
droidtree exec -- <cmd>                        # run cmd with ANDROID_SERIAL set
droidtree env                                  # ANDROID_SERIAL=..., for direnv
droidtree ls [--json]
droidtree gc                                   # stop emulators whose worktree is gone; clean leftover temp files
droidtree doctor

droidtree skill install [--project | --dir <path>]
droidtree skill show

droidtree report --title <t> --summary <text | -> [--expected <text>] [--print]
```

The worktree is found with `git rev-parse --show-toplevel`.

Rules for agent use:

- `up` is idempotent: if this worktree's instance is running it prints it and exits 0. It returns only after `sys.boot_completed` and the on-boot steps.
- `adb` and `exec` exist because agent shells do not keep environment variables between commands.
- `down` acts only on this worktree; another needs `--worktree <path>`.
- Each failure (limit reached, no template, SDK missing, boot timeout) has its own exit code, and the message names the next step.
- `--json` output is stable.

## Agent skill

`SKILL.md` is compiled into the binary (`include_str!`), so the installed skill always matches the binary. `skill install` writes it to `~/.claude/skills/droidtree/`, `.claude/skills/droidtree/` with `--project`, or any `--dir`. `doctor` warns when the installed copy is older than the binary.

It covers:

- When to use droidtree instead of `emulator`, `avdmanager` or Android Studio.
- The normal sequence: `up`, `install`, `adb`/`exec`, `down`.
- Rules: never call `emulator`/`avdmanager` directly; never run bare `adb` with several devices up; do not stop other worktrees' instances; do not build or edit templates unless asked.
- Instances start clean every `up`, so session setup must be redone.
- Picking a template with `template ls`.
- What each exit code means and what to do.
- Out of scope: UI driving. Use other tools (such as agent-device) with the serial from `ls --json`.
- When to suggest a `droidtree report` to the user, and never to run it without their go-ahead (see Bug reports).

## Taken from robomori

Robomori (`HuxleyMc/robomori-app`, Kotlin) already solves several of these problems. Ideas reused:

**Launching and RAM**
- `-lowram` below 4096 MB (see Limits).
- Start the emulator detached, with its output appended to a log file per instance. `report` reads its tail.
- When ending an `adb` command droidtree started, end only that process: if it started the adb server, killing the process tree would cut off every device.

**Ownership**
- The owner is the git worktree root: walk up from the current folder to the first one holding `.git` (a file in worktrees, a folder in the main checkout).
- The state file is changed under an exclusive file lock and written to a temp file then renamed, so two agents never take the same port and a crash never leaves it half-written.
- An entry is stale when its worktree folder no longer exists, or when the emulator on that port is a different run. A run is identified by `adb -s <serial> emu avd discoverypath`, which changes each time an emulator starts, so a port reused after a crash is never mistaken for ours.
- An emulator writes its PID into `hardware-qemu.ini.lock` in the AVD folder. droidtree reads it to see whether a template is running writable, and deletes the lock if that process is dead.

**Templates**
- Never run a template writable (`build` or `edit`) while read-only instances use it; refuse with the list of instances. Writing under running instances would corrupt them.
- Default provisioning: turn Wi-Fi on (`cmd wifi set-wifi-enabled enabled`), turn off the lock screen (`locksettings set-disabled true`), set `hw.keyboard=yes` so the Mac keyboard works with `--window`.
- Before building, check free disk: the emulator refuses to set up a new data partition unless 120% of its size is free, even though the file is sparse.
- `template build` installs a missing system image with `sdkmanager --install`, answering its licence prompts.
- Building a template from another one: copy the AVD folder (APFS clone), replace the old path in its `.ini`, `.txt` and `.conf` files, set `AvdId` and `avd.ini.displayname`, and delete `hardware-qemu.ini`, `multiinstance.lock`, `read-snapshot.txt`, `emu-launch-params.txt` and `tmpAdbCmds`.

**Graphics**
- On a Mac, `-gpu host` provides only OpenGL ES 3.0, and WebViews on Android 17 (API 37) and newer crash with it. Templates get `gpu = "host" | "software"` (`swiftshader_indirect`; slower, and ~1.4 GB more host memory in the spike). droidtree watches `adb logcat -s chromium:F` for `gl_version_info` or "Chrome runs only on top of OpenGL ES". If it appears, droidtree prints an error saying to set `gpu = "software"`.

**Location**
- Turn location on first: `cmd location set-location-enabled true --user current` (API 28+), then `emu geo fix <lon> <lat>`.
- `geo fix` feeds only the GPS provider. Apps that use network or fused location may need test providers (`cmd location providers add-test-provider network …`, `set-test-provider-location`). Template option `location.network = true`.

**Port forwarding**
- `adb reverse` lets the emulator reach servers on the Mac (Metro, a local API). On every `up`, droidtree applies `reverse` ports from the template, or from `.droidtree.toml` in the worktree when each worktree runs its dev server on a different host port.

**CLI conventions**
- Results go to stdout, progress and errors to stderr. Exit 0 = success, 1 = failure, 2 = wrong usage, plus droidtree's specific codes.

**For `report` and `doctor`**
- Include the last 60 lines of the adb server's own log, `$TMPDIR/adb.<uid>.log` (redacted), which explains adb disconnects.
- List each SDK tool as available or missing, with its path.

**Not taken:** the gRPC screen stream, UI driving, network inspection, claiming the user's own emulators, licensing.

## Bug reports

`droidtree report` opens a prefilled GitHub "new issue" page for `HuxleyMc/droidtree` (compiled in) in the browser. It never submits anything itself: the user reads the issue, edits it and clicks Submit. droidtree makes no network calls; it builds a URL and runs `open`.

**Input from the agent:** `--title`, `--summary` (text, or `-` for stdin), optional `--expected`. The skill tells agents to say what they ran, what happened and what they expected, in plain words.

**Collected automatically:**

- droidtree version, macOS version, CPU architecture, host RAM
- emulator, adb and cmdline-tools versions
- the template in use: system image, real RAM (from `hardware-qemu.ini`), GPU mode, whether `--snapshot` was used
- number of running instances and `max_running`
- `doctor` results
- the last failed droidtree command, from `~/.droidtree/last-error.json`, which every failing command writes: command and arguments, exit code, error message, time
- the last 40 lines of that instance's emulator log

**Redaction** runs on all of it before the URL is built:

- the home directory becomes `~`, and the username is removed
- worktree paths become `<worktree>`
- package names from `[[grants]]` and APK file names become `<package>` and `<apk>`, since they can name unreleased apps
- no environment variables are included

**Length:** GitHub rejects issue URLs longer than about 8 KB. If the body fits, it goes in the URL. If not, droidtree writes the full report to `~/.droidtree/reports/<time>.md`, copies it to the clipboard with `pbcopy`, and opens the page with a short body saying to paste it. The log tail is cut first, before the summary.

**Issue form:** the repo has `.github/ISSUE_TEMPLATE/bug.yml` (a GitHub issue form) with the fields summary, expected, system, last error, log, and "Filed by an agent" (yes/no). Issue forms accept values for their fields from URL parameters, so each part goes in its own field, and the form applies the `bug` label.

**Output:** the command prints the file path (if one was written) and a line for the agent to pass on, such as `Opened a prefilled issue in your browser; review and submit it.` `--print` prints the URL and body without opening anything, for when no browser is available.

**The user decides whether to report (from the skill).** When droidtree itself misbehaves, for example a crash, a wrong exit code, an instance that never finishes booting, or temp files left behind, the agent stops and suggests a report: one line on what went wrong and the exact `droidtree report` command it would run. It runs the command only after the user says yes. Not for bugs in the user's app or the Android image.

To make the suggestion easy, unexpected errors (boot timeout, emulator crash, an internal error; not expected ones like "limit reached" or "no template") end with `If this looks like a droidtree bug, run: droidtree report --title "..."`, with the title filled in from the error. Agents copy that line into their suggestion.

## Kept instances

`up --keep` gives a worktree an instance whose state survives `down`.

- The template's AVD is cloned (`cp -c`) into `~/.droidtree/kept/<worktree folder>-<FNV-1a hash of its path>.avd`, launched with that folder as `ANDROID_AVD_HOME`, so kept AVDs never clash with template names. `kept.json` in the copy (worktree, template, the template's `built_at`) is written last; a copy without it is unfinished and is replaced on the next `up --keep`.
- The AVD's qcow2 overlays name their base images by relative path, so a clone stands alone: rebuilding, editing or removing the template does not affect it, and `template build` does not wait for kept instances. `up` notes when the template's `built_at` differs from the copy's.
- Once a copy exists, every `up` in the worktree runs it, flag or not. `up --template <other>` fails with exit code 2 (usage) and says to run `down --discard` first. `--snapshot` is ignored (kept instances cold boot with `-no-snapshot-save`; a Quick Boot snapshot would be ~3.5 GB per worktree, and the template's stops matching once the disk changes).
- `down` powers off with `sync` and `reboot -p`, as template builds do, since `emu kill` loses unflushed writes. `down --discard` stops it with `emu kill` and deletes the copy, including an unfinished one.
- `gc` deletes copies whose worktree is gone. `ls --json` gains `kept` on each instance and a top-level `kept` list of copies (`worktree`, `template`, `path`, `created_at`, `running`, `orphaned`).

Measured on this Mac (API 37, 2 GB data partition): cloning and the first boot used about 16 MB of disk, `up` took 9 s and `down` 7.5 s. A setting and a file in `/data/local/tmp` survived `down` and `up`, and were gone after `down --discard`.

## State

A small record of worktree → port, serial, PID and template, under a file lock (`fd-lock`) or SQLite (`rusqlite`), since several agents run commands at once. Console ports are even numbers from 5554.

## Crates

`clap`, `serde` + `toml`, `serde_json`, `anyhow`, `fd-lock` or `rusqlite`, `std::process` for `emulator` and `adb`. APFS clones (`reflink-copy`) are only needed for building a template from another template and for `--keep`.

## Distribution

Homebrew, from a separate tap repo `HuxleyMc/homebrew-tap` holding `Formula/droidtree.rb`:

```
brew install huxleymc/tap/droidtree
```

On a version tag, a GitHub Actions release job in this repo builds the macOS arm64 binary, attaches it to a GitHub release, then commits the new URL and SHA-256 to the formula in `HuxleyMc/homebrew-tap`. That push needs a token with write access to the tap repo, stored as a secret here (a fine-grained PAT limited to `homebrew-tap`, or a deploy key). The formula's `caveats` say to run `droidtree skill install`.

## Milestones

0. **Spike** (shell only): done, see results below.
1. Template build from TOML, `up`/`down`/`ls`/`env`, port allocation, RAM limit.
2. On-boot steps, `install` with grants, root and Play Store checks, `adb` and `exec`.
3. Skill: embedded `SKILL.md`, `skill install/show`, `doctor`, stable exit codes and JSON, `last-error.json`, `report` with redaction and the issue form. Test it by giving a fresh agent a worktree task.
4. `--snapshot`, `gc`, `--keep` (see Kept instances).
5. Release: GitHub Actions build, Homebrew tap.

## Spike questions

1. Do several `-read-only` instances run from one AVD without lock conflicts?
2. Does provisioned state (settings, installed APKs) show up in a read-only instance?
3. How much temp disk does a running instance use, where, and is it left behind after a crash?
4. Does a snapshot load in read-only mode?
5. Is 2 GB guest RAM enough, and what does each emulator process really use on the host?

Results go in the section below.

## Spike results (2026-12-11)

Tested on this Mac (16 GB RAM, Apple Silicon, emulator 37.3.10) using images `android-37.0;google_apis` and `android-36;google_apis_playstore`.

| Question | Result |
|---|---|
| 1. Several `-read-only` instances | Work. Two ran from one AVD with no lock conflicts. Template files unchanged (same checksum). |
| 2. Provisioned state in instances | Carries over, but only if the template was shut down properly (see below). |
| 3. Temp disk | Writes go to `/private/tmp/android-$USER/emulator-*.qcow2`: ~160–190 MB per instance after boot. Deleted on clean exit; left behind after `kill -9`. |
| 4. Snapshot in read-only | Loads. Ready in 5.3 s vs 12–15 s cold boot. Each snapshot is 3.5 GB. |
| 5. 2 GB RAM | Not possible on these images (see below). |

Other measurements: first cold boot 25 s, later ones 12–15 s; template AVD on disk ~1 GB.

### Findings that change the design

- **`avdmanager` writes `disk.dataPartition.path=<temp>`**, which makes the data partition temporary even when writable, so provisioning would be thrown away. Template build must delete that line. Also set `hw.sdCard=no`.
- **`adb emu kill` does not flush the guest's disk.** A file written before it was lost. Android settings are also written a moment after `settings put`. Template build must: wait ~5 s after the last settings change, `adb shell sync`, then `adb shell reboot -p` and wait for the process to exit. Settings then carry over.
- **`emu kill` saves a `default_boot` snapshot (3.5 GB) by itself.** Every emulator launch droidtree makes, including template builds, passes `-no-snapshot-save` unless deliberately saving one.
- **The emulator raises RAM on newer images unless `-lowram` is passed.** Without it, API 37 forced 4096 MB and API 36 Play Store forced 2560 MB, ignoring config and `-memory`. With `-lowram` and `hw.ramSize=2048`, API 37 got 2 GB (found in robomori's launch code, then tested). droidtree passes `-lowram` whenever `ram_mb` is below 4096, and still reads the real value from `hardware-qemu.ini`.
- **`-lowram` caps growth but doesn't lower idle cost.** Host footprint at rest was ~2.6 GB with either a 2 GB or a 4 GB guest; the difference shows only under load.
- **Host memory is the real limit.** Private footprint per instance right after boot: ~2.6 GB (`-gpu host`), ~4.0 GB (`-gpu swiftshader_indirect`), 2.9 GB for API 36. With two API 37 instances running plus normal desktop apps, the Mac was at 15 GB used, 6 GB compressed, 224 MB free. Default to `-gpu host`, and work out `max_running` from host RAM, not a fixed 5. On 16 GB that is about 3.
- **`gc` must delete orphaned temp overlays**: files in `/private/tmp/android-$USER/` that no running emulator has open (`lsof`).
