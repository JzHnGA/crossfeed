# Crossfeed virtual output device (macOS)

An AudioServerPlugIn that registers a **"Crossfeed"** output device in the
macOS HAL. Point any app at it and its audio lands in the plugin's capture
ring buffer.

## Status: proof-of-concept

The driver compiles, builds a `.driver` bundle, and exports the factory symbol
(`AudioServerPlugInMain`). It registers one virtual output device (48 kHz,
interleaved 2-ch float32) with the minimal property set, and its IO cycle
captures the final mixed output into a ring buffer.

**Not done / not tested:**
- It has not been loaded into `coreaudiod` (that needs `install.sh` + a real
  Mac, and I can't observe a headless coreaudiod).
- The captured ring buffer is not yet wired into Crossfeed's capture channel.
  The plugin runs **sandboxed** (it can't write files or talk to other
  processes freely), so the hook must be a mach service or localhost socket —
  declared in Info.plist's `AudioServerPlugIn_MachServices` /
  `AudioServerPlugIn_Network` keys. This is the remaining work.

## Build and install

```sh
cd hal
make                # → Crossfeed.driver/
./install.sh        # copies to ~/Library/Audio/Plug-Ins/HAL/ and restarts coreaudiod
./uninstall.sh
```

After installing, "Crossfeed" appears in **System Settings → Sound → Output**.
Selecting it routes that app's audio into the driver; today it is discarded at
the `TODO(wire-to-engine)` hook.

## Why this exists

The Mac already captures system audio with a process tap (muted-while-tapped).
The virtual device is an alternative that lets the user *explicitly* pick
"Crossfeed" as the output — the same model Apple's Multi-Output device uses,
and the thing the Windows VB-Cable step approximates. It is milestone 7.
