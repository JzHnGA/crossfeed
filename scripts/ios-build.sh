#!/usr/bin/env bash
# Build Crossfeed for the iOS Simulator. Tauri does not always copy the
# frontend into the Xcode project's assets folder, so do it explicitly.
set -euo pipefail
cd "$(dirname "$0")/../app"
npm run build
rm -rf src-tauri/gen/apple/assets
mkdir -p src-tauri/gen/apple/assets
cp -R dist/. src-tauri/gen/apple/assets/
npx tauri ios build --debug --target aarch64-sim
echo "Built. To run in the simulator:"
echo "  xcrun simctl boot 'iPhone 17 Pro'"
echo "  APP=$(ls -td ~/Library/Developer/Xcode/DerivedData/crossfeed-app-*/Build/Products/debug-iphonesimulator/Crossfeed.app | head -1)"
echo "  xcrun simctl install booted \"\$APP\" && xcrun simctl launch booted com.jzhnga.crossfeed"
