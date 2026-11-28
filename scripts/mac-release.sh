#!/bin/bash
# Build the macOS installer locally and publish it to the GitHub release
# for the version in app/src-tauri/tauri.conf.json. Fallback for when CI
# is unavailable; the recipe and its toolchain caveats are documented in
# docs/windows-cross-build.md (plain-cargo build + tauri bundle dodges the
# Xcode-beta dyld bug — do NOT reintroduce linker rustflags).
#
# Usage (on the Mac, from the repo root):
#   git pull && bash scripts/mac-release.sh
#
# Prereqs: Rust (rustup, stable, aarch64-apple-darwin default), Node 20+,
# Xcode Command Line Tools, and an authenticated GitHub CLI
# (brew install gh && gh auth login).
set -euo pipefail
cd "$(dirname "$0")/.."

for tool in cargo node gh python3; do
  command -v "$tool" >/dev/null || { echo "missing $tool — see the header of this script"; exit 1; }
done

git checkout main
git fetch origin --tags
git pull --ff-only origin main

VERSION=$(node -p "JSON.parse(require('fs').readFileSync('app/src-tauri/tauri.conf.json','utf8')).version")
TAG="v$VERSION"
DMG="target/aarch64-apple-darwin/release/bundle/dmg/Crossfeed_${VERSION}_aarch64.dmg"

# Stale corrupt dylibs from a previous broken build make proc-macro
# loading fail with E0463 (see the docs); remove them before building.
if python3 - <<'EOF'
import ctypes, glob, os, sys
bad = []
for f in glob.glob('target/release/deps/*.dylib') + glob.glob('target/aarch64-apple-darwin/release/deps/*.dylib'):
    try:
        ctypes.CDLL(f)
    except OSError:
        bad.append(f)
for f in bad:
    os.remove(f)
sys.exit(0 if bad else 1)
EOF
then
  echo "removed stale corrupt dylibs; re-run the script"
  exit 1
fi

echo "== building $TAG =="
cd app
[ -d node_modules ] || npm ci
npm run build
# Plain cargo, not `tauri build`: the CLI's cargo invocation trips the
# Xcode-beta LINKEDIT bug on release-mode proc-macro dylibs.
( cd src-tauri && cargo build --release --target aarch64-apple-darwin -p crossfeed-app --features tauri/custom-protocol )
# iCloud Drive (e.g. a checkout under ~/Documents) stamps Finder info on
# the fresh .app, and codesign then refuses it ("resource fork, Finder
# information, or similar detritus"). Bundle once, strip, bundle again.
APP="../target/aarch64-apple-darwin/release/bundle/macos/Crossfeed.app"
npx tauri bundle --bundles dmg --target aarch64-apple-darwin || {
  [ -d "$APP" ] && xattr -cr "$APP" ../hal/Crossfeed.driver
  npx tauri bundle --bundles dmg --target aarch64-apple-darwin
}
cd ..

[ -f "$DMG" ] || { echo "missing $DMG — build failed"; exit 1; }

echo "== uploading $(basename "$DMG") to release $TAG =="
if gh release view "$TAG" >/dev/null 2>&1; then
  gh release upload "$TAG" "$DMG" --clobber
else
  gh release create "$TAG" "$DMG" --title "$TAG" \
    --notes "Local macOS build (CI fallback); see docs/windows-cross-build.md."
fi
echo "done: https://github.com/JzHnGA/crossfeed/releases/tag/$TAG"
