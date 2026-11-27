//! `crossfeed` command-line tool.

mod live;
mod measure;
mod probe;
mod synctest;

pub type R = Result<(), crossfeed_audio::Error>;

use std::collections::HashMap;

use crossfeed_core::sim::{run, SimConfig};

const USAGE: &str = "\
crossfeed <command> [options]

  devices  [--wait S]                       list Crossfeed devices on the network
  send     [--source tone|system|hal] [--delay MS (200)] [--port N] [--no-local]
           [--output NAME] [--local-offset MS] [--name NAME] [--code 6DIGITS]
           [--sync-test S [--mic NAME] [--sync-log FILE]] [--watermark]
                                            capture and stream; plays locally in sync.
                                            --sync-test: every S s, mute the music and
                                            measure each device with the microphone;
                                            prints inter-device spread and drift at exit
                                            --watermark: experimental, mark each device's
                                            stream with its own inaudible watermark
  receive  [--code 6DIGITS] [--sender NAME|IP:PORT] [--output NAME] [--offset MS]
           [--route stereo|left|right] [--channel stereo|left|right|mono]
           [--name NAME] [--no-recovery] [--record-clock FILE]
           [--test-outage-ms MS --test-outage-every S]   simulate Wi-Fi outages
                                            play a sender's stream in sync
  outputs                                   list output devices
  doctor                                    check this machine can send (VB-Cable on Windows)
  measure  [--seconds S] [--offset-right MS]  silent end-to-end sync test on this Mac
  probe    [--output NAME]                  check output timestamp quality
  sim      [--seed N] [--duration S] [--delay MS] [--loss P] [--jitter MS]
           [--burst-rate HZ] [--burst-ms MS] [--recovery]
                                            run the sync simulator

Common: --volume 0-100, --seconds N (stop after N s), --mute (run silently, for tests)

Receivers pair with the 6-digit code `send` prints; all traffic after that
is encrypted (SPAKE2 + ChaCha20-Poly1305).";

pub struct Args {
    flags: HashMap<String, Option<String>>,
}

impl Args {
    fn parse(it: impl Iterator<Item = String>) -> Self {
        let mut flags = HashMap::new();
        let v: Vec<String> = it.collect();
        let mut i = 0;
        while i < v.len() {
            let Some(k) = v[i].strip_prefix("--") else { die(&format!("unexpected argument {}", v[i])) };
            let val = v.get(i + 1).filter(|x| !x.starts_with("--")).cloned();
            i += if val.is_some() { 2 } else { 1 };
            flags.insert(k.to_string(), val);
        }
        Self { flags }
    }
    pub fn has(&self, k: &str) -> bool {
        self.flags.contains_key(k)
    }
    pub fn str(&self, k: &str) -> Option<String> {
        self.flags.get(k).cloned().flatten()
    }
    pub fn num(&self, k: &str, default: f64) -> f64 {
        self.str(k).map(|v| v.parse().unwrap_or_else(|_| die(&format!("--{k} needs a number")))).unwrap_or(default)
    }
}

pub fn die(msg: &str) -> ! {
    eprintln!("error: {msg}\n\n{USAGE}");
    std::process::exit(2);
}

fn main() {
    let mut argv = std::env::args().skip(1);
    let cmd = argv.next().unwrap_or_default();
    let args = Args::parse(argv);
    let result = match cmd.as_str() {
        "devices" => live::devices(&args),
        "send" => live::send(&args),
        "receive" => live::receive(&args),
        "outputs" => live::outputs(),
        "doctor" => live::doctor(),
        "measure" => measure::run(&args),
        "probe" => probe::run(args.str("output").or_else(crossfeed_audio::system::suggested_local_output).as_deref(), 5.0),
        "sim" => {
            sim(&args);
            Ok(())
        }
        "" | "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        other => die(&format!("unknown command {other}")),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn sim(a: &Args) {
    let mut cfg = SimConfig::two_room_default();
    cfg.seed = a.num("seed", 1.0) as u64;
    cfg.duration_s = a.num("duration", cfg.duration_s);
    cfg.target_delay_ms = a.num("delay", cfg.target_delay_ms);
    cfg.receivers[1].net.loss = a.num("loss", 0.0);
    cfg.receivers[1].net.jitter_ms = a.num("jitter", cfg.receivers[1].net.jitter_ms);
    cfg.receivers[1].net.burst_rate_hz = a.num("burst-rate", 0.0);
    cfg.receivers[1].net.burst_mean_ms = a.num("burst-ms", 40.0);
    cfg.recovery = a.has("recovery");
    cfg.warmup_s = cfg.warmup_s.min(cfg.duration_s / 2.0);
    let started = std::time::Instant::now();
    let report = run(&cfg);
    print!("{report}");
    for d in &report.devices {
        if d.loss.missing > 0 {
            println!("{}: {} packets lost, {} recovered, {} abandoned", d.name, d.loss.missing, d.loss.recovered, d.loss.abandoned);
        }
    }
    eprintln!("simulated {:.0} s in {:.2} s", cfg.duration_s, started.elapsed().as_secs_f64());
}
