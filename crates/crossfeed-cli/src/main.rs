//! `crossfeed` developer CLI.
//!
//! ```text
//! crossfeed sim [--seed N] [--duration S] [--delay MS] [--loss P] [--jitter MS]
//! ```

mod probe;

use crossfeed_core::sim::{run, SimConfig};

fn usage() -> ! {
    eprintln!(
        "usage: crossfeed sim [--seed N] [--duration SECONDS] [--delay MS] [--loss FRACTION] [--jitter MS]\n\n\
         Simulates one sender and two receivers (wired 48 kHz, Wi-Fi 44.1 kHz) with drifting\n\
         clocks and reports the true playback error measured against the ideal schedule."
    );
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("sim") => {}
        Some("probe") => {
            let dev = args.next();
            if let Err(e) = probe::run(dev.as_deref(), 5.0) {
                eprintln!("probe failed: {e}");
                std::process::exit(1);
            }
            return;
        }
        _ => usage(),
    }
    let mut cfg = SimConfig::two_room_default();
    while let Some(flag) = args.next() {
        let value = args.next().unwrap_or_else(|| usage());
        let num = || value.parse::<f64>().unwrap_or_else(|_| usage());
        match flag.as_str() {
            "--seed" => cfg.seed = num() as u64,
            "--duration" => cfg.duration_s = num(),
            "--delay" => cfg.target_delay_ms = num(),
            "--loss" => cfg.receivers[1].net.loss = num(),
            "--jitter" => cfg.receivers[1].net.jitter_ms = num(),
            _ => usage(),
        }
    }
    cfg.warmup_s = cfg.warmup_s.min(cfg.duration_s / 2.0);
    let started = std::time::Instant::now();
    let report = run(&cfg);
    print!("{report}");
    eprintln!("simulated {:.0} s in {:.2} s", cfg.duration_s, started.elapsed().as_secs_f64());
}
