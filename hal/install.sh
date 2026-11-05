#!/usr/bin/env bash
# Build and install the Crossfeed virtual output device for the current user.
set -euo pipefail
cd "$(dirname "$0")"
make
mkdir -p "$HOME/Library/Audio/Plug-Ins/HAL"
cp -R Crossfeed.driver "$HOME/Library/Audio/Plug-Ins/HAL/"
echo "Installed to ~/Library/Audio/Plug-Ins/HAL/Crossfeed.driver"
echo "Restarting the audio server to load it…"
sudo killall coreaudiod 2>/dev/null || true
echo "Done. \"Crossfeed\" should now appear as an output device in Sound settings."
