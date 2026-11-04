//! Sender session: packetises captured audio, unicasts it to every
//! subscribed receiver, answers clock requests, and plays the same stream
//! on its own speakers through a local (identity-clock) receiver so the
//! sender is in sync with the group.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossfeed_audio::{now_ns, open_output, CaptureRx, Output, Route};
use crossfeed_core::packet::{AudioPacket, Codec, Message, Report};
use crossfeed_core::rt::{self, NetSide};
use crossfeed_core::{ReceiverConfig, ReceiverStats, Sender};

use crate::discovery::{Advert, Role};
use crate::{sock, Error};

const PEER_TIMEOUT: Duration = Duration::from_secs(3);

pub struct SenderOptions {
    pub name: String,
    pub port: u16,
    pub target_delay_ns: i64,
    /// Play on this machine's speakers too (`Some(None)` = default device).
    pub local_output: Option<Option<String>>,
    pub local_offset_ns: i64,
    pub local_gain: f32,
    pub advertise: bool,
}

#[derive(Clone, Debug)]
pub struct PeerStatus {
    pub name: String,
    pub addr: SocketAddr,
    pub report: Option<Report>,
    pub last_seen_ms: u64,
}

struct Peer {
    name: String,
    last_seen: Instant,
    report: Option<Report>,
}

/// Recently sent datagrams, for retransmission (~5 s at 5 ms packets).
const HISTORY: usize = 1024;

/// Ring of `(seq, datagram)` indexed by `seq % HISTORY`.
type History = Vec<Option<(u32, Vec<u8>)>>;

struct Shared {
    stop: AtomicBool,
    history: Mutex<History>,
    retransmits: std::sync::atomic::AtomicU64,
    peers: Mutex<HashMap<SocketAddr, Peer>>,
    target_delay_ns: AtomicI64,
}

pub struct SenderHandle {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    local: Option<(Arc<Mutex<NetSide>>, Output)>,
    _advert: Option<Advert>,
    pub session: u32,
    pub port: u16,
}

pub fn start_sender(opts: SenderOptions, mut capture: CaptureRx) -> Result<SenderHandle, Error> {
    let socket = sock::udp(SocketAddr::from((Ipv4Addr::UNSPECIFIED, opts.port)))
        .or_else(|_| sock::udp(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))))?;
    let port = socket.local_addr()?.port();
    let session = (now_ns() as u64 ^ (std::process::id() as u64) << 20).wrapping_mul(0x9E37_79B9_7F4A_7C15) as u32;
    let rate = capture.sample_rate;
    let channels = capture.channels as u8;
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        history: Mutex::new(vec![None; HISTORY]),
        retransmits: std::sync::atomic::AtomicU64::new(0),
        peers: Mutex::new(HashMap::new()),
        target_delay_ns: AtomicI64::new(opts.target_delay_ns),
    });

    // Local playback: same scheduler, identity clock.
    let local = match &opts.local_output {
        None => None,
        Some(dev) => {
            let device = open_output(dev.as_deref())?;
            let mut cfg = ReceiverConfig::new(rate, channels as usize, device.sample_rate());
            cfg.target_delay_ns = opts.target_delay_ns;
            cfg.user_offset_ns = opts.local_offset_ns;
            let (net, mut audio) = rt::split(cfg, true);
            let gain = opts.local_gain;
            let out = device.start(Route::Stereo, move |buf, t| {
                audio.render(buf, t);
                if gain != 1.0 {
                    buf.iter_mut().for_each(|x| *x *= gain);
                }
            })?;
            Some((Arc::new(Mutex::new(net)), out))
        }
    };

    let mut threads = Vec::new();

    // Control: clock replies, subscriptions, reports.
    {
        let socket = socket.try_clone()?;
        let shared = shared.clone();
        threads.push(std::thread::Builder::new().name("cf-send-ctl".into()).spawn(move || {
            let mut buf = [0u8; 2048];
            let mut out = Vec::with_capacity(64);
            while !shared.stop.load(Ordering::Relaxed) {
                let Ok((n, from)) = socket.recv_from(&mut buf) else {
                    prune(&shared);
                    continue;
                };
                let t2 = now_ns();
                match Message::decode(&buf[..n]) {
                    Ok(Message::ClockRequest { id, t1, .. }) => {
                        let t3 = now_ns();
                        Message::ClockResponse { session, id, t1, t2, t3 }.encode(&mut out);
                        let _ = socket.send_to(&out, from);
                    }
                    Ok(Message::Subscribe { name }) => {
                        let mut peers = shared.peers.lock().unwrap();
                        let fresh = !peers.contains_key(&from);
                        let p = peers.entry(from).or_insert(Peer { name: name.clone(), last_seen: Instant::now(), report: None });
                        p.last_seen = Instant::now();
                        p.name = name;
                        drop(peers);
                        Message::Welcome {
                            session,
                            sample_rate: rate,
                            channels,
                            target_delay_ns: shared.target_delay_ns.load(Ordering::Relaxed),
                        }
                        .encode(&mut out);
                        let _ = socket.send_to(&out, from);
                        if fresh {
                            eprintln!("+ receiver {from}");
                        }
                    }
                    Ok(Message::Nack { seqs, .. }) => {
                        let h = shared.history.lock().unwrap();
                        for s in seqs {
                            if let Some((seq, bytes)) = &h[s as usize % HISTORY] {
                                if *seq == s {
                                    let _ = socket.send_to(bytes, from);
                                    shared.retransmits.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    Ok(Message::Leave)
                        if shared.peers.lock().unwrap().remove(&from).is_some() => {
                            eprintln!("- receiver {from} (left)");
                        }
                    Ok(Message::Report { report, .. }) => {
                        if let Some(p) = shared.peers.lock().unwrap().get_mut(&from) {
                            p.report = Some(report);
                            p.last_seen = Instant::now();
                        }
                    }
                    _ => {}
                }
            }
        })?);
    }

    // Audio: capture → packets → every peer + local speakers.
    {
        let shared = shared.clone();
        let local_net = local.as_ref().map(|(n, _)| n.clone());
        threads.push(std::thread::Builder::new().name("cf-send-audio".into()).spawn(move || {
            let mut packer = Sender::new(session, rate, channels, Codec::PcmS16);
            let mut block = Vec::new();
            let mut packets: Vec<AudioPacket> = Vec::new();
            let mut wire = Vec::with_capacity(1500);
            let mut targets: Vec<SocketAddr> = Vec::new();
            while !shared.stop.load(Ordering::Relaxed) {
                let Some(info) = capture.pop(&mut block) else {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                };
                packets.clear();
                packer.push(&block, info.capture_ns, &mut packets);
                if packets.is_empty() {
                    continue;
                }
                targets.clear();
                targets.extend(shared.peers.lock().unwrap().keys().copied());
                for p in &packets {
                    Message::Audio(p.clone()).encode(&mut wire);
                    for t in &targets {
                        let _ = socket.send_to(&wire, t);
                    }
                    {
                        let mut h = shared.history.lock().unwrap();
                        let slot = &mut h[p.seq as usize % HISTORY];
                        match slot {
                            Some((seq, bytes)) => {
                                *seq = p.seq;
                                bytes.clear();
                                bytes.extend_from_slice(&wire);
                            }
                            None => *slot = Some((p.seq, wire.clone())),
                        }
                    }
                    if let Some(n) = &local_net {
                        n.lock().unwrap().on_audio(p);
                    }
                }
            }
        })?);
    }

    let advert = if opts.advertise { Some(Advert::register(&opts.name, Role::Sender, port)?) } else { None };
    Ok(SenderHandle { shared, threads, local, _advert: advert, session, port })
}

fn prune(shared: &Shared) {
    shared.peers.lock().unwrap().retain(|addr, p| {
        let keep = p.last_seen.elapsed() < PEER_TIMEOUT;
        if !keep {
            eprintln!("- receiver {addr} (timed out)");
        }
        keep
    });
}

impl SenderHandle {
    pub fn peers(&self) -> Vec<PeerStatus> {
        let mut v: Vec<PeerStatus> = self
            .shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(a, p)| PeerStatus { name: p.name.clone(), addr: *a, report: p.report, last_seen_ms: p.last_seen.elapsed().as_millis() as u64 })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// Packets resent in answer to NACKs.
    pub fn retransmits(&self) -> u64 {
        self.shared.retransmits.load(Ordering::Relaxed)
    }

    /// Device the sender's own in-sync copy plays on.
    pub fn local_output_name(&self) -> Option<&str> {
        self.local.as_ref().map(|(_, o)| o.name.as_str())
    }

    /// Stats of the sender's own speakers.
    pub fn local_stats(&self) -> Option<ReceiverStats> {
        self.local.as_ref().map(|(n, _)| n.lock().unwrap().stats())
    }

    pub fn set_local_offset_ns(&self, ns: i64) {
        if let Some((n, _)) = &self.local {
            n.lock().unwrap().set_user_offset_ns(ns);
        }
    }
}

impl Drop for SenderHandle {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
