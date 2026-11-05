//! `crossfeed measure` — real end-to-end sync measurement on one Mac.
//!
//! * An in-process sender streams the test tone over UDP (loopback).
//! * Two `crossfeed receive` child processes play it on the same output
//!   device, one routed to the left channel and one to the right.
//! * A Core Audio tap of just those two processes records what they really
//!   handed to the device (and mutes them, so the test is silent).
//! * Every 50 ms window is fitted against the ideal schedule, giving each
//!   receiver's true playback error and the left–right difference: the
//!   inter-device sync error, measured outside the engine.

use crate::{Args, R};

#[cfg(not(target_os = "macos"))]
pub fn run(_: &Args) -> R {
    Err("measure currently needs macOS (Core Audio process taps)".into())
}

#[cfg(target_os = "macos")]
pub fn run(a: &Args) -> R {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use crossfeed_audio::mac_tap::{process_object, ProcessTap};
    use crossfeed_audio::{capture_channel, ToneSource};
    use crossfeed_core::sim::estimate_shift;
    use crossfeed_net::{start_sender, SenderOptions};

    let seconds = a.num("seconds", 20.0);
    let delay_ms = a.num("delay", 200.0);
    let offset_right = a.num("offset-right", 0.0);
    let warmup = 6.0f64;

    let (tx, rx) = capture_channel(48_000, 2);
    let tone = ToneSource::start(48_000, tx);
    let sender = start_sender(
        SenderOptions {
            name: "measure".into(),
            port: 0,
            target_delay_ns: (delay_ms * 1e6) as i64,
            local_output: None,
            local_offset_ns: 0,
            local_gain: 1.0,
            local_volume: 1.0,
            advertise: false,
            code: None,
        },
        rx,
    )?;
    let addr = format!("127.0.0.1:{}", sender.port);
    let exe = std::env::current_exe()?;
    let spawn = |route: &str, offset: f64| {
        Command::new(&exe)
            .args(["receive", "--sender", &addr, "--route", route, "--no-advertise", "--name", &format!("measure-{route}")])
            .args(["--offset", &offset.to_string(), "--seconds", &(seconds + 4.0).to_string(), "--code", &sender.code])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
    };
    let mut left = spawn("left", 0.0)?;
    let mut right = spawn("right", offset_right)?;
    let pids = [left.id(), right.id()];

    // Tap the children as soon as they open their output (they stay silent
    // for ~2 s while their clocks converge, so nothing is audible).
    let t0 = Instant::now();
    while !pids.iter().all(|&p| process_object(p).is_some()) {
        if t0.elapsed() > Duration::from_secs(8) {
            let _ = (left.kill(), right.kill());
            return Err("receivers did not open their output".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let (tap, mut cap) = ProcessTap::start_for_pids(&pids)?;
    let rate = cap.sample_rate as f64;
    println!("measuring {seconds:.0} s · tap {:.0} Hz · delay {delay_ms} ms · right offset {offset_right:+} ms (silent: receivers are muted by the tap)", rate);

    let mut t = Vec::<f64>::new();
    let mut l = Vec::<f64>::new();
    let mut r = Vec::<f64>::new();
    let mut block = Vec::new();
    let start = Instant::now();
    while start.elapsed().as_secs_f64() < seconds {
        match cap.pop(&mut block) {
            Some(info) => {
                for (k, f) in block.chunks_exact(cap.channels).enumerate() {
                    t.push(info.capture_ns as f64 + k as f64 * 1e9 / rate);
                    l.push(f[0] as f64);
                    r.push(f[1] as f64);
                }
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    drop(tap);
    let _ = (left.wait(), right.wait());
    drop(sender);

    // Stream time the tone *should* be at, for each tap sample.
    let u: Vec<f64> = t.iter().map(|&ti| (ti - tone.start_ns as f64 - delay_ms * 1e6) / 1e9).collect();
    let n = (rate * 0.05) as usize;
    let skip = (rate * warmup) as usize;
    // The tap sees audio when it is mixed, a device latency before it
    // reaches the DAC, so first find each channel's coarse offset (±80 ms).
    let coarse = |y: &[f64]| -> Option<f64> {
        let (us, ys) = (&u[skip..skip + n], &y[skip..skip + n]);
        let rms = (ys.iter().map(|v| v * v).sum::<f64>() / n as f64).sqrt();
        if rms < 1e-3 {
            return None;
        }
        let mut best = (f64::MAX, 0.0);
        let mut d = -80e-3;
        while d <= 80e-3 {
            let c: f64 = us.iter().zip(ys).step_by(3).map(|(&t, &v)| (v - crossfeed_core::sim::signal(t + d)).powi(2)).sum();
            if c < best.0 {
                best = (c, d);
            }
            d += 10e-6;
        }
        Some(best.1)
    };
    if u.len() < skip + n {
        return Err("capture too short".into());
    }
    let (gl, gr) = (coarse(&l), coarse(&r));
    let (Some(mut gl), Some(mut gr)) = (gl, gr) else {
        return Err(format!("a channel was silent ({} samples) — is audio-capture permission granted?", t.len()).into());
    };
    let (mut el, mut er, mut diff) = (Vec::new(), Vec::new(), Vec::new());
    let mut i = skip;
    while i + n <= u.len() {
        let dl = estimate_shift(&u[i..i + n], &l[i..i + n], Some(gl));
        let dr = estimate_shift(&u[i..i + n], &r[i..i + n], Some(gr));
        gl = dl.unwrap_or(gl);
        gr = dr.unwrap_or(gr);
        if let (Some(dl), Some(dr)) = (dl, dr) {
            el.push(dl * 1e6);
            er.push(dr * 1e6);
            diff.push((dl - dr) * 1e6);
        }
        i += n;
    }
    if diff.is_empty() {
        return Err(format!("no usable windows ({} samples captured) — is audio-capture permission granted?", t.len()).into());
    }
    let stats = |v: &[f64]| {
        let m = v.iter().sum::<f64>() / v.len() as f64;
        let sd = (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64).sqrt();
        let mx = v.iter().fold(0.0f64, |a, x| a.max((x - m).abs()));
        (m, sd, mx)
    };
    let (ml, sl, xl) = stats(&el);
    let (mr, sr, xr) = stats(&er);
    let (md, sd, xd) = stats(&diff);
    println!("windows          {} × 50 ms (after {warmup:.0} s warm-up)", diff.len());
    println!("left  vs ideal   mean {ml:>+9.1} µs   sd {sl:>6.1} µs   max dev {xl:>6.1} µs");
    println!("right vs ideal   mean {mr:>+9.1} µs   sd {sr:>6.1} µs   max dev {xr:>6.1} µs");
    println!("left − right     mean {md:>+9.1} µs   sd {sd:>6.1} µs   max dev {xd:>6.1} µs   ← inter-device sync");
    println!("(\"vs ideal\" means include the device's fixed output latency between the tap point and the DAC.)");
    let worst = md.abs() + xd;
    let expected = offset_right * 1000.0;
    let verdict = (md - expected).abs() + xd < 100.0;
    println!(
        "verdict          {} (|mean − expected {expected:+.0} µs| + max dev = {:.1} µs, limit 100 µs; worst |L−R| {worst:.1} µs)",
        if verdict { "PASS" } else { "FAIL" },
        (md - expected).abs() + xd
    );
    Ok(())
}
