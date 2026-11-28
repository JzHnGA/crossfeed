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

**Lip sync for video.** The device reports Crossfeed's end-to-end delay as
its output latency (`kAudioDevicePropertyLatency`), the way AirPlay devices
do. Players that honour the output device's latency (AVFoundation apps such
as QuickTime, Safari, Chrome, IINA/mpv) then hold the picture back by the
same amount. The app sends the value back over the same socket
(`magic "XFHC" | latency_frames u32`, once a second and on change); the
driver says hello once a second while idle so the app learns its address,
notifies the HAL when the value moves by 5 ms or more, and drops back to 0
when it has heard nothing for 5 s. Players with their own audio engine may
ignore device latency — check each one; the app shows the delay in ms for
a manual offset.

**Not done:**
- The bundle has **not been loaded into `coreaudiod`** (run `install.sh` on a
  real Mac and restart the audio server — I can't observe a headless one).
- Whether the sandboxed driver host lets the plugin receive the app's
  reply datagrams (sending already needs the same permission).
- The timestamp mapping (`mOutputTime` → host ticks) and the exact IO
  operation to capture on need on-device verification.

## Build and install

```sh
cd hal
make                # → Crossfeed.driver/
./install.sh        # copies to /Library/Audio/Plug-Ins/HAL/ (sudo) and restarts coreaudiod
./uninstall.sh
```

Then `crossfeed send --source hal` (or the app's "Crossfeed device" source),
and point any app's output at "Crossfeed".

## Why this exists

The Mac already captures system audio with a process tap (muted-while-tapped).
The virtual device is an alternative that lets the user *explicitly* pick
"Crossfeed" as the output — the same model Apple's Multi-Output device uses,
and the thing the Windows VB-Cable step approximates. It is milestone 7.
