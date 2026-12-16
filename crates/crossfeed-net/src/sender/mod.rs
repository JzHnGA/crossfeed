//! Sender session: pairs receivers with a 6-digit code, packetises captured
//! audio, sends it (encrypted, per receiver) to every paired receiver,
//! answers clock requests, resends lost packets, and plays the same stream
//! on its own speakers through a local (identity-clock) receiver so the
//! sender is in sync with the group.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossfeed_audio::{capture_channel, now_ns, CaptureRx, CaptureTx, Route, Transport};
use crossfeed_audio::sleep::{inhibit_sleep, SleepGuard};
use crossfeed_core::packet::{is_sealed, AudioPacket, Codec, GroupDevice, Message, Report, GROUP_MAX_DEVICES, REJECT_RATE_LIMIT};
use crossfeed_core::rt::{self, NetSide};
use crossfeed_core::{ReceiverConfig, ReceiverStats, Sender};

use crate::discovery::{Advert, Role};
use crate::level::{level, Level};
use crate::playback::Playback;
use crossfeed_core::spectrum::{Analyzer, Bands};
use crossfeed_core::watermark::{masking_amplitude, Gain, Watermark};
use crate::secure::{answer_pairing, new_code, Opener, Sealer, MAX_PAIR_ATTEMPTS};
use crate::sysmaster::SysMaster;
use crate::{sock, Error};

// The sender is split by concern; each file adds methods to `SenderHandle`
// or holds one worker:
// * `delay.rs`       shared target delay: auto mode, network re-buffer need
// * `servo.rs`       real-time trim servo (periodic clicks while playing)
// * `calibration.rs` microphone calibration and verification
mod calibration;
mod delay;
mod servo;
mod wmtrack;

pub use calibration::{CalibrationDevice, CalibrationOutcome};
pub use servo::{servo_correction, ServoDeviceStatus, ServoShared, ServoStatus};
use servo::servo_loop;
pub use wmtrack::{WatermarkDeviceStatus, WatermarkStatus};
use wmtrack::TrackShared;

const PEER_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a timed-out receiver's keys are kept so it can resume after a
/// suspend without pairing again. The replay counters on both sides stand
/// still while the receiver sleeps, so the old session stays valid.
const STALE_GRACE: Duration = Duration::from_secs(30 * 60);

/// A peer that stopped answering, kept for [`STALE_GRACE`] in case it comes
/// back (suspend/resume, Wi-Fi roaming).
struct StalePeer {
    opener: Opener,
    peer: Peer,
    since: Instant,
}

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
    /// Code shift of the watermark this receiver plays (see `watermark`).
    pub watermark_shift: usize,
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
    /// Watermark slot (1..WATERMARK_SLOTS); slot 0 is the local speakers.
    wm_slot: usize,
}

/// Devices get evenly spaced code shifts: 8 slots leave over a second of
/// code between neighbours, far more than any delay difference. The ninth
/// receiver onward shares a slot (its watermark is then ambiguous).
pub const WATERMARK_SLOTS: usize = 8;

/// [`Shared::acoustic_target_ns`] before any calibration.
const NO_TARGET: i64 = i64::MIN;

/// The calibrated group residual (ms) the trackers hold every device at,
/// or `None` before the first calibration of this session.
fn acoustic_target_ms(shared: &Shared) -> Option<f64> {
    let ns = shared.acoustic_target_ns.load(Ordering::Relaxed);
    (ns != NO_TARGET).then(|| ns as f64 / 1e6)
}

fn wm_shift(slot: usize) -> usize {
    Watermark::shift_for(slot % WATERMARK_SLOTS, WATERMARK_SLOTS)
}

/// The lowest slot no current peer holds (1-based; 0 is local).
fn free_wm_slot(peers: &HashMap<SocketAddr, Peer>) -> usize {
    (1..WATERMARK_SLOTS).find(|s| peers.values().all(|p| p.wm_slot != *s)).unwrap_or(1 + peers.len() % (WATERMARK_SLOTS - 1))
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
    /// During calibration the source REPLACES the capture feed; the servo
    /// uses additive mode, mixing quiet clicks into the music.
    calibration_source: Mutex<Option<(CaptureRx, bool)>>,
    /// Held for a whole manual calibration and for each servo round, so
    /// the two never overlap: between two calibrated devices
    /// `calibration_source` is briefly `None`, and a servo round starting in
    /// that gap used to replace the calibration train and then clear it,
    /// cutting the next device's clicks off (reported as "not heard"). The
    /// watermark tracker also stands down while it is held.
    measure_lock: Mutex<()>,
    /// This machine's own in-sync speakers: scheduler control. Volume and
    /// playback live on the handle; the servo thread needs this side too.
    local_net: Option<Arc<Mutex<NetSide>>>,
    /// Manual trim of this machine's own speakers (ms→ns); shared so the
    /// servo thread can nudge it.
    local_offset_ns: Arc<AtomicI64>,
    /// How late (ns) the last calibration heard every device once aligned:
    /// it lines all speakers up with the slowest one, so they are all heard
    /// this far behind the schedule (unreported output latency plus the air
    /// path). The servo and the watermark tracker hold each device at this
    /// residual, not at 0 — chasing 0 pulled each device toward its own
    /// absolute latency at its own pace and limit, so the group drifted
    /// apart again after calibration. [`NO_TARGET`] = not calibrated in
    /// this session: the trackers measure but do not correct.
    acoustic_target_ns: AtomicI64,
    /// This machine's own output link type (`Transport` as u8), refreshed by
    /// `SenderHandle::maintain` so the servo thread can pace wireless
    /// devices more often.
    local_transport: AtomicU8,
    /// Real-time trim servo: quiet periodic clicks measure each device's
    /// residual and nudge offsets. See `servo_loop`.
    servo: ServoShared,
    /// Shared room layout `(version, JSON)`; version 0 = none set yet.
    layout: Mutex<(u32, String)>,
    /// Mark every device's stream with its own inaudible watermark
    /// (experimental, off by default; see `docs/inaudible-watermark.md`).
    watermark: AtomicBool,
    /// Current watermark amplitude (f32 bits), for the status line.
    wm_level: AtomicU32,
    /// Latest (stream position, capture ns) pair, so the watermark tracker
    /// knows which part of the code each device should be playing.
    wm_anchor: Mutex<Option<(u64, i64)>>,
    /// Watermark M3: microphone tracking and its corrections.
    wm_track: TrackShared,
}

/// Seal and send the current layout to every subscribed receiver.
fn broadcast_layout(shared: &Shared, socket: &UdpSocket, peers: &mut HashMap<SocketAddr, Peer>) {
    let (version, json) = shared.layout.lock().unwrap().clone();
    if version == 0 {
        return;
    }
    let (mut out, mut sealed) = (Vec::new(), Vec::new());
    Message::Layout { session: shared.session, version, json }.encode(&mut out);
    for (addr, p) in peers.iter_mut().filter(|(_, p)| p.subscribed) {
        p.sealer.seal(&out, &mut sealed);
        let _ = socket.send_to(&sealed, *addr);
    }
}

/// This machine's own in-sync speakers: output and level. The scheduler
/// control lives in `Shared.local_net` so the servo thread can reach it.
type Local = (Mutex<Playback>, Arc<Level>);

pub struct SenderHandle {
    shared: Arc<Shared>,
    socket: UdpSocket,
    threads: Vec<JoinHandle<()>>,
    local: Option<Local>,
    /// The local volume on the OS volume of this machine's own output.
    local_sys: Mutex<SysMaster>,
    /// Shared delay the user asked for; auto mode may raise it.
    base_delay_ns: AtomicI64,
    auto_delay: AtomicBool,
    delay_reason: Mutex<String>,
    /// Recent output-latency floor per device label. Driver-reported
    /// latency jitters by up to a buffer (Bluetooth especially), which
    /// would otherwise flip the auto delay between two steps and re-seek
    /// every device each time. The floor follows drops instantly and
    /// rises only after a few seconds.
    latency_floor: Mutex<HashMap<String, (f64, Instant)>>,
    _advert: Option<Advert>,
    /// Keep this machine awake for the lifetime of the session.
    _sleep: SleepGuard,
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

    // Local playback (same scheduler, identity clock) must exist before
    // `Shared`: the scheduler control moves into it for the servo thread.
    let (local_net, local) = match &opts.local_output {
        None => (None, None),
        Some(dev) => {
            let mut cfg = ReceiverConfig::new(rate, channels as usize, 48_000);
            cfg.target_delay_ns = opts.target_delay_ns;
            cfg.user_offset_ns = opts.local_offset_ns;
            let (net, audio) = rt::split(cfg, true);
            let (lvl, writer) = level(48_000, opts.local_volume, false, opts.local_gain);
            let playback = Playback::start(dev.clone(), Route::Stereo, audio, writer, false)?;
            let net = Arc::new(Mutex::new(net));
            (Some(net.clone()), Some((Mutex::new(playback), lvl)))
        }
    };

    let local_transport = local.as_ref().map(|(p, _)| p.lock().unwrap().transport() as u8).unwrap_or(0);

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
        calibration_source: Mutex::new(None),
        measure_lock: Mutex::new(()),
        local_net,
        local_offset_ns: Arc::new(AtomicI64::new(opts.local_offset_ns)),
        acoustic_target_ns: AtomicI64::new(NO_TARGET),
        local_transport: AtomicU8::new(local_transport),
        servo: ServoShared::default(),
        layout: Mutex::new((0, String::new())),
        watermark: AtomicBool::new(false),
        wm_level: AtomicU32::new(0),
        wm_anchor: Mutex::new(None),
        wm_track: TrackShared::default(),
    });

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
            let mut stale: HashMap<SocketAddr, StalePeer> = HashMap::new();
            let mut attempts: HashMap<IpAddr, VecDeque<Instant>> = HashMap::new();
            let mut last_group = Instant::now();
            while !shared.stop.load(Ordering::Relaxed) {
                // Relay every device's latest report to every peer, so each
                // screen can show the whole group (state, sync error,
                // spectrum, trim) — reports only travel receiver → sender,
                // and the sender is the one place they all meet. Runs here,
                // not only on datagrams, so it fires on quiet networks too.
                if last_group.elapsed() >= Duration::from_millis(150) {
                    last_group = Instant::now();
                    let devices: Vec<GroupDevice> = {
                        let peers = shared.peers.lock().unwrap();
                        // A receiver that re-paired from a new port (or a
                        // second instance with the same name) sits in the map
                        // twice until the old entry times out; relay each
                        // name once — the freshest entry wins — so no screen
                        // draws the device as two identical remotes.
                        let mut live: Vec<&Peer> = peers.values().filter(|p| p.subscribed).collect();
                        live.sort_by_key(|p| std::cmp::Reverse(p.last_seen));
                        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
                        live.retain(|p| seen.insert(p.name.as_str()));
                        // Relay in a fixed order: sorted by freshness, the
                        // list reshuffled on every report, and receivers
                        // lay devices out by position, so cards jumped
                        // around and blinked several times a second.
                        live.sort_by(|a, b| a.name.cmp(&b.name));
                        live.iter()
                            .filter_map(|p| p.report.clone().map(|r| GroupDevice { name: p.name.clone(), report: r }))
                            .take(GROUP_MAX_DEVICES)
                            .collect()
                    };
                    if !devices.is_empty() {
                        Message::Group { session, devices }.encode(&mut out);
                        let peers = shared.peers.lock().unwrap();
                        for (addr, p) in peers.iter().filter(|(_, p)| p.subscribed) {
                            p.sealer.seal(&out, &mut sealed);
                            let _ = socket.send_to(&sealed, *addr);
                        }
                    }
                }
                // t2 is the kernel's arrival stamp where there is one: this
                // loop also relays group state, decrypts and takes locks, and
                // time a request waits behind that is not network delay.
                let Ok((n, from, t2)) = crate::sock::recv_stamped(&socket, &mut buf) else {
                    prune(&shared, &mut openers, &mut stale);
                    continue;
                };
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
                    let wm_slot = peers.get(&from).map(|p| p.wm_slot).unwrap_or_else(|| free_wm_slot(&peers));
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
                            wm_slot,
                        },
                    );
                    continue;
                }

                let Some(opener) = openers.get_mut(&from) else {
                    // Unknown session: maybe a peer that timed out while it
                    // was suspended. Its counters stood still, so the old
                    // opener can still unseal its datagrams — revive it.
                    let Some(s) = stale.get_mut(&from) else { continue };
                    if !s.opener.open(dgram, &mut plain) || Message::decode(&plain).is_err() {
                        continue;
                    }
                    let s = stale.remove(&from).unwrap();
                    let mut peer = s.peer;
                    eprintln!("+ receiver {} ({from}) is back", peer.name);
                    peer.last_seen = Instant::now();
                    shared.peers.lock().unwrap().insert(from, peer);
                    openers.insert(from, s.opener);
                    // This datagram is consumed; the next one (25 ms later,
                    // or the 1 s Subscribe) takes the normal path.
                    continue;
                };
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
                        // The layout rides along with every keepalive (1 Hz),
                        // so a receiver that missed a broadcast catches up.
                        let (version, json) = shared.layout.lock().unwrap().clone();
                        if version > 0 {
                            Message::Layout { session, version, json }.encode(&mut out);
                            peer.sealer.seal(&out, &mut sealed);
                            let _ = socket.send_to(&sealed, from);
                        }
                    }
                    // An edit made on a receiver: adopt it and tell everyone.
                    Message::Layout { json, .. } if json.len() <= crossfeed_core::packet::MAX_LAYOUT_BYTES => {
                        {
                            let mut l = shared.layout.lock().unwrap();
                            if l.1 != json {
                                l.0 += 1;
                                l.1 = json;
                            }
                        }
                        broadcast_layout(&shared, &socket, &mut peers);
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
        let local_net = shared.local_net.clone();
        threads.push(std::thread::Builder::new().name("cf-send-audio".into()).spawn(move || {
            let mut packer = Sender::new(session, rate, channels, Codec::PcmS16);
            let mut block = Vec::new();
            let mut packets: Vec<AudioPacket> = Vec::new();
            let (mut wire, mut sealed) = (Vec::with_capacity(1500), Vec::with_capacity(1600));
            let watermark = Watermark::new(rate);
            let mut wm_gain = Gain::default();
            // Click chunks whose time has not come yet (additive servo mode):
            // capture block sizes vary, so a chunk may belong to a later block.
            let mut pending_clicks: Vec<(crossfeed_audio::BlockInfo, Vec<f32>)> = Vec::new();
            let mut click_scratch: Vec<f32> = Vec::new();
            while !shared.stop.load(Ordering::Relaxed) {
                let info = {
                    let mut cal = shared.calibration_source.lock().unwrap();
                    match cal.as_mut() {
                        // The servo mixes quiet clicks INTO the music; the
                        // measured device keeps playing while they sound.
                        Some((rx, true)) => match capture.pop(&mut block) {
                            Some(i) => {
                                mix_clicks(rx, &mut pending_clicks, &mut click_scratch, &mut block, &i, rate, channels as usize);
                                i
                            }
                            None => {
                                std::thread::sleep(Duration::from_millis(1));
                                continue;
                            }
                        },
                        Some((rx, false)) => match rx.pop(&mut block) {
                            Some(i) => i,
                            None => {
                                // The calibration feeder owns this source and
                                // removes it when the train is done; a
                                // momentarily empty queue is not the end.
                                std::thread::sleep(Duration::from_millis(1));
                                continue;
                            }
                        },
                        None => match capture.pop(&mut block) {
                            Some(i) => i,
                            None => {
                                std::thread::sleep(Duration::from_millis(1));
                                continue;
                            }
                        },
                    }
                };
                packets.clear();
                packer.push(&block, info.capture_ns, &mut packets);
                let wm_target = {
                    let mut a = shared.source.lock().unwrap();
                    if channels == 2 {
                        a.push_stereo(&block);
                    } else {
                        a.push(&block);
                    }
                    if shared.watermark.load(Ordering::Relaxed) { masking_amplitude(&a.bands(), rate) } else { 0.0 }
                };
                for p in &packets {
                    Message::Audio(p.clone()).encode(&mut wire);
                    // Watermark: each device gets the packet with its own
                    // code shift added, at the level the music masks. The
                    // history keeps the plain packet, so a resent packet
                    // carries none (a short gap the detector rides over).
                    let (g0, g1) = wm_gain.step(wm_target, p.frames(), rate);
                    let mark = g0 > 0.0 || g1 > 0.0;
                    for (addr, peer) in shared.peers.lock().unwrap().iter().filter(|(_, p)| p.subscribed) {
                        if mark {
                            let mut marked = p.clone();
                            watermark.add(&mut marked.samples, channels as usize, p.first_sample, wm_shift(peer.wm_slot), g0, g1);
                            Message::Audio(marked).encode(&mut sealed);
                            let plain = std::mem::take(&mut sealed);
                            peer.sealer.seal(&plain, &mut sealed);
                        } else {
                            peer.sealer.seal(&wire, &mut sealed);
                        }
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
                        if mark {
                            let mut marked = p.clone();
                            watermark.add(&mut marked.samples, channels as usize, p.first_sample, wm_shift(0), g0, g1);
                            n.lock().unwrap().on_audio(&marked);
                        } else {
                            n.lock().unwrap().on_audio(p);
                        }
                    }
                }
                if let Some(p) = packets.last() {
                    *shared.wm_anchor.lock().unwrap() = Some((p.first_sample, p.pts_ns));
                }
                shared.wm_level.store(wm_gain.current().to_bits(), Ordering::Relaxed);
            }
        })?);
    }

    let advert = if opts.advertise { Some(Advert::register(&opts.name, Role::Sender, port)?) } else { None };

    // Real-time trim servo worker. Idles unless enabled.
    {
        let shared = shared.clone();
        let socket = socket.try_clone()?;
        let local_name = opts.name.clone();
        let has_local = opts.local_output.is_some();
        threads.push(std::thread::Builder::new().name("cf-servo".into()).spawn(move || {
            servo_loop(shared, socket, local_name, has_local);
        })?);
    }

    // Watermark tracker (M3). Idles unless the watermark is on.
    {
        let shared = shared.clone();
        let socket = socket.try_clone()?;
        let local_name = opts.name.clone();
        let has_local = opts.local_output.is_some();
        threads.push(std::thread::Builder::new().name("cf-wm-track".into()).spawn(move || {
            wmtrack::track_loop(shared, socket, local_name, has_local);
        })?);
    }

    Ok(SenderHandle {
        shared,
        socket,
        threads,
        local,
        local_sys: Mutex::new(SysMaster::default()),
        base_delay_ns: AtomicI64::new(opts.target_delay_ns),
        auto_delay: AtomicBool::new(true),
        delay_reason: Mutex::new(String::new()),
        latency_floor: Mutex::new(HashMap::new()),
        _advert: advert,
        _sleep: inhibit_sleep(),
        session,
        port,
        code,
        name: opts.name,
    })
}

/// Mix pending click chunks from the servo into a music block, aligning by
/// capture timestamps. Chunks belonging to a later block stay in `pending`.
fn mix_clicks(
    rx: &mut CaptureRx,
    pending: &mut Vec<(crossfeed_audio::BlockInfo, Vec<f32>)>,
    scratch: &mut Vec<f32>,
    block: &mut [f32],
    info: &crossfeed_audio::BlockInfo,
    rate: u32,
    ch: usize,
) {
    let block_frames = info.frames as i64;
    let mut due = std::mem::take(pending);
    while let Some(ci) = rx.pop(scratch) {
        due.push((ci, std::mem::take(scratch)));
    }
    for (ci, samples) in due {
        let start = (ci.capture_ns - info.capture_ns) * rate as i64 / 1_000_000_000;
        let end = start + ci.frames as i64;
        if end <= 0 {
            continue; // stale chunk (clock hiccup); drop it
        }
        if start >= block_frames {
            pending.push((ci, samples)); // belongs to a later block
            continue;
        }
        let (s, e) = (start.max(0) as usize, end.min(block_frames) as usize);
        for f in s..e {
            for c in 0..ch {
                let bi = f * ch + c;
                let si = (f as i64 - start) as usize * ch + c;
                if bi < block.len() && si < samples.len() {
                    block[bi] += samples[si];
                }
            }
        }
    }
}

/// Feed `train` (interleaved, `channels`) into `tx` in 10 ms chunks, paced
/// against the wall clock so the first frame is captured at `start_ns`. The
/// capture ring buffer holds only 2 s — shorter than the train — so the
/// whole train cannot be queued at once, and pacing also keeps packet
/// cadence normal instead of bursting seconds of audio at the receivers.
fn feed_clicks(rate: u32, channels: usize, train: &[f32], start_ns: i64, mut tx: CaptureTx) {
    let chunk = (rate as usize / 100).max(1); // 10 ms
    let total = train.len() / channels;
    let mut made = 0usize;
    while made < total {
        let due = ((now_ns() - start_ns) as f64 * rate as f64 / 1e9) as i64;
        // Stay up to 100 ms ahead of real time; the 2 s buffer absorbs the rest.
        while made < total && (made as i64) < due + rate as i64 / 10 {
            let n = chunk.min(total - made);
            let ts = start_ns + (made as f64 * 1e9 / rate as f64).round() as i64;
            tx.push(&train[made * channels..(made + n) * channels], ts);
            made += n;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn prune(
    shared: &Shared,
    openers: &mut HashMap<SocketAddr, Opener>,
    stale: &mut HashMap<SocketAddr, StalePeer>,
) {
    let mut peers = shared.peers.lock().unwrap();
    let gone: Vec<SocketAddr> =
        peers.iter().filter(|(_, p)| p.last_seen.elapsed() >= PEER_TIMEOUT).map(|(a, _)| *a).collect();
    for addr in gone {
        let Some(p) = peers.remove(&addr) else { continue };
        if p.subscribed {
            eprintln!("- receiver {} ({addr}) timed out", p.name);
        }
        // Keep the session around for a while: a suspended receiver wakes
        // up with intact keys and counters and can resume without pairing
        // again. Peers that never subscribed are not worth reviving.
        if p.subscribed {
            if let Some(opener) = openers.remove(&addr) {
                stale.insert(addr, StalePeer { opener, peer: p, since: Instant::now() });
            }
        } else {
            openers.remove(&addr);
        }
    }
    drop(peers);
    stale.retain(|_, s| s.since.elapsed() < STALE_GRACE);
}

impl SenderHandle {
    /// Paired receivers (those that proved the code). A device that
    /// re-paired from a new port appears twice until its old entry times
    /// out; each name is reported once, the freshest copy.
    pub fn peers(&self) -> Vec<PeerStatus> {
        let mut v: Vec<PeerStatus> = self
            .shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.subscribed)
            .map(|(a, p)| PeerStatus {
                name: p.name.clone(),
                addr: *a,
                report: p.report.clone(),
                last_seen_ms: p.last_seen.elapsed().as_millis() as u64,
                watermark_shift: wm_shift(p.wm_slot),
            })
            .collect();
        v.sort_by_key(|a| a.last_seen_ms);
        let mut seen = std::collections::HashSet::new();
        v.retain(|p| seen.insert(p.name.clone()));
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    /// Turn the inaudible watermark on or off (experimental, off by
    /// default). Each device's stream gets its own code shift, at a level
    /// the music masks; in silence it fades out by itself.
    pub fn set_watermark(&self, on: bool) {
        self.shared.watermark.store(on, Ordering::Relaxed);
    }

    pub fn watermark_enabled(&self) -> bool {
        self.shared.watermark.load(Ordering::Relaxed)
    }

    /// Code shift of the watermark on this machine's own speakers.
    pub fn local_watermark_shift(&self) -> usize {
        wm_shift(0)
    }

    /// Packets resent in answer to NACKs.
    pub fn retransmits(&self) -> u64 {
        self.shared.retransmits.load(Ordering::Relaxed)
    }

    /// Device the sender's own in-sync copy plays on.
    pub fn local_output_name(&self) -> Option<String> {
        self.local.as_ref().map(|(p, _)| p.lock().unwrap().name())
    }

    /// (link type, driver-reported latency ms) of this machine's own output.
    pub fn local_output_info(&self) -> Option<(Transport, f64)> {
        self.local.as_ref().map(|(p, _)| {
            let p = p.lock().unwrap();
            (p.transport(), p.latency_ns() as f64 / 1e6)
        })
    }

    /// Choose this machine's own output (`None` = follow the system default).
    pub fn set_local_output(&self, name: Option<String>) -> Result<(), Error> {
        match &self.local {
            Some((p, _)) => p.lock().unwrap().set_choice(name),
            None => Err("this sender does not play locally".into()),
        }
    }

    pub fn local_output_choice(&self) -> Option<String> {
        self.local.as_ref().and_then(|(p, _)| p.lock().unwrap().choice().map(str::to_string))
    }

    /// Call every few hundred ms from the owning thread: keeps the local
    /// output alive across device changes and adapts the shared delay.
    pub fn maintain(&self) {
        if let Some((p, l)) = &self.local {
            let mut p = p.lock().unwrap();
            p.maintain();
            // Bring the OS volume to the local volume (when it or the output
            // changed). (Calibration
            // runs on the same thread as this, so it never undoes a boost.)
            self.local_sys.lock().unwrap().sync(&p.name(), l);
            self.shared.local_transport.store(p.transport() as u8, Ordering::Relaxed);
        }
        self.adapt_delay();
    }

    /// Stats of the sender's own speakers.
    pub fn local_stats(&self) -> Option<ReceiverStats> {
        self.shared.local_net.as_ref().map(|n| n.lock().unwrap().stats())
    }

    /// The sender's own speakers' trim, ns.
    pub fn local_offset_ns(&self) -> i64 {
        self.shared.local_offset_ns.load(Ordering::Relaxed)
    }

    /// How long after capture this machine's own speakers play a sample,
    /// ns: the shared delay, plus the local trim and the local scheduler's
    /// adaptive network headroom. This is the audio delay a video player on
    /// this Mac has to match. Without local playback (no in-sync speakers
    /// here) the shared delay alone.
    pub fn local_presentation_delay_ns(&self) -> i64 {
        let mut ns = self.target_delay_ns();
        if let Some(st) = self.local_stats() {
            ns += self.local_offset_ns() + (st.adaptive_delay_ms.max(0.0) * 1e6) as i64;
        }
        ns.max(0)
    }

    pub fn set_local_offset_ns(&self, ns: i64) {
        self.shared.local_offset_ns.store(ns, Ordering::Relaxed);
        if let Some(n) = &self.shared.local_net {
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

    /// Replace the shared room layout (JSON from the app) and send it to
    /// every receiver.
    pub fn set_layout(&self, json: String) -> Result<(), Error> {
        if json.len() > crossfeed_core::packet::MAX_LAYOUT_BYTES {
            return Err(format!("layout too large ({} bytes)", json.len()).into());
        }
        {
            let mut l = self.shared.layout.lock().unwrap();
            if l.1 == json {
                return Ok(());
            }
            l.0 += 1;
            l.1 = json;
        }
        broadcast_layout(&self.shared, &self.socket, &mut self.shared.peers.lock().unwrap());
        Ok(())
    }

    /// The shared room layout `(version, JSON)`; version 0 = none yet.
    pub fn layout(&self) -> (u32, String) {
        self.shared.layout.lock().unwrap().clone()
    }

    /// Calibration: ask a receiver to raise its OS output volume to 100 %
    /// (`on`) or put it back (`!on`).
    pub fn set_peer_sys_boost(&self, addr: SocketAddr, on: bool) -> Result<(), Error> {
        let peers = self.shared.peers.lock().unwrap();
        let peer = peers.get(&addr).ok_or("no such receiver")?;
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::SysBoost { session: self.session, on }.encode(&mut out);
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

    /// Set a receiver's 2×2 output matrix (room surround mode).
    pub fn set_peer_mix(&self, addr: SocketAddr, m: [f32; 4]) -> Result<(), Error> {
        let peers = self.shared.peers.lock().unwrap();
        let peer = peers.get(&addr).ok_or("no such receiver")?;
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::SetMix { session: self.session, m }.encode(&mut out);
        peer.sealer.seal(&out, &mut sealed);
        self.socket.send_to(&sealed, addr)?;
        Ok(())
    }

    pub fn set_local_mix(&self, m: [f32; 4]) {
        if let Some((_, l)) = &self.local {
            l.set_mix(m);
        }
    }

    pub fn set_local_channel(&self, channel: crossfeed_core::packet::Channel) {
        if let Some((_, l)) = &self.local {
            l.set_channel(channel);
        }
    }

    pub fn local_channel(&self) -> crossfeed_core::packet::Channel {
        self.local.as_ref().map(|(_, l)| l.channel()).unwrap_or_default()
    }

    pub fn set_local_volume(&self, volume: f32, muted: bool) {
        if let Some((_, l)) = &self.local {
            l.set(volume, muted);
        }
    }

    pub fn local_volume(&self) -> Option<(f32, bool)> {
        self.local.as_ref().map(|(_, l)| (l.volume(), l.muted()))
    }

    /// Spectrum of what this machine's own speakers play.
    pub fn local_spectrum(&self) -> Option<Bands> {
        self.local.as_ref().map(|(_, l)| l.bands())
    }

    /// Spectrum of the captured source.
    pub fn source_spectrum(&self) -> Bands {
        self.shared.source.lock().unwrap().bands()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watermark_slots_are_distinct_and_reused() {
        assert_eq!(wm_shift(0), 0);
        let shifts: std::collections::HashSet<usize> = (0..WATERMARK_SLOTS).map(wm_shift).collect();
        assert_eq!(shifts.len(), WATERMARK_SLOTS);
        // Spacing between neighbours is over a second of code.
        let spacing_s = wm_shift(1) as f64 / crossfeed_core::watermark::CHIP_RATE as f64;
        assert!(spacing_s > 1.0, "{spacing_s}");
    }

    #[test]
    fn mix_clicks_aligns_by_timestamp() {
        // 48 kHz stereo: a 20 ms music block; one 10 ms click chunk starting
        // 15 ms in — only its second half overlaps.
        let (rate, ch) = (48_000u32, 2usize);
        let t0 = 1_000_000_000i64;
        let mut block = vec![1.0f32; 960 * ch];
        let info = crossfeed_audio::BlockInfo { frames: 960, capture_ns: t0 };
        let (mut tx, mut rx) = capture_channel(rate, ch);
        tx.push(&vec![0.5f32; 480 * ch], t0 + 15_000_000);
        let (mut pending, mut scratch) = (Vec::new(), Vec::new());
        mix_clicks(&mut rx, &mut pending, &mut scratch, &mut block, &info, rate, ch);
        assert_eq!(block[0], 1.0);
        assert_eq!(block[720 * ch - 1], 1.0); // 15 ms boundary − 1 frame
        assert_eq!(block[720 * ch], 1.5);
        assert_eq!(block[959 * ch], 1.5);
        assert!(pending.is_empty());
    }

    #[test]
    fn mix_clicks_defers_future_chunks() {
        let (rate, ch) = (48_000u32, 2usize);
        let t0 = 5_000_000_000i64;
        let mut block = vec![0.25f32; 480 * ch]; // 10 ms
        let info = crossfeed_audio::BlockInfo { frames: 480, capture_ns: t0 };
        let (mut tx, mut rx) = capture_channel(rate, ch);
        tx.push(&vec![0.5f32; 480 * ch], t0 + 10_000_000); // belongs to the next block
        let (mut pending, mut scratch) = (Vec::new(), Vec::new());
        mix_clicks(&mut rx, &mut pending, &mut scratch, &mut block, &info, rate, ch);
        assert!(block.iter().all(|&v| v == 0.25));
        assert_eq!(pending.len(), 1);
        let info2 = crossfeed_audio::BlockInfo { frames: 480, capture_ns: t0 + 10_000_000 };
        let mut block2 = vec![0.0f32; 480 * ch];
        mix_clicks(&mut rx, &mut pending, &mut scratch, &mut block2, &info2, rate, ch);
        assert_eq!(block2[0], 0.5);
        assert!(pending.is_empty());
    }
}
