//! Generate a synthetic Wi-Fi clock-exchange trace and replay it through
//! [`ClockSync`], reporting startup convergence and steady-state spread.
//! Used to tune the filter without a live network.

use crossfeed_core::rng::Rng;
use crossfeed_core::{ClockSample, ClockSync};

fn main() {
    let ppm = 47.0;
    let offset_s = 3_600.0;
    let seconds = 20.0;
    let interval_ms = 25.0;

    let out = std::env::args().nth(1);

    let remote = |l: f64| l * (1.0 + ppm * 1e-6) + offset_s * 1e9;
    let mut rng = Rng::new(7);
    let mut clock = ClockSync::new();
    let mut local = 10_000_000_000.0f64;
    let mut samples = Vec::new();
    let n = (seconds * 1000.0 / interval_ms) as usize;
    let mut first = None;
    let mut ready_at = None;
    let mut last_print = -250_000_000i64;
    let mut settled: Vec<(f64, f64)> = Vec::new();

    for _ in 0..n {
        // Wi-Fi-like: exp queueing each way plus occasional spikes.
        let d1 = 1.0e6 + rng.exp(2.0e6) + if rng.chance(0.01) { rng.uniform() * 40e6 } else { 0.0 };
        let d2 = 1.0e6 + rng.exp(2.0e6) + if rng.chance(0.01) { rng.uniform() * 40e6 } else { 0.0 };
        let t1 = local;
        let t2 = remote(t1 + d1);
        let t3 = t2 + 20_000.0;
        let t4 = t1 + d1 + 20_000.0 / (1.0 + ppm * 1e-6) + d2;
        let t0 = *first.get_or_insert(t4 as i64);
        let since = t4 as i64 - t0;
        clock.add(ClockSample { t1: t1 as i64, t2: t2 as i64, t3: t3 as i64, t4: t4 as i64 });
        samples.push((t1, t2, t3, t4));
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
        local += interval_ms * 1e6;
    }

    let st = clock.stats();
    println!("\n# true drift {ppm:+} ppm");
    println!("# samples={}  first locked at {:?} s  final_drift={:+.2} ppm", st.samples, ready_at, st.drift_ppm);
    if settled.len() >= 2 {
        let final_drift = settled.last().unwrap().1;
        let max_dev = settled.iter().map(|&(_, d)| (d - final_drift).abs()).fold(0.0f64, f64::max);
        println!("# after 5 s: max drift deviation {max_dev:.1} ppm over {} samples", settled.len());
    }

    if let Some(path) = out {
        let mut f = std::fs::File::create(&path).unwrap();
        use std::io::Write;
        writeln!(f, "# t1 t2 t3 t4 (ns), true drift {ppm} ppm").unwrap();
        for (t1, t2, t3, t4) in samples {
            writeln!(f, "{t1} {t2} {t3} {t4}").unwrap();
        }
        println!("# wrote {path}");
    }
}
