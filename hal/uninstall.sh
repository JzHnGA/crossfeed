#!/usr/bin/env bash
# Remove the Crossfeed virtual output device.
set -euo pipefail
sudo rm -rf /Library/Audio/Plug-Ins/HAL/Crossfeed.driver
rm -rf "$HOME/Library/Audio/Plug-Ins/HAL/Crossfeed.driver"
echo "Restarting the audio server…"
sudo killall coreaudiod 2>/dev/null || true
echo "Removed."
