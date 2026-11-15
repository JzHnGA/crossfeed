//! End-to-end over the loopback interface: pairing, encryption, remote
//! offset, reports. Skipped where no audio output exists (headless CI).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crossfeed_audio::{capture_channel, open_output, Route, ToneSource};
use crossfeed_net::{start_receiver, start_sender, ReceiverOptions, SenderOptions};

fn receiver(port: u16, code: &str) -> Result<crossfeed_net::ReceiverHandle, crossfeed_net::Error> {
    receiver_named(port, code, "test-rx")
}

fn receiver_named(port: u16, code: &str, name: &str) -> Result<crossfeed_net::ReceiverHandle, crossfeed_net::Error> {
    start_receiver(ReceiverOptions {
        name: name.into(),
        sender: SocketAddr::from(([127, 0, 0, 1], port)),
        output: None,
        strict_output: false,
        route: Route::Stereo,
        user_offset_ns: 0,
        advertise: false,
        gain: 0.0,
        test_outage: None,
        recovery: true,
        code: code.into(),
        volume: 1.0,
        record_clock: None,
    })
}

#[test]
fn pair_stream_and_control_over_loopback() {
    if open_output(None).is_err() {
        eprintln!("no audio output device; skipping");
        return;
    }
    let (tx, rx) = capture_channel(48_000, 2);
    let _tone = ToneSource::start(48_000, tx);
    let sender = start_sender(
        SenderOptions {
            name: "test-tx".into(),
            port: 0,
            target_delay_ns: 200_000_000,
            local_output: None,
            local_offset_ns: 0,
            local_gain: 0.0,
            local_volume: 1.0,
            advertise: false,
            code: Some("246810".into()),
        },
        rx,
    )
    .unwrap();

    let err = receiver(sender.port, "246811").err().expect("wrong code must fail");
    assert!(err.to_string().contains("wrong pairing code"), "{err}");
    assert!(receiver(sender.port, "12345").is_err(), "5-digit code must be refused");

    let rx = receiver(sender.port, "246 810").unwrap();
    let t = Instant::now();
    let peer = loop {
        if let Some(p) = sender.peers().into_iter().find(|p| p.report.is_some()) {
            break p;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "no report from receiver");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(peer.name, "test-rx");
    assert_eq!(sender.peers().len(), 1, "the wrong-code attempt must not count as a receiver");

    sender.set_peer_offset_ns(peer.addr, -4_200_000).unwrap();
    let t = Instant::now();
    while rx.user_offset_ns() != -4_200_000 {
        assert!(t.elapsed() < Duration::from_secs(2), "remote offset not applied");
        std::thread::sleep(Duration::from_millis(20));
    }
    let t = Instant::now();
    loop {
        let r = sender.peers()[0].report.clone().unwrap();
        if (r.user_offset_ms + 4.2).abs() < 1e-3 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(2), "report does not show the new offset");
        std::thread::sleep(Duration::from_millis(50));
    }
    sender.set_peer_volume(peer.addr, 0.5, true).unwrap();
    let t = Instant::now();
    loop {
        let r = sender.peers()[0].report.clone().unwrap();
        if r.muted && (r.volume - 0.5).abs() < 1e-6 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(2), "remote volume not applied");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(rx.volume(), (0.5, true));
    sender.set_peer_volume(peer.addr, 1.0, false).unwrap();
    // The spectrum is measured on what the device really plays, so it needs
    // a running output; headless CI audio devices sometimes never call back.
    let t = Instant::now();
    loop {
        let r = sender.peers()[0].report.clone().unwrap();
        if r.spectrum.iter().any(|&b| b > 100) {
            break;
        }
        if t.elapsed() > Duration::from_secs(5) {
            assert_ne!(r.state, 3, "locked (playing) but no spectrum in reports: {:?}", r.spectrum);
            eprintln!("receiver never started playing (state {}); skipping spectrum check", r.state);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(sender.source_spectrum().iter().any(|&b| b > 100), "no source spectrum");
    sender.set_peer_channel(peer.addr, crossfeed_core::packet::Channel::Left).unwrap();
    let t = Instant::now();
    while sender.peers()[0].report.clone().unwrap().channel != crossfeed_core::packet::Channel::Left {
        assert!(t.elapsed() < Duration::from_secs(2), "remote channel not applied");
        std::thread::sleep(Duration::from_millis(30));
    }
    // Auto shared delay: a slow device (here: a −400 ms trim, as a
    // Bluetooth speaker would need) raises it; removing the trim lowers it.
    // Settle first so the baseline covers the device's own reported latency
    // (e.g. a connected pair of AirPods), then compare relative to it.
    let t = Instant::now();
    loop {
        let before = sender.target_delay_ns();
        sender.maintain();
        if (sender.target_delay_ns() - before).abs() < 10_000_000 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(3), "delay never settled");
        std::thread::sleep(Duration::from_millis(50));
    }
    let baseline = sender.target_delay_ns();
    sender.set_peer_offset_ns(peer.addr, -400_000_000).unwrap();
    let t = Instant::now();
    while sender.target_delay_ns() < baseline + 250_000_000 {
        sender.maintain();
        assert!(t.elapsed() < Duration::from_secs(3), "auto delay not raised: {} → {} ms", baseline / 1_000_000, sender.target_delay_ns() / 1_000_000);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(sender.delay_reason().contains("test-rx"), "{}", sender.delay_reason());
    sender.set_peer_offset_ns(peer.addr, 0).unwrap();
    let t = Instant::now();
    while sender.target_delay_ns() > baseline + 60_000_000 {
        sender.maintain();
        assert!(t.elapsed() < Duration::from_secs(3), "auto delay not lowered: {} ms", sender.target_delay_ns() / 1_000_000);
        std::thread::sleep(Duration::from_millis(50));
    }
    let r = sender.peers()[0].report.clone().unwrap();
    assert!(!r.output.is_empty() && r.output_latency_ms > 0.0, "report lacks output info: {:?} {}", r.output, r.output_latency_ms);
    drop(rx);
    let t = Instant::now();
    while !sender.peers().is_empty() {
        assert!(t.elapsed() < Duration::from_secs(2), "Leave not processed");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Two live receiver sessions with the same name (an app restart that
/// re-paired from a new port before the old entry timed out, or a second
/// instance) must show up as ONE device — in the sender's peer list and in
/// the group digest relayed to every receiver.
#[test]
fn same_name_receivers_appear_once() {
    if open_output(None).is_err() {
        eprintln!("no audio output device; skipping");
        return;
    }
    let (tx, rx) = capture_channel(48_000, 2);
    let _tone = ToneSource::start(48_000, tx);
    let sender = start_sender(
        SenderOptions {
            name: "test-tx".into(),
            port: 0,
            target_delay_ns: 200_000_000,
            local_output: None,
            local_offset_ns: 0,
            local_gain: 0.0,
            local_volume: 1.0,
            advertise: false,
            code: Some("135790".into()),
        },
        rx,
    )
    .unwrap();

    let rx1 = receiver_named(sender.port, "135790", "test-rx").unwrap();
    let _rx2 = receiver_named(sender.port, "135790", "test-rx").unwrap();
    let t = Instant::now();
    loop {
        let peers = sender.peers();
        if peers.len() == 1 && peers[0].name == "test-rx" {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "two same-name receivers not deduped: {:?}",
            peers.iter().map(|p| p.name.clone()).collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let t = Instant::now();
    loop {
        let n = rx1.group().iter().filter(|d| d.name == "test-rx").count();
        if n == 1 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "group digest lists the device {n} times");
        std::thread::sleep(Duration::from_millis(50));
    }
}
