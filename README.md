# Crossfeed

Synchronised multi-device audio relay for macOS, Windows and iOS: play what one
device is playing on any number of others, sample-aligned, with manual control
over each device's timing.

> **Status: milestone 1 of 6.** The sync engine and the desktop UI shell exist.
> Network transport and system-audio capture do not yet; the app currently drives
> the real engine against a simulator (simulated clocks, Wi-Fi and Bluetooth).

## Layout

```
crates/crossfeed-core   Sync engine (no I/O): clock sync, wire format, jitter buffer,
                        sinc resampler, drift-correcting playback scheduler, simulator
crates/crossfeed-cli    `crossfeed sim` — run the simulator from the terminal
app/                    Tauri 2 + Svelte 5 UI (macOS / Windows / iOS)
app/src/design          Design tokens from docs/design/endfield-style-guide.html
docs/design             The UI style guide this app follows
```

## How sync works

1. **Shared clock** — receivers exchange timestamps with the sender ~40×/s. The
   filter keeps the *lower envelope* of forward and return delays separately,
   which rejects Wi-Fi queueing, and fits offset + drift (ppm).
2. **Timestamped audio** — every 5 ms packet carries the sender-clock capture
   time of its first frame and its absolute stream position.
3. **Scheduler** — on each output callback the receiver computes which stream
   frame should be leaving the speaker at that buffer's presentation time, and
   steers its read rate (≤1000 ppm, band-limited sinc interpolation) to match.
   No dropped or repeated samples; large errors re-seek with a fade.
4. **Manual offset** — per-device trim in 0.1 ms steps cancels latency a device
   does not report (Bluetooth, AV receivers). Mic calibration comes in milestone 5.

## Measured accuracy (simulator)

Ground truth is measured from each simulated DAC's actual output, not from the
engine's own estimates. One wired 48 kHz receiver and one Wi-Fi 44.1 kHz
receiver (2.5 ms mean jitter, spikes to 40 ms), drifts −38 / +61 ppm:

| | inter-device error |
|---|---|
| typical RMS | 9 – 35 µs |
| worst 50 ms window | ≤ 66 µs over 8 seeds |
| with 1 % packet loss | ≤ 30 µs, no re-seeks |

Requirement enforced by tests: every device within **100 µs** of the shared schedule.

```sh
cargo test -p crossfeed-core          # 19 tests incl. the sync simulator
cargo run --release -p crossfeed-cli -- sim --seed 3 --jitter 5 --loss 0.01
```

## Running the app

```sh
cd app
npm install
npx tauri dev        # desktop
npx tauri ios init   # once, then: npx tauri ios dev
```

Requires Rust 1.80+, Node 20+, Xcode (macOS/iOS). macOS senders need 14.2+
(Core Audio process taps).

## Roadmap

1. ~~Sync engine + simulator~~ ✔
2. Capture (macOS process tap, Windows WASAPI loopback), playback, UDP transport, Bonjour discovery
3. Desktop app wired to real sessions
4. iOS receiver (background audio, local-network permission)
5. Microphone auto-calibration
6. Hardening, signing, installers, CI on Windows
