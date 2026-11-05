//! Replay a recorded clock exchange trace through [`ClockSync`] to measure
//! startup convergence and steady-state jitter — no network needed.
//!
//! Input: a file of lines `t1 t2 t3 t4` (nanoseconds), as written by
//! `crossfeed receive --record-clock FILE`.

use std::io::BufRead;

use crossfeed_core::{ClockSample, ClockSync};

fn main() {
    let path = std::env::args().nth(1).expect("usage: replay-clock <file>");
    let f = std::fs::File::open(&path).expect("open file");
    let mut clock = ClockSync::new();

    let mut first: Option<i64> = None;
    let mut ready_at = None;
    let mut last_print = -250_000_000i64;
    // (time_s, drift_ppm) after lock, to compute steady-state spread.
    let mut settled: Vec<(f64, f64)> = Vec::new();

    for line in std::io::BufReader::new(f).lines() {
        let line = line.expect("read");
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let (Some(t1), Some(t2), Some(t3), Some(t4)) = (it.next(), it.next(), it.next(), it.next()) else { continue };
        let p = |s: &str| s.parse::<i64>().ok();
        let (Some(t1), Some(t2), Some(t3), Some(t4)) = (p(t1), p(t2), p(t3), p(t4)) else { continue };
        let t0 = *first.get_or_insert(t4);
        let since = t4 - t0;
        clock.add(ClockSample { t1, t2, t3, t4 });
        let st = clock.stats();
        if st.ready && ready_at.is_none() {
            ready_at = Some(since as f64 / 1e9);
        }
        if st.ready && since - last_print >= 250_000_000 {
            last_print = since;
            println!("{:.3}  drift {:>+8.2} ppm  offset {:>+10.2} ms", since as f64 / 1e9, st.drift_ppm, st.offset_ns / 1e6);
            if since >= 5_000_000_000 {
                settled.push((since as f64 / 1e9, st.drift_ppm));
            }
        }
    }

    let st = clock.stats();
    println!("\n# samples={}  rtt_min={:.2} ms  jitter={:.0} µs  final_drift={:+.2} ppm", st.samples, st.rtt_min_ns as f64 / 1e6, st.jitter_ns / 1e3, st.drift_ppm);
    match ready_at {
        Some(t) => println!("# first locked at {t:.2} s"),
        None => println!("# never locked"),
    }
    if settled.len() >= 2 {
        let final_drift = settled.last().unwrap().1;
        // Largest |drift − final| seen after 5 s (the "settle" quality).
        let max_dev = settled.iter().map(|&(_, d)| (d - final_drift).abs()).fold(0.0f64, f64::max);
        println!("# after 5 s: max drift deviation {max_dev:.1} ppm over {} samples", settled.len());
    }
}
