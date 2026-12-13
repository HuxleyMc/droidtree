#!/bin/sh
# Runs droidtree against real emulators: builds a template, then checks clean and kept instances,
# down --discard and gc. Needs an Android SDK, a JDK and hardware acceleration (KVM on Linux).
# Used by .github/workflows/emulator.yml:  scripts/e2e.sh target/debug/droidtree
set -eu
droidtree=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
work="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/droidtree-e2e"
rm -rf "$work"
mkdir -p "$work/home/templates"
export DROIDTREE_HOME="$work/home"

step() { printf '\n== %s\n' "$*"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
dt() { "$droidtree" "$@"; }
shell() { dt adb shell "$@" | tr -d '\r'; }

# No ABI: droidtree picks the host's. Runners have no GPU, so render in software.
# E2E_IMAGE and E2E_GPU override these, to reuse an image already installed.
cat > "$DROIDTREE_HOME/templates/e2e.toml" <<TOML
system_image = "${E2E_IMAGE:-system-images;android-35;google_apis}"
ram_mb = 2048
data_partition = "2G"
gpu = "${E2E_GPU:-software}"
TOML
echo "boot_timeout_secs = 600" > "$DROIDTREE_HOME/config.toml"
git init -q "$work/clean"
git init -q "$work/kept"

step doctor
dt doctor || true

step template build
dt template build e2e

step "clean instance"
cd "$work/clean"
dt up
[ "$(shell getprop sys.boot_completed)" = 1 ] || fail "clean instance did not boot"
shell settings put global droidtree_e2e clean
dt down
dt up
[ "$(shell settings get global droidtree_e2e)" = null ] || fail "a clean instance kept state across down"
dt down

step "kept instance"
cd "$work/kept"
dt up --keep
shell settings put global droidtree_e2e kept
dt ls --json | grep -q '"kept": true' || fail "ls --json does not show the kept instance"
dt down
dt up
[ "$(shell settings get global droidtree_e2e)" = kept ] || fail "the kept instance lost its state across down and up"
dt down
dt down --discard
# --keep, so this boot also leaves the kept copy that the gc step needs.
dt up --keep
[ "$(shell settings get global droidtree_e2e)" = null ] || fail "down --discard did not start fresh"
dt down

step "gc deletes the kept copy of a deleted worktree"
cd "$work"
rm -rf "$work/kept"
dt gc
[ -z "$(ls -A "$DROIDTREE_HOME/kept")" ] || fail "gc left a kept copy behind"

step "no temp files left"
dt gc --dry-run 2>&1 | grep -q "nothing to clean up" || fail "gc still finds things to clean up"

echo
echo "e2e passed"
