# Crossfeed

Synchronised multi-device audio relay for macOS, Windows and iOS: play what one
device is playing on any number of others, sample-aligned, with manual control
over each device's timing.

> **Status: milestone 3 of 6.** The desktop app runs live sessions (send or
> receive, pairing code, live topology and diagnostics, per-device offsets
> remembered by name) and keeps the simulator as a second mode. Receivers pair
> with a 6-digit code; all traffic after pairing is encrypted.

## Layout

```
crates/crossfeed-core   Sync engine (no I/O): clock sync, wire format, jitter buffer,
                        sinc resampler, drift-correcting playback scheduler, simulator
crates/crossfeed-audio  Monotonic clock, cpal playback, system capture
                        (macOS process tap, Windows WASAPI loopback), test tone
crates/crossfeed-net    Protocol v2 over UDP, mDNS discovery, sender/receiver sessions
crates/crossfeed-cli    `crossfeed` — send, receive, devices, doctor, measure, probe, sim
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
4. **Loss recovery** — Wi-Fi drops packets in bursts (radio power-saving,
   roaming). Receivers spot sequence gaps and NACK exactly the missing
   packets; the sender resends them from a 5 s history. The shared delay
   (default 200 ms) is ~50× a LAN round trip, so packets are re-requested
   until they arrive or their play time passes. Outages shorter than the
   delay are fully recovered; longer ones are partly recovered. If the
   receiver falls further behind than the jitter buffer — e.g. a clock
   re-fit outlasting it after a long burst — the unrecoverable hole is
   skipped and playback re-seeks at the live edge (one counted resync)
   instead of buffering forever.
5. **Pairing and encryption** — the sender shows a 6-digit code; a receiver
   proves it knows it with SPAKE2 (no offline guessing from captured traffic,
   one online guess per handshake, 10 handshakes per IP per minute). HKDF
   derives one ChaCha20-Poly1305 key per direction; every datagram carries a
   64-bit counter nonce and is checked against a 1024-entry replay window.
6. **Manual offset** — per-device trim in 0.1 ms steps cancels latency a device
   does not report (Bluetooth, AV receivers). Mic calibration comes in milestone 5.
7. **Suspend resilience** — while a session is live the app asks the OS not to
   sleep (`SetThreadExecutionState` with away mode on Windows, `caffeinate` on
   macOS). If a machine still sleeps (low battery, modern standby), both sides
   recover on their own: the receiver notices the wall-clock gap and resets
   its clock fit and loss tracker immediately; samples that disagree with the
   fit by >100 ms three times in a row reset it from the sender side too
   (re-lock in ~1–2 s instead of up to 64 s). The sender keeps a departed
   receiver's session keys for 30 minutes, so a woken receiver resumes
   without pairing again. A Windows sender rebuilds its loopback capture
   when it wakes (a gap of more than 5 s between maintenance ticks), retrying
   every second until the audio device is back.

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
cargo test -p crossfeed-core          # 28 tests incl. the sync simulator
cargo run --release -p crossfeed-cli -- sim --seed 3 --jitter 5 --loss 0.01
cargo run --release -p crossfeed-cli -- sim --burst-rate 0.5 --burst-ms 100 --recovery --delay 200
```

## Measured accuracy (real hardware)

`crossfeed measure` runs two real receivers on one Mac — one on the left
channel, one on the right of the same output — and records what they hand
to the device with a Core Audio tap of just those two processes (which also
mutes them, so the test is silent). Every 50 ms window is fitted against the
ideal schedule. MacBook Pro speakers, macOS 27.2:

| | result |
|---|---|
| left − right (inter-device) | mean +0.5 µs, sd 1.4 µs, max deviation 2.4 µs |
| each receiver vs schedule | sd 0.8 – 1.4 µs (plus the device's fixed 11.5 ms tap→DAC latency) |
| `--offset-right 2.5` | measured +2502.5 µs (manual trim accurate to ~3 µs) |
| `crossfeed probe` | cpal timestamps share `now_ns()`'s clock, 0.8 µs rms jitter |

This isolates the engine, transport and scheduler on real audio hardware over
the loopback interface.

**Loss recovery** (receiver drops all traffic for N ms every 2 s, 20 s run,
real sockets, 200 ms delay):

| outage | lost frames without recovery | with recovery |
|---|---|---|
| 80 ms | 30,720 | **0** |
| 150 ms | 57,600 | **0** |
| 250 ms (> delay) | 96,000 | 33,221 (318 packets resent, 131 too late) |

First Mac ↔ Windows test over Wi-Fi (before recovery): locked in ~3 s both
ways, engine-estimated error mostly within ±40 µs; dropouts came from Wi-Fi
bursts of up to ~280 ms. If a network has outages that long, use `--delay 350`. Cross-machine numbers (Wi-Fi, Windows) come next: run
`crossfeed send --sync-test 15 --seconds 1800` with the receivers paired and a
microphone on the sender. Every 15 s the music pauses for a few seconds while
each device plays a chirp train; at the end it prints the inter-device spread
at the microphone (includes the acoustic path, ≈ 2.9 ms per metre, so keep the
mic about equally far from every speaker) and each device's drift over the run
(independent of where the mic stands).

## Using the CLI

```sh
cargo build --release -p crossfeed-cli
B=target/release/crossfeed

$B doctor                       # can this machine send? (VB-Cable on Windows)
$B send                         # capture system audio, stream it, play locally in sync; prints a pairing code
$B send --source tone           # test signal instead of system audio
$B devices                      # who is on the network
$B receive --code 123456        # join the only sender (or --sender NAME / IP:PORT)
$B receive --offset -4.2        # manual trim in ms (positive = later)
$B receive --test-outage-ms 150 # simulate Wi-Fi outages to see recovery work
$B measure                      # silent end-to-end sync test (macOS)
$B send --sync-test 15 --sync-log sync.csv   # real cross-device sync, measured with the mic
```

**Sender's own speakers.** The sender plays the stream too, through the same
scheduler with its own clock, so it stays in sync with every receiver.

* **macOS 14.2+**: the process tap mutes the original audio while it captures,
  and Crossfeed (excluded from the tap) replays it delayed. The first run asks
  for audio-capture permission.
* **Windows**: install the free [VB-Cable](https://vb-audio.com/Cable/) and set
  *CABLE Input* as the default playback device. Apps play into the cable,
  Crossfeed captures it with WASAPI loopback and plays the delayed copy on your
  real speakers (auto-selected, or `--output NAME`). `crossfeed doctor` checks this.

**Windows limitation — exclusive mode.** Apps that open an audio device in
exclusive (WASAPI) mode bypass loopback capture, so their sound never reaches
Crossfeed. This is rare (games using `--exclusive-mode`, some ASIO/WASAPI
"bit-perfect" players); most apps use shared mode and are captured fine. There
is no workaround short of a virtual driver (milestone 7).

**Windows hardware test:** `.\scripts\windows-test.ps1 [-Sender IP:PORT] [-Send]`
writes `crossfeed-windows-test.txt`. CI builds and tests on macOS and Windows
and uploads the CLI as an artifact.

## The app

**Live** mode (default): *Send* captures this device's audio, shows a pairing
code and plays in sync locally; *Receive* lists senders found on the network
(or takes an address) and joins with the code. The stage shows every paired
device; the diagnostics band shows each one's sync error over the last 60 s
— the engine's own estimate, labelled as such. Offsets apply immediately,
reach remote receivers over the encrypted channel, and are remembered per
device name. Every device has a volume slider and mute (remote receivers are
controlled from the sender's screen; gain = volume²), and a master fader in
the rail scales every device together — the per-device balance is kept, so
dragging the master back up restores it — and a live 24-band
spectrum of what it is actually playing; the sender node shows the source
spectrum and holds this device's own speakers. Drag devices (and the listener
marker) to where they physically are; with **Room L / R** on, a device left of
the listener plays the left channel and one on the right the right channel
(per-device override: Auto / Stereo / Left / Right / Mono). The diagnostics
band shows a live scrolling spectrogram of what each device emits.

**Bluetooth and AirPlay outputs.** Each device reports its output name, link
type (detected via Core Audio on macOS, the endpoint enumerator on Windows)
and the latency its driver reports. With **Auto** shared latency (default) the
sender raises the shared delay to cover the slowest device's output latency
plus any negative trim (Bluetooth ≈ 150–300 ms, AirPlay ≈ 2 s), and lowers it
again when that device leaves; without this a slow device could only buffer.
Outputs follow the system default and are rebuilt when headphones connect or
disconnect; a specific output can be chosen per device. Bluetooth drivers
often under-report latency — trim such devices earlier (the app offers
−150 ms as a starting point); mic calibration (milestone 5) will measure it.

**Extra outputs.** Either role can drive further outputs of its own
computer — a Bluetooth speaker alongside the built-in output, say — each
playing in sync as a device of its own, with volume, channel routing,
manual trim and calibration like any other; add them under *Also play on*
in the live rail. On the sending computer each extra output runs as a
receiver of its own, looped back to the sender's session over localhost,
so the sender schedules and calibrates it exactly like a remote device.

**Simulation** mode keeps the
ground-truth spectrogram view.

## iOS receiver

iPhone and iPad build as a **receive-only** app: iOS does not let apps capture
other apps' audio, so they can't send. The iOS target adds:

* an `AVAudioSession` with the `playback` category (plays with the screen
  locked, ignores the silent switch) plus the `audio` background mode;
* Bonjour discovery through Apple's `DNSService*` API (raw multicast sockets
  need a special entitlement that Apple grants case-by-case; the system
  Bonjour service only needs `NSBonjourServices` + `NSLocalNetworkUsageDescription`);
* the `AVFAudio` + `AudioToolbox` frameworks, which cpal needs and Tauri's
  generated project does not link by default.

Build for the simulator with `scripts/ios-build.sh`, or manually:

```sh
cd app
npx tauri ios init --ci      # once; then fix the Podfile's macOS target
npm run build
rm -rf src-tauri/gen/apple/assets && mkdir -p src-tauri/gen/apple/assets && cp -R dist/. src-tauri/gen/apple/assets/
npx tauri ios build --debug --target aarch64-sim
```

A real device needs a signing team in Xcode (milestone 6).

## Virtual output device (macOS)

`hal/` contains an AudioServerPlugIn that registers a "Crossfeed" output
device and streams its captured audio to the engine over a localhost socket
(`crossfeed send --source hal`, or "Crossfeed device" in the app). It compiles
and builds a `.driver` bundle but has not been loaded into `coreaudiod` yet —
see `hal/README.md`.

## Roadmap note

Milestone 5 (mic calibration) and 6 (signing / auto-update) are in: the app's
**Calibration** screen measures each device's real acoustic delay and sets
offsets; the updater plugin and signing config are wired but inactive until
your certificates are added — see `docs/signing.md`.

During calibration every device's **OS volume** (the system sound slider,
not just Crossfeed's gain) is raised to 100 % and unmuted, then restored
afterwards (a receiver restores it on its own after 90 s if the sender
disappears). Clicks are detected relative to the recording's noise floor, so
a quiet speaker across the room is found as reliably as the laptop's own.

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
2. ~~Capture (macOS process tap, Windows WASAPI loopback), playback, UDP transport, mDNS discovery~~ ✔
3. ~~Desktop app wired to real sessions, pairing + encryption~~ ✔
4. ~~iOS receiver (simulator)~~ ✔
5. ~~Mic calibration~~ ✔ (needs a real microphone to verify end-to-end)
6. ~~Hardening / signing / auto-update scaffolding~~ ✔ (certificates still required)
7. ~~macOS virtual output device~~ partial — driver compiles and streams; load test on a real Mac remains
4. iOS receiver (background audio, local-network permission)
5. Microphone auto-calibration
6. Hardening, signing, installers, CI on Windows
