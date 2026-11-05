//! Sender session: pairs receivers with a 6-digit code, packetises captured
//! audio, sends it (encrypted, per receiver) to every paired receiver,
//! answers clock requests, resends lost packets, and plays the same stream
//! on its own speakers through a local (identity-clock) receiver so the
//! sender is in sync with the group.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossfeed_audio::{now_ns, open_output, CaptureRx, Output, Route};
use crossfeed_core::packet::{is_sealed, AudioPacket, Codec, Message, Report, REJECT_RATE_LIMIT};
use crossfeed_core::rt::{self, NetSide};
use crossfeed_core::{ReceiverConfig, ReceiverStats, Sender};

use crate::discovery::{Advert, Role};
use crate::level::{level, Level};
use crossfeed_core::spectrum::{Analyzer, Bands};
use crate::secure::{answer_pairing, new_code, Opener, Sealer, MAX_PAIR_ATTEMPTS};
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
    /// Volume of this machine's own in-sync copy, 0–1 (gain = volume²).
    pub local_volume: f32,
    pub advertise: bool,
    /// Pairing code receivers must enter; `None` generates a random one.
    pub code: Option<String>,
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
    nonce: u64,
    sealer: Sealer,
    /// Cached PairResponse, resent if the request is repeated.
    response: Vec<u8>,
    /// Has sent an authenticated Subscribe (i.e. the code was right).
    subscribed: bool,
}

/// Recently sent audio (plaintext), for retransmission (~5 s at 5 ms packets).
const HISTORY: usize = 1024;

/// Ring of `(seq, encoded message)` indexed by `seq % HISTORY`.
type History = Vec<Option<(u32, Vec<u8>)>>;

struct Shared {
    stop: AtomicBool,
    history: Mutex<History>,
    retransmits: AtomicU64,
    peers: Mutex<HashMap<SocketAddr, Peer>>,
    target_delay_ns: AtomicI64,
    session: u32,
    rate: u32,
    channels: u8,
    /// Spectrum of the captured source.
    source: Mutex<Analyzer>,
}

pub struct SenderHandle {
    shared: Arc<Shared>,
    socket: UdpSocket,
    threads: Vec<JoinHandle<()>>,
    local: Option<(Arc<Mutex<NetSide>>, Output, Arc<Level>)>,
    _advert: Option<Advert>,
    pub session: u32,
    pub port: u16,
    pub code: String,
    pub name: String,
}

fn welcome(shared: &Shared, out: &mut Vec<u8>) {
    Message::Welcome {
        session: shared.session,
        sample_rate: shared.rate,
        channels: shared.channels,
        target_delay_ns: shared.target_delay_ns.load(Ordering::Relaxed),
    }
    .encode(out);
}

pub fn start_sender(opts: SenderOptions, mut capture: CaptureRx) -> Result<SenderHandle, Error> {
    let socket = sock::udp(SocketAddr::from((Ipv4Addr::UNSPECIFIED, opts.port)))
        .or_else(|_| sock::udp(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))))?;
    let port = socket.local_addr()?.port();
    let code = opts.code.clone().unwrap_or_else(new_code);
    let session = crate::secure::random_u64() as u32;
    let rate = capture.sample_rate;
    let channels = capture.channels as u8;
    let shared = Arc::new(Shared {
        stop: AtomicBool::new(false),
        history: Mutex::new(vec![None; HISTORY]),
        retransmits: AtomicU64::new(0),
        peers: Mutex::new(HashMap::new()),
        target_delay_ns: AtomicI64::new(opts.target_delay_ns),
        session,
        rate,
        channels,
        source: Mutex::new(Analyzer::new(rate)),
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
            let (lvl, mut writer) = level(device.sample_rate(), opts.local_volume, false, opts.local_gain);
            let out = device.start(Route::Stereo, move |buf, t| {
                audio.render(buf, t);
                writer.process(buf);
            })?;
            Some((Arc::new(Mutex::new(net)), out, lvl))
        }
    };

    let mut threads = Vec::new();

    // Control: pairing, clock replies, subscriptions, NACKs, reports.
    {
        let socket = socket.try_clone()?;
        let shared = shared.clone();
        let code = code.clone();
        threads.push(std::thread::Builder::new().name("cf-send-ctl".into()).spawn(move || {
            let mut buf = [0u8; 2048];
            let (mut plain, mut out, mut sealed) = (Vec::new(), Vec::with_capacity(128), Vec::with_capacity(1600));
            let mut openers: HashMap<SocketAddr, Opener> = HashMap::new();
            let mut attempts: HashMap<IpAddr, VecDeque<Instant>> = HashMap::new();
            while !shared.stop.load(Ordering::Relaxed) {
                let Ok((n, from)) = socket.recv_from(&mut buf) else {
                    prune(&shared, &mut openers);
                    continue;
                };
                let t2 = now_ns();
                let dgram = &buf[..n];

                if !is_sealed(dgram) {
                    // Only pairing travels in plaintext.
                    let Ok(Message::PairRequest { nonce, name, spake }) = Message::decode(dgram) else { continue };
                    let mut peers = shared.peers.lock().unwrap();
                    if let Some(p) = peers.get(&from).filter(|p| p.nonce == nonce) {
                        let _ = socket.send_to(&p.response, from);
                        continue;
                    }
                    let recent = attempts.entry(from.ip()).or_default();
                    recent.retain(|t| t.elapsed() < Duration::from_secs(60));
                    if recent.len() >= MAX_PAIR_ATTEMPTS {
                        Message::PairReject { nonce, reason: REJECT_RATE_LIMIT }.encode(&mut out);
                        let _ = socket.send_to(&out, from);
                        continue;
                    }
                    recent.push_back(Instant::now());
                    let Ok(reply) = answer_pairing(&code, nonce, &spake) else { continue };
                    Message::PairResponse { nonce, spake: reply.message, confirm: reply.confirm }.encode(&mut out);
                    let _ = socket.send_to(&out, from);
                    openers.insert(from, reply.opener);
                    peers.insert(
                        from,
                        Peer {
                            name,
                            last_seen: Instant::now(),
                            report: None,
                            nonce,
                            sealer: reply.sealer,
                            response: out.clone(),
                            subscribed: false,
                        },
                    );
                    continue;
                }

                let Some(opener) = openers.get_mut(&from) else { continue };
                if !opener.open(dgram, &mut plain) {
                    continue;
                }
                let Ok(msg) = Message::decode(&plain) else { continue };
                let mut peers = shared.peers.lock().unwrap();
                let Some(peer) = peers.get_mut(&from) else { continue };
                peer.last_seen = Instant::now();
                match msg {
                    Message::ClockRequest { id, t1, .. } => {
                        let t3 = now_ns();
                        Message::ClockResponse { session, id, t1, t2, t3 }.encode(&mut out);
                        peer.sealer.seal(&out, &mut sealed);
                        let _ = socket.send_to(&sealed, from);
                    }
                    Message::Subscribe { name } => {
                        if !peer.subscribed {
                            eprintln!("+ receiver {name} ({from})");
                        }
                        peer.subscribed = true;
                        peer.name = name;
                        welcome(&shared, &mut out);
                        peer.sealer.seal(&out, &mut sealed);
                        let _ = socket.send_to(&sealed, from);
                    }
                    Message::Nack { seqs, .. } => {
                        let h = shared.history.lock().unwrap();
                        for s in seqs {
                            if let Some((seq, bytes)) = &h[s as usize % HISTORY] {
                                if *seq == s {
                                    peer.sealer.seal(bytes, &mut sealed);
                                    let _ = socket.send_to(&sealed, from);
                                    shared.retransmits.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    Message::Report { report, .. } => peer.report = Some(report),
                    Message::Leave => {
                        eprintln!("- receiver {} ({from}) left", peer.name);
                        peers.remove(&from);
                        openers.remove(&from);
                    }
                    _ => {}
                }
            }
        })?);
    }

    // Audio: capture → packets → every paired receiver + local speakers.
    {
        let shared = shared.clone();
        let socket = socket.try_clone()?;
        let local_net = local.as_ref().map(|(n, _, _)| n.clone());
        threads.push(std::thread::Builder::new().name("cf-send-audio".into()).spawn(move || {
            let mut packer = Sender::new(session, rate, channels, Codec::PcmS16);
            let mut block = Vec::new();
            let mut packets: Vec<AudioPacket> = Vec::new();
            let (mut wire, mut sealed) = (Vec::with_capacity(1500), Vec::with_capacity(1600));
            while !shared.stop.load(Ordering::Relaxed) {
                let Some(info) = capture.pop(&mut block) else {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                };
                packets.clear();
                packer.push(&block, info.capture_ns, &mut packets);
                {
                    let mut a = shared.source.lock().unwrap();
                    if channels == 2 {
                        a.push_stereo(&block);
                    } else {
                        a.push(&block);
                    }
                }
                for p in &packets {
                    Message::Audio(p.clone()).encode(&mut wire);
                    for (addr, peer) in shared.peers.lock().unwrap().iter().filter(|(_, p)| p.subscribed) {
                        peer.sealer.seal(&wire, &mut sealed);
                        let _ = socket.send_to(&sealed, addr);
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
    Ok(SenderHandle { shared, socket, threads, local, _advert: advert, session, port, code, name: opts.name })
}

fn prune(shared: &Shared, openers: &mut HashMap<SocketAddr, Opener>) {
    shared.peers.lock().unwrap().retain(|addr, p| {
        let keep = p.last_seen.elapsed() < PEER_TIMEOUT;
        if !keep {
            if p.subscribed {
                eprintln!("- receiver {} ({addr}) timed out", p.name);
            }
            openers.remove(addr);
        }
        keep
    });
}

impl SenderHandle {
    /// Paired receivers (those that proved the code).
    pub fn peers(&self) -> Vec<PeerStatus> {
        let mut v: Vec<PeerStatus> = self
            .shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.subscribed)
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
        self.local.as_ref().map(|(_, o, _)| o.name.as_str())
    }

    /// Stats of the sender's own speakers.
    pub fn local_stats(&self) -> Option<ReceiverStats> {
        self.local.as_ref().map(|(n, _, _)| n.lock().unwrap().stats())
    }

    pub fn set_local_offset_ns(&self, ns: i64) {
        if let Some((n, _, _)) = &self.local {
            n.lock().unwrap().set_user_offset_ns(ns);
        }
    }

    /// Set a receiver's manual trim remotely.
    pub fn set_peer_offset_ns(&self, addr: SocketAddr, ns: i64) -> Result<(), Error> {
        let peers = self.shared.peers.lock().unwrap();
        let peer = peers.get(&addr).ok_or("no such receiver")?;
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::SetOffset { session: self.session, offset_ns: ns }.encode(&mut out);
        peer.sealer.seal(&out, &mut sealed);
        self.socket.send_to(&sealed, addr)?;
        Ok(())
    }

    /// Set a receiver's volume remotely.
    pub fn set_peer_volume(&self, addr: SocketAddr, volume: f32, muted: bool) -> Result<(), Error> {
        let peers = self.shared.peers.lock().unwrap();
        let peer = peers.get(&addr).ok_or("no such receiver")?;
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::SetVolume { session: self.session, volume, muted }.encode(&mut out);
        peer.sealer.seal(&out, &mut sealed);
        self.socket.send_to(&sealed, addr)?;
        Ok(())
    }

    /// Set which channel a receiver plays.
    pub fn set_peer_channel(&self, addr: SocketAddr, channel: crossfeed_core::packet::Channel) -> Result<(), Error> {
        let peers = self.shared.peers.lock().unwrap();
        let peer = peers.get(&addr).ok_or("no such receiver")?;
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::SetChannel { session: self.session, channel }.encode(&mut out);
        peer.sealer.seal(&out, &mut sealed);
        self.socket.send_to(&sealed, addr)?;
        Ok(())
    }

    pub fn set_local_channel(&self, channel: crossfeed_core::packet::Channel) {
        if let Some((_, _, l)) = &self.local {
            l.set_channel(channel);
        }
    }

    pub fn local_channel(&self) -> crossfeed_core::packet::Channel {
        self.local.as_ref().map(|(_, _, l)| l.channel()).unwrap_or_default()
    }

    pub fn set_local_volume(&self, volume: f32, muted: bool) {
        if let Some((_, _, l)) = &self.local {
            l.set(volume, muted);
        }
    }

    pub fn local_volume(&self) -> Option<(f32, bool)> {
        self.local.as_ref().map(|(_, _, l)| (l.volume(), l.muted()))
    }

    /// Spectrum of what this machine's own speakers play.
    pub fn local_spectrum(&self) -> Option<Bands> {
        self.local.as_ref().map(|(_, _, l)| l.bands())
    }

    /// Spectrum of the captured source.
    pub fn source_spectrum(&self) -> Bands {
        self.shared.source.lock().unwrap().bands()
    }

    /// Change the shared delay for everyone (every device re-seeks once).
    pub fn set_target_delay_ns(&self, ns: i64) {
        self.shared.target_delay_ns.store(ns, Ordering::Relaxed);
        if let Some((n, _, _)) = &self.local {
            n.lock().unwrap().set_target_delay_ns(ns);
        }
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        welcome(&self.shared, &mut out);
        for (addr, p) in self.shared.peers.lock().unwrap().iter().filter(|(_, p)| p.subscribed) {
            p.sealer.seal(&out, &mut sealed);
            let _ = self.socket.send_to(&sealed, addr);
        }
    }

    pub fn target_delay_ns(&self) -> i64 {
        self.shared.target_delay_ns.load(Ordering::Relaxed)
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
