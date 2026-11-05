# Crossfeed virtual output device (macOS)

An AudioServerPlugIn that registers a **"Crossfeed"** output device in the
macOS HAL. Point any app at it and its audio lands in the plugin's capture
ring buffer.

## Status: wired, not yet loaded

The driver compiles, builds a `.driver` bundle, and exports the factory symbol
(`AudioServerPlugInMain`). It registers one virtual output device (48 kHz,
interleaved 2-ch float32) and **streams its captured output over a localhost
UDP socket** (127.0.0.1:47801, one datagram per IO cycle:
`magic | host_ns | frame_count | float32 samples`). The Rust side
(`crates/crossfeed-audio/src/hal_source.rs`) receives that and feeds it into
the normal capture channel with sample-accurate timestamps. Use it with
`crossfeed send --source hal`, or "Crossfeed device" in the app.

**Not done:**
- The bundle has **not been loaded into `coreaudiod`** (run `install.sh` on a
  real Mac and restart the audio server — I can't observe a headless one).
- The timestamp mapping (`mOutputTime` → host ticks) and the exact IO
  operation to capture on need on-device verification.

## Build and install

```sh
cd hal
make                # → Crossfeed.driver/
./install.sh        # copies to ~/Library/Audio/Plug-Ins/HAL/ and restarts coreaudiod
./uninstall.sh
```

Then `crossfeed send --source hal` (or the app's "Crossfeed device" source),
and point any app's output at "Crossfeed".

## Why this exists

The Mac already captures system audio with a process tap (muted-while-tapped).
The virtual device is an alternative that lets the user *explicitly* pick
"Crossfeed" as the output — the same model Apple's Multi-Output device uses,
and the thing the Windows VB-Cable step approximates. It is milestone 7.
