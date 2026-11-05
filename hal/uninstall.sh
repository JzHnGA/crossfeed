#!/usr/bin/env bash
# Remove the Crossfeed virtual output device.
set -euo pipefail
rm -rf "$HOME/Library/Audio/Plug-Ins/HAL/Crossfeed.driver"
echo "Restarting the audio server…"
sudo killall coreaudiod 2>/dev/null || true
echo "Removed."
