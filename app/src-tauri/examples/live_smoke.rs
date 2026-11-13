//! Drive the app's live service end to end on one machine (silent):
//! sender + receiver over loopback, remote offset, delay change, stop.
use std::time::Duration;

use crossfeed_app_lib::live::{LiveService, ReceiveRequest, SendRequest};

fn main() {
    let tx = LiveService::new();
    let rx = LiveService::new();
    tx.start_sender(SendRequest { source: "tone".into(), delay_ms: 200.0, local_offset_ms: 0.0, mute: true, local_volume: 1.0, code: None }).expect("sender");
    let st = tx.status();
    println!("sender: role={} code={:?} port={:?} source={:?}", st.role, st.code, st.port, st.source);
    let addr = format!("127.0.0.1:{}", st.port.unwrap());
    let bad = rx.start_receiver(ReceiveRequest { addr: addr.clone(), code: "000000".into(), sender_name: "smoke".into(), offset_ms: 0.0, mute: true, volume: 1.0 });
    println!("wrong code → {bad:?}");
    rx.start_receiver(ReceiveRequest { addr, code: st.code.unwrap(), sender_name: "smoke".into(), offset_ms: 0.0, mute: true, volume: 1.0 }).expect("receiver");
    std::thread::sleep(Duration::from_secs(14));
    let st = tx.status();
    let l = st.local.as_ref().expect("sender's own speakers");
    println!("  [sender local]  {:<24} {:<11} err {:>+7.1} µs  spectrum max {}", l.name, l.state, l.sync_error_us, l.spectrum.iter().max().unwrap());
    println!("  [source]        spectrum max {}", st.source_spectrum.as_ref().unwrap().iter().max().unwrap());
    assert!(st.devices.iter().all(|d| d.kind == "remote"), "sender must not list itself as a receiver");
    for d in &st.devices {
        println!("  [sender view] {:<36} {:<8} {:<11} err {:>+7.1} µs  max10s {:>6.1} µs  offset {:+.1} ms  series {}", d.name, d.kind, d.state, d.sync_error_us, d.max_error_us, d.offset_ms, d.series.len());
    }
    let remote = st.devices.iter().find(|d| d.kind == "remote").expect("paired receiver listed").id.clone();
    tx.set_offset(remote.clone(), -3.0).expect("remote offset");
    tx.set_volume(remote, 0.6, false).expect("remote volume");
    tx.set_volume("local".into(), 0.8, true).expect("local volume");
    tx.set_channel(st.devices[0].id.clone(), 2).expect("remote channel");
    let sp = tx.spectra();
    println!("  [spectra] source max {} · {} device frames", sp.source.unwrap().iter().max().unwrap(), sp.devices.len());
    tx.set_offset("local".into(), 1.5).expect("local offset");
    tx.set_delay(250.0).expect("delay");
    std::thread::sleep(Duration::from_secs(2));
    let r = rx.status();
    if let Ok(dir) = std::env::var("CF_DUMP") {
        std::fs::write(format!("{dir}/live_sender.json"), serde_json::to_string(&tx.status()).unwrap()).unwrap();
        std::fs::write(format!("{dir}/live_receiver.json"), serde_json::to_string(&r).unwrap()).unwrap();
    }
    let me = &r.devices[0];
    println!("  [receiver view] role={} sender={:?} state={} offset {:+.1} ms", r.role, r.sender_name, me.state, me.offset_ms);
    assert!((me.offset_ms + 3.0).abs() < 1e-6, "remote offset not applied");
    assert!((me.volume - 0.6).abs() < 1e-6 && !me.muted, "remote volume not applied");
    println!("  [receiver view] volume {:.2} spectrum max {}", me.volume, me.spectrum.iter().max().unwrap());
    let st = tx.status();
    assert_eq!(st.target_delay_ms, 250.0);
    let l = st.local.unwrap();
    assert!((l.offset_ms - 1.5).abs() < 1e-9);
    assert!(l.muted && (l.volume - 0.8).abs() < 1e-6);
    assert!(st.devices.iter().any(|d| (d.volume - 0.6).abs() < 1e-6), "sender sees receiver's new volume");
    rx.stop();
    tx.stop();
    println!("ok");
}
