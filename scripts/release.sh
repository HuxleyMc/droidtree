#!/bin/sh
# Prepares a release: sets Cargo.toml's version, checks, commits and tags. Push it yourself:
#   scripts/release.sh 0.2.0 && git push origin main v0.2.0
set -eu
cd "$(dirname "$0")/.."
version="${1:?usage: scripts/release.sh <version, such as 0.2.0>}"
version="${version#v}"
case "$version" in
  *[!0-9.]* | "" ) echo "version must look like 1.2.3" >&2; exit 2 ;;
esac
if [ -n "$(git status --porcelain)" ]; then
  echo "Commit or stash your changes first." >&2
  exit 1
fi
if git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
  echo "Tag v$version already exists." >&2
  exit 1
fi
sed -i '' "s/^version = \".*\"/version = \"$version\"/" Cargo.toml
cargo update --workspace --quiet
scripts/check.sh
# Cargo.toml may already have this version (the first release).
if [ -n "$(git status --porcelain)" ]; then
  git commit -q -am "Release $version"
fi
git tag -a "v$version" -m "droidtree $version"
echo "Tagged v$version; this build reports: $(cargo run --quiet -- --version)"
echo "Push with: git push origin main v$version"
