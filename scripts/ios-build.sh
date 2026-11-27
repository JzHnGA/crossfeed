#!/usr/bin/env bash
# Build Crossfeed for the iOS Simulator. Tauri does not always copy the
# frontend into the Xcode project's assets folder, so do it explicitly.
set -euo pipefail
cd "$(dirname "$0")/../app"
npm run build
# Keep the iOS bundle version in step with the app version (Settings and
# the App Store show it; it was stuck at the template's 0.1.0).
VERSION=$(node -p "require('./src-tauri/tauri.conf.json').version")
perl -pi -e "s/(CFBundle(?:ShortVersionString|Version): \"?)[0-9.]+/\${1}$VERSION/" src-tauri/gen/apple/project.yml
perl -0pi -e "s#(<key>CFBundle(?:ShortVersionString|Version)</key>\s*<string>)[0-9.]+#\${1}$VERSION#g" src-tauri/gen/apple/crossfeed-app_iOS/Info.plist
rm -rf src-tauri/gen/apple/assets
mkdir -p src-tauri/gen/apple/assets
cp -R dist/. src-tauri/gen/apple/assets/
npx tauri ios build --debug --target aarch64-sim
echo "Built. To run in the simulator:"
echo "  xcrun simctl boot 'iPhone 17 Pro'"
echo "  APP=$(ls -td ~/Library/Developer/Xcode/DerivedData/crossfeed-app-*/Build/Products/debug-iphonesimulator/Crossfeed.app | head -1)"
echo "  xcrun simctl install booted \"\$APP\" && xcrun simctl launch booted com.jzhnga.crossfeed"
