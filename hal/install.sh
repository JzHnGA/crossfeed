#!/usr/bin/env bash
# Build and install the Crossfeed virtual output device.
# coreaudiod loads AudioServerPlugIns only from /Library/Audio/Plug-Ins/HAL
# (system-wide), so this needs sudo.
set -euo pipefail
cd "$(dirname "$0")"
make
DEST=/Library/Audio/Plug-Ins/HAL
sudo mkdir -p "$DEST"
sudo rm -rf "$DEST/Crossfeed.driver"
sudo cp -R Crossfeed.driver "$DEST/"
# Older versions of this script installed per user, where it never loaded.
rm -rf "$HOME/Library/Audio/Plug-Ins/HAL/Crossfeed.driver"
echo "Installed to $DEST/Crossfeed.driver"
echo "Restarting the audio server to load it…"
sudo killall coreaudiod 2>/dev/null || true
echo "Done. \"Crossfeed\" should now appear as an output device in Sound settings."
