//! Live commands: devices, outputs, send, receive.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossfeed_audio::{capture_channel, Capture, Route, ToneSource};
use crossfeed_core::{ReceiverStats, SyncState};
use crossfeed_net::{browse, device_name, start_receiver, start_sender, ReceiverOptions, Role, SenderOptions, DEFAULT_PORT};

use crossfeed_net::sender::CalibrationDevice;

use crate::{die, Args};

type R = Result<(), crossfeed_audio::Error>;

fn running() -> Arc<AtomicBool> {
    let run = Arc::new(AtomicBool::new(true));
    let r = run.clone();
    let _ = ctrlc::set_handler(move || r.store(false, Ordering::Relaxed));
    run
}

/// Run until Ctrl-C or `--seconds`, calling `tick` once a second.
fn run_loop(a: &Args, mut tick: impl FnMut(f64)) {
    let run = running();
    let limit = a.str("seconds").map(|_| a.num("seconds", 0.0));
    let start = Instant::now();
    let mut next = 1.0;
    while run.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
        let t = start.elapsed().as_secs_f64();
        if t >= next {
            tick(t);
            next += 1.0;
        }
        if limit.is_some_and(|l| t >= l) {
            break;
        }
    }
}

pub fn devices(a: &Args) -> R {
    let peers = browse(Duration::from_secs_f64(a.num("wait", 2.0)))?;
    if peers.is_empty() {
        println!("no Crossfeed devices found (is a sender running, and is local-network access allowed?)");
    }
    for p in peers {
        let role = if p.role == Role::Sender { "sender  " } else { "receiver" };
        println!("{role}  {:<28} {:<8} {}  v{}", p.name, p.os, p.addr, p.protocol);
    }
    Ok(())
}

pub fn doctor() -> R {
    let checks = crossfeed_audio::system::doctor();
    for c in &checks {
        println!("{}  {:<36} {}", if c.ok { "ok  " } else { "FAIL" }, c.label, c.detail);
    }
    match browse(Duration::from_secs(2)) {
        Ok(p) => println!("ok    {:<36} {} device(s) visible", "mDNS discovery", p.len()),
        Err(e) => println!("FAIL  {:<36} {e}", "mDNS discovery"),
    }
    if checks.iter().any(|c| !c.ok) {
        return Err("some checks failed (see above)".into());
    }
    Ok(())
}

pub fn outputs() -> R {
    for o in crossfeed_audio::list_outputs_detailed()? {
        println!("{} {:<10} {}", if o.is_default { "*" } else { " " }, o.transport.label(), o.name);
    }
    Ok(())
}

fn state_str(s: SyncState) -> &'static str {
    match s {
        SyncState::WaitingClock => "syncing clock",
        SyncState::WaitingStream => "waiting audio",
        SyncState::Buffering => "buffering",
        SyncState::Locked => "LOCKED",
        SyncState::Underrun => "dropouts",
    }
}

fn line(s: &ReceiverStats) -> String {
    format!(
        "{:<13} err {:>+8.1} µs  corr {:>+7.1} ppm  drift {:>+7.2} ppm  buf {:>4.0} ms  rtt {:>5.2} ms  late {} drop {} lost {} resync {}",
        state_str(s.state),
        s.sync_error_us,
        s.correction_ppm,
        s.clock.drift_ppm,
        s.buffer_ms,
        s.clock.rtt_min_ns as f64 / 1e6,
        s.late_packets,
        s.dropped_packets,
        s.missing_frames,
        s.resyncs
    )
}

/// One status line for the watermark: its level (or why it is silent),
/// whether the mic hears each device, and the last correction it made.
fn watermark_line(w: &crossfeed_net::WatermarkStatus) -> String {
    let mut s = match w.level_dbfs {
        Some(db) => format!("watermark {db:.0} dBFS"),
        None => "watermark gated (quiet music)".to_string(),
    };
    if let Some(e) = &w.error {
        s += &format!(" · {e}");
    } else if w.listening {
        s += " · mic listening";
    }
    for d in &w.devices {
        s += &format!(" · {}", d.name);
        match (d.heard, d.residual_ms) {
            (true, Some(r)) => s += &format!(" heard {r:+.1} ms"),
            _ => s += " not heard",
        }
        if let (Some(f), Some(ago)) = (d.last_fix_ms, d.last_fix_ago_s) {
            s += &format!(" (corrected {f:+.2} ms {ago:.0} s ago)");
        }
    }
    s
}

pub fn send(a: &Args) -> R {
    let source = a.str("source").unwrap_or_else(|| "system".into());
    let name = a.str("name").unwrap_or_else(device_name);
    let (capture, rx): (Box<dyn Capture>, _) = match source.as_str() {
        "tone" => {
            let (tx, rx) = capture_channel(48_000, 2);
            (Box::new(ToneSource::start(48_000, tx)), rx)
        }
        "system" => crossfeed_audio::system::start_system_capture()?,
        #[cfg(target_os = "macos")]
        "hal" => crossfeed_audio::system::start_hal_capture()?,
        _ => die("--source must be tone, system or hal"),
    };
    let local = if a.has("no-local") {
        None
    } else {
        Some(a.str("output").or_else(crossfeed_audio::system::suggested_local_output))
    };
    let handle = start_sender(
        SenderOptions {
            name: name.clone(),
            port: a.num("port", DEFAULT_PORT as f64) as u16,
            target_delay_ns: (a.num("delay", 200.0) * 1e6) as i64,
            local_output: local,
            local_offset_ns: (a.num("local-offset", 0.0) * 1e6) as i64,
            local_gain: if a.has("mute") { 0.0 } else { 1.0 },
            local_volume: a.num("volume", 100.0) as f32 / 100.0,
            advertise: true,
            code: a.str("code").map(|c| crossfeed_net::secure::normalize_code(&c).unwrap_or_else(|| die("--code must be 6 digits"))),
        },
        rx,
    )?;
    println!("sending \"{name}\" on UDP {} · session {:08x} · {}", handle.port, handle.session, capture.description());
    let c = &handle.code;
    println!("pairing code: {} {}   (receivers: crossfeed receive --code {c})", &c[..3], &c[3..]);
    if let Some(o) = handle.local_output_name() {
        let (tr, lat) = handle.local_output_info().unwrap_or_default();
        println!("local playback on: {o} ({}, {lat:.0} ms reported)", tr.label());
    }
    if a.has("watermark") {
        handle.set_watermark(true);
        let shifts: Vec<String> = handle.peers().iter().map(|p| format!("{} {}", p.name, p.watermark_shift)).collect();
        println!("watermark on (experimental): local shift {}{}", handle.local_watermark_shift(), if shifts.is_empty() { String::new() } else { format!(", {}", shifts.join(", ")) });
    }
    let sync_every = a.str("sync-test").map(|_| a.num("sync-test", 15.0).max(5.0));
    let mic = a.str("mic");
    let mut sync_log = crate::synctest::Log::open(a.str("sync-log"))?;
    let mut rounds: Vec<crate::synctest::Round> = Vec::new();
    let mut next_round = 5.0;
    if let Some(s) = sync_every {
        println!("sync test: every {s:.0} s the music pauses briefly while the microphone measures each device");
    }
    run_loop(a, |t| {
        handle.maintain();
        capture.maintain();
        capture.set_presentation_latency_ns(handle.local_presentation_delay_ns());
        if sync_every.is_some_and(|_| t >= next_round) {
            next_round = t + sync_every.unwrap();
            let mut devices: Vec<CalibrationDevice> =
                handle.peers().into_iter().map(|p| CalibrationDevice { addr: Some(p.addr), name: p.name }).collect();
            if handle.local_output_name().is_some() {
                devices.insert(0, CalibrationDevice { addr: None, name: name.clone() });
            }
            if devices.len() >= 2 {
                match handle.verify_calibration(&devices, mic.as_deref()) {
                    Ok(out) => {
                        let round: crate::synctest::Round =
                            out.into_iter().map(|o| (o.name, Some(o.measured_delay_ms).filter(|d| d.is_finite()))).collect();
                        print!("[{t:>5.0}s] sync round:");
                        for (n, r) in &round {
                            match r {
                                Some(r) => print!("  {n} {r:+.2} ms"),
                                None => print!("  {n} not heard"),
                            }
                        }
                        println!();
                        sync_log.write(t, &round);
                        rounds.push(round);
                    }
                    Err(e) => println!("[{t:>5.0}s] sync round failed: {e}"),
                }
            }
        }
        let peers = handle.peers();
        print!("[{t:>5.0}s] {} receiver(s)  resent {}  delay {:.0} ms", peers.len(), handle.retransmits(), handle.target_delay_ns() as f64 / 1e6);
        let why = handle.delay_reason();
        if !why.is_empty() {
            print!(" (raised for {why})");
        }
        if let Some(s) = handle.local_stats() {
            print!("  local: {}", line(&s));
        }
        if let Some(p) = capture.take_peak() {
            let db = 20.0 * p.max(1e-6).log10();
            print!("  capture peak {db:>6.1} dBFS{}", if p == 0.0 { " (silent — nothing playing, or capture permission denied)" } else { "" });
        }
        if let Some(e) = capture.last_error() {
            print!("  CAPTURE ERROR: {e}");
        }
        println!();
        if handle.watermark_enabled() {
            println!("        {}", watermark_line(&handle.watermark_status()));
        }
        for p in peers {
            match p.report {
                Some(r) => println!(
                    "        {:<24} err {:>+8.1} µs  drift {:>+7.2} ppm  buf {:>4.0} ms  recovered {}  gaps {}  late {}  drop {}  lost {}  resync {}  out {} ({}, {:.0} ms)",
                    p.name, r.sync_error_us, r.drift_ppm, r.buffer_ms, r.recovered, r.abandoned, r.late_packets, r.dropped_packets, r.missing_frames, r.resyncs,
                    r.output, crossfeed_audio::Transport::from_u8(r.transport).label(), r.output_latency_ms
                ),
                None => println!("        {:<24} (no report yet)", p.name),
            }
        }
    });
    if sync_every.is_some() {
        print!("{}", crate::synctest::summarize(&rounds));
    }
    drop(handle);
    drop(capture);
    Ok(())
}

pub fn receive(a: &Args) -> R {
    let sender: SocketAddr = match a.str("sender") {
        Some(s) if s.parse::<SocketAddr>().is_ok() => s.parse().unwrap(),
        want => {
            let senders: Vec<_> = browse(Duration::from_secs(2))?.into_iter().filter(|p| p.role == Role::Sender).collect();
            let pick = match &want {
                Some(w) => senders.iter().find(|p| p.name.to_lowercase().contains(&w.to_lowercase())),
                None if senders.len() == 1 => senders.first(),
                None if senders.is_empty() => None,
                None => {
                    for s in &senders {
                        eprintln!("  {} {}", s.name, s.addr);
                    }
                    return Err("several senders found; pick one with --sender".into());
                }
            };
            pick.ok_or("no sender found (use --sender IP:PORT to skip discovery)")?.addr
        }
    };
    let route = match a.str("route").as_deref() {
        None | Some("stereo") => Route::Stereo,
        Some("left") => Route::LeftOnly,
        Some("right") => Route::RightOnly,
        _ => die("--route must be stereo, left or right"),
    };
    let code = match a.str("code") {
        Some(c) => c,
        None => {
            use std::io::Write;
            print!("pairing code shown by the sender: ");
            std::io::stdout().flush()?;
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            line
        }
    };
    let h = start_receiver(ReceiverOptions {
        code,
        record_clock: a.str("record-clock").map(std::path::PathBuf::from),
        volume: a.num("volume", 100.0) as f32 / 100.0,
        name: a.str("name").unwrap_or_else(device_name),
        sender,
        // An explicitly named output never falls back to the default
        // (e.g. a Bluetooth speaker that dropped would otherwise move to the
        // laptop speakers); it waits silently and reattaches instead.
        strict_output: a.str("output").is_some(),
        output: a.str("output").or_else(crossfeed_audio::system::suggested_local_output),
        route,
        user_offset_ns: (a.num("offset", 0.0) * 1e6) as i64,
        advertise: !a.has("no-advertise"),
        gain: if a.has("mute") { 0.0 } else { 1.0 },
        test_outage: a.str("test-outage-ms").map(|_| {
            (Duration::from_secs_f64(a.num("test-outage-every", 2.0)), Duration::from_secs_f64(a.num("test-outage-ms", 0.0) / 1e3))
        }),
        recovery: !a.has("no-recovery"),
    })?;
    if let Some(c) = a.str("channel") {
        use crossfeed_core::packet::Channel;
        h.set_channel(match c.as_str() {
            "left" => Channel::Left,
            "right" => Channel::Right,
            "mono" => Channel::Mono,
            "stereo" => Channel::Stereo,
            _ => die("--channel must be stereo, left, right or mono"),
        });
    }
    println!("receiving from {sender} · session {:08x} · output {} @ {} Hz", h.session, h.output_name(), h.output_rate());
    run_loop(a, |t| {
        h.maintain();
        let l = h.loss_stats();
        let out = h.output_error().map(|e| format!("  · no output: {e}")).unwrap_or_default();
        println!("[{t:>5.0}s] {}  recovered {} gaps {}{out}", line(&h.stats()), l.recovered, l.abandoned)
    });
    Ok(())
}
