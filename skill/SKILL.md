---
name: droidtree
description: Run an Android emulator for the current git worktree with droidtree. Use whenever a task needs an Android emulator or device (to install, run, test or debug an Android, React Native, Expo or Flutter app), instead of calling emulator, avdmanager or Android Studio directly.
---

# droidtree

droidtree gives each git worktree its own Android emulator, started from a sealed template. Several agents can work in different worktrees at once without touching each other's emulators.

## The normal sequence

```sh
droidtree up                      # start this worktree's emulator; prints its serial
droidtree install app-debug.apk   # install, then apply the template's permission grants
droidtree adb shell am start -n com.example/.MainActivity
droidtree exec -- ./gradlew connectedDebugAndroidTest   # any command, with ANDROID_SERIAL set
droidtree down                    # stop it when you are done
```

- `up` is idempotent: if this worktree's emulator is already running it prints it and exits 0. It returns only once Android has booted and the template's on-boot steps (port forwarding, location) are done, so the next command can use the emulator right away.
- Run droidtree from inside the worktree. Your shell does not keep environment variables between commands, so use `droidtree adb ...` and `droidtree exec -- ...` instead of exporting `ANDROID_SERIAL`.
- `droidtree ls --json` lists every running emulator under `instances`, with its `serial`, `worktree`, `template`, `status` and `kept`; the entry with `"current": true` is yours. Kept copies, running or stopped, are listed under `kept` (see below).

## Rules

- Never run `emulator`, `avdmanager` or `sdkmanager` yourself, and never start emulators from Android Studio for this work.
- Never run bare `adb` when more than one device may be connected. Use `droidtree adb`, or `adb -s <serial>` with the serial from `droidtree ls --json`.
- Only stop your own worktree's emulator (`droidtree down`). Never stop, kill or `down --worktree` another worktree's emulator, even when the limit is reached.
- Do not build, edit or remove templates (`droidtree template build | edit | rm`) unless the user asks you to.
- Every `up` starts clean, unless the worktree has a kept copy (below). Otherwise nothing from a previous session survives `down`: reinstall the app, and redo logins or other setup, each time.
- Use `up --keep` only when the user wants the emulator's state (installed apps, logins, data) to last between sessions, whether or not they name the flag. Use `down --discard` only when they ask to delete that state or start fresh: it cannot be undone.

## Kept copies

A worktree may have a kept copy, made by `up --keep`: an emulator whose apps, logins and data survive `down`.

- Once the copy exists, every `up` in the worktree runs it; `--keep` is not needed again. Do not repeat setup that is already there.
- A running emulator cannot become a kept one. If a clean one is already running, `up --keep` only prints it with a note: run `droidtree down`, then `droidtree up --keep`, and redo the setup once.
- `up` prints `kept: true` for a kept emulator, and `ls --json` gives it `"kept": true` under `instances`. The top-level `kept` list holds every copy, running or stopped, with `worktree`, `template`, `running`, `orphaned` (its worktree was deleted) and `current` (it is this worktree's).
- Kept copies always cold boot; `up --snapshot` is ignored for them.
- `down` on a kept emulator takes a few seconds longer, because it shuts Android down cleanly; let it finish.
- `up --template <other>` fails with exit code 2 while the copy exists: tell the user rather than discarding it.

## Choosing a template

`droidtree template ls` lists templates. `up` picks one in this order: `--template <name>`, `template` in the worktree's `.droidtree.toml`, `default_template` in `~/.droidtree/config.toml`, or the only built template. Templates on Play Store images (`google_apis_playstore`) cannot run `adb root`.

`up` cold boots, which takes about 10–30 seconds. `up --snapshot` is ready in about 5 seconds from the template's boot snapshot, if the template was built with one (`template ls` shows `snapshot`). `up --window` shows the emulator window; use it only when the user wants to watch.

## Exit codes

| Code | Meaning | What to do |
|---|---|---|
| 0 | Success | |
| 1 | Failure | Read the message. |
| 2 | Wrong usage | Check `droidtree <command> --help`. |
| 3 | Not in a worktree | Run from inside the git worktree, or pass `--worktree <path>`. |
| 4 | SDK missing | Tell the user; `droidtree doctor` shows what is missing. |
| 5 | No template | List templates with `droidtree template ls`. If none is built, ask the user to build one. |
| 6 | Limit reached | Other worktrees are using every slot. Wait, or ask the user. Never stop their emulators. |
| 7 | Not running | Run `droidtree up` first. |
| 8 | Boot timeout | Run `droidtree down`, then `droidtree up` once more. If it fails again, suggest a report. |
| 9 | Emulator exited | Same as 8. |
| 10 | Template busy | The template is being built or edited. Wait and retry. |
| 11 | Root unavailable | The template's image cannot run as root. Tell the user. |
| 12 | Disk full | Tell the user. |
| 13 | Bad config | A template or config file is invalid; the message names the file. Tell the user. |

`droidtree adb` and `droidtree exec` exit with the code of the command they ran, not these codes.

## WebView crashes

If droidtree prints that a WebView crashed because of OpenGL ES, the template uses `gpu = "host"`, which cannot run WebViews on Android 17+ on a Mac (droidtree only watches for this on macOS). Tell the user to set `gpu = "software"` in the template. It is not a bug in their app.

## Out of scope

droidtree does not tap, type or read the screen. For UI work use another tool, such as agent-device, with the serial from `droidtree ls --json`.

## Reporting droidtree bugs

When droidtree itself misbehaves (a crash, a wrong exit code, an emulator that never finishes booting, temporary files left behind), stop and suggest a bug report to the user. Say in one line what went wrong, and show the exact command you would run:

```sh
droidtree report --title "up hangs after boot on api37" --summary "Ran droidtree up in a fresh worktree. It printed booting and never returned; after 10 minutes I pressed Ctrl-C." --expected "up returns once the emulator has booted."
```

Run it only after the user says yes. It opens a prefilled GitHub issue in their browser; they review it and submit it themselves. Unexpected errors end with a `droidtree report --title "..."` line you can copy. In `--summary`, say plainly what you ran, what happened and what you expected (`--summary -` reads it from stdin).

Do not suggest a report for bugs in the user's app, or for problems in the Android image itself.
