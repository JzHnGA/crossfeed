//! `crossfeed probe` — check that the output device's timestamps are on
//! the same clock as `now_ns()` and steady enough to schedule against.

use crossfeed_audio::{now_ns, open_output, Route};
use crossfeed_core::fit::fit;

pub fn run(device: Option<&str>, seconds: f64) -> Result<(), crossfeed_audio::Error> {
    let dev = open_output(device)?;
    let rate = dev.sample_rate();
    println!("output: {} · {} Hz · {} ch", dev.name(), rate, dev.channels());
    let (mut tx, mut rx) = rtrb::RingBuffer::<(i64, i64, usize)>::new(1 << 16);
    let out = dev.start(Route::Stereo, move |buf, t| {
        buf.fill(0.0);
        let _ = tx.push((t, now_ns(), buf.len() / 2));
    })?;
    std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    drop(out);

    let mut pts = Vec::new();
    let mut leads: Vec<f64> = Vec::new();
    let mut frames = 0i64;
    while let Ok((t, now, n)) = rx.pop() {
        pts.push((frames, t as f64));
        leads.push((t - now) as f64 / 1e6);
        frames += n as i64;
    }
    if pts.len() < 20 {
        return Err("too few callbacks".into());
    }
    let skip = pts.len() / 10; // ignore start-up
    let pts = &pts[skip..];
    let mut leads = leads.split_off(skip);
    let line = fit(pts, 0, 1e9 / rate as f64).unwrap();
    let res: Vec<f64> = pts.iter().map(|&(x, y)| y - line.eval_i(x)).collect();
    let rms = (res.iter().map(|r| r * r).sum::<f64>() / res.len() as f64).sqrt();
    let max = res.iter().fold(0.0f64, |m, r| m.max(r.abs()));
    let ppm = (line.slope / (1e9 / rate as f64) - 1.0) * 1e6;
    leads.sort_by(f64::total_cmp);
    let rms_ok = rms < 500e3;
    let periods: Vec<i64> = pts.windows(2).map(|w| w[1].0 - w[0].0).collect();
    println!("callbacks        {} (period {}–{} frames)", pts.len(), periods.iter().min().unwrap(), periods.iter().max().unwrap());
    println!("lead over now()  {:.2} ms median ({:.2}–{:.2})", leads[leads.len() / 2], leads[0], leads[leads.len() - 1]);
    println!("timestamp jitter {:.1} µs rms, {:.1} µs max (vs. linear fit)", rms / 1e3, max / 1e3);
    println!("device rate      {:+.1} ppm vs nominal (relative to this machine's clock)", ppm);
    let ok = leads[0] > 0.0 && leads[leads.len() - 1] < 500.0 && max < 2e6 && rms_ok;
    println!("verdict          {}", if ok { "OK — timestamps share now_ns()'s timeline" } else { "SUSPECT — see numbers above" });
    Ok(())
}
