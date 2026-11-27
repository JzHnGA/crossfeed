//! Sender session: pairs receivers with a 6-digit code, packetises captured
//! audio, sends it (encrypted, per receiver) to every paired receiver,
//! answers clock requests, resends lost packets, and plays the same stream
//! on its own speakers through a local (identity-clock) receiver so the
//! sender is in sync with the group.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, Ordering};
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
use crate::secure::{answer_pairing, new_code, Opener, Sealer, MAX_PAIR_ATTEMPTS};
use crate::{sock, Error};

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
    /// During calibration the source REPLACES the capture feed; the servo
    /// uses additive mode, mixing quiet clicks into the music.
    calibration_source: Mutex<Option<(CaptureRx, bool)>>,
    /// This machine's own in-sync speakers: scheduler control. Volume and
    /// playback live on the handle; the servo thread needs this side too.
    local_net: Option<Arc<Mutex<NetSide>>>,
    /// Manual trim of this machine's own speakers (ms→ns); shared so the
    /// servo thread can nudge it.
    local_offset_ns: Arc<AtomicI64>,
    /// This machine's own output link type (`Transport` as u8), refreshed by
    /// `SenderHandle::maintain` so the servo thread can pace wireless
    /// devices more often.
    local_transport: AtomicU8,
    /// Real-time trim servo: quiet periodic clicks measure each device's
    /// residual and nudge offsets. See `servo_loop`.
    servo: ServoShared,
    /// Shared room layout `(version, JSON)`; version 0 = none set yet.
    layout: Mutex<(u32, String)>,
}

/// State shared between the servo toggle, the worker thread and the UI.
#[derive(Default)]
pub struct ServoShared {
    enabled: AtomicBool,
    state: Mutex<ServoState>,
}

#[derive(Default)]
struct ServoState {
    last_round: Option<Instant>,
    /// Per device: name, last residual (ms), that round's click spread (ms),
    /// accumulated servo trim (ms).
    devices: Vec<ServoDevice>,
    error: Option<String>,
}

#[derive(Clone)]
struct ServoDevice {
    name: String,
    residual_ms: f64,
    spread_ms: f64,
    trim_ms: f64,
    /// When this device was last measured (None = never).
    measured: Option<Instant>,
    /// Consecutive rounds with a residual beyond [`SERVO_BIG_RESIDUAL_MS`].
    big_rounds: u32,
}

pub struct ServoDeviceStatus {
    pub name: String,
    pub residual_ms: f64,
    pub spread_ms: f64,
    pub trim_ms: f64,
    /// The residual has been too large for the servo to converge on for
    /// several rounds — a full recalibration is advisable.
    pub recalibrate: bool,
}

pub struct ServoStatus {
    pub enabled: bool,
    /// Seconds since the last servo round (None = none yet).
    pub last_round_ago_s: Option<f64>,
    pub devices: Vec<ServoDeviceStatus>,
    pub error: Option<String>,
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
        local_net,
        local_offset_ns: Arc::new(AtomicI64::new(opts.local_offset_ns)),
        local_transport: AtomicU8::new(local_transport),
        servo: ServoShared::default(),
        layout: Mutex::new((0, String::new())),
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

    Ok(SenderHandle {
        shared,
        socket,
        threads,
        local,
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

// ── Real-time trim servo ────────────────────────────────────────────────

/// How often the servo measures each wired device. Wireless links
/// (Bluetooth, AirPlay) re-buffer without warning, so they are checked
/// more often.
const SERVO_INTERVAL: Duration = Duration::from_secs(90);
const SERVO_INTERVAL_WIRELESS: Duration = Duration::from_secs(30);
/// Minimum source energy for a round: in silence the clicks are audible and
/// there is nothing to keep in sync.
const SERVO_MIN_ENERGY: f32 = 0.05;
/// Clicks per device per round: two agreeing clicks are the minimum the
/// detector accepts. Wireless rounds use more so codec smear averages out.
const SERVO_CLICKS: usize = 2;
const SERVO_CLICKS_WIRELESS: usize = 4;
/// Click level relative to the calibration template: audible faintly, masked
/// by music at normal listening levels.
const SERVO_CLICK_SCALE: f32 = 0.6;
/// A residual beyond this (ms) is not drift but a re-buffer or codec
/// renegotiation. Reported as "recalibrate" after it repeats, since the
/// servo's bounded steps would take too long to converge on it.
const SERVO_BIG_RESIDUAL_MS: f64 = 50.0;

/// One servo step: correct a fraction of the residual, clamped per step and
/// in total, with a dead zone so jitter is not chased. `residual_ms` is the
/// measured minus expected delay (+ = late); the returned trim DELTA is added
/// to the device offset (offset is "positive plays later", so a late device
/// gets a negative trim). `trim_ms` is the accumulated trim so far. Wireless
/// links get more authority: a Bluetooth re-buffer can move the latency by
/// 100+ ms at once, which the wired limits would never catch up with.
pub fn servo_correction(residual_ms: f64, trim_ms: f64, wireless: bool) -> Option<f64> {
    const FRACTION: f64 = 0.35;
    let (step_max, total_max) = if wireless { (2.0, 150.0) } else { (0.5, 30.0) };
    const DEADZONE_MS: f64 = 1.0;
    if residual_ms.abs() < DEADZONE_MS {
        return None;
    }
    let step = (-residual_ms * FRACTION).clamp(-step_max, step_max);
    let new_trim = (trim_ms + step).clamp(-total_max, total_max);
    let delta = new_trim - trim_ms;
    (delta.abs() > 1e-9).then_some(delta)
}

/// Measure one device's residual with quiet clicks mixed into the music.
/// `offset_ns` is the device's current manual trim and `adaptive_ns` its
/// adaptive network headroom (both included in the expectation, so the
/// result IS the residual). Returns (delay, spread) s.
fn servo_measure(shared: &Shared, offset_ns: i64, adaptive_ns: i64, clicks: usize) -> Option<(f64, f64)> {
    use crossfeed_core::calibrate;
    let rate = shared.rate;
    let channels = shared.channels as usize;
    let target_delay_ns = shared.target_delay_ns.load(Ordering::Relaxed);
    let lead_ns: i64 = 300_000_000;
    let scheduled_s = (lead_ns + target_delay_ns + offset_ns.max(0)) as f64 / 1e9;
    let mic_duration = Duration::from_secs_f64(scheduled_s + clicks as f64 * calibrate::CLICK_INTERVAL_S + 0.6);

    let (cal_tx, cal_rx) = capture_channel(rate, channels);
    let first_capture_ns = now_ns() + lead_ns;
    *shared.calibration_source.lock().unwrap() = Some((cal_rx, true));
    let train: Vec<f32> = calibrate::click_train(rate, clicks)
        .iter()
        .map(|v| v * SERVO_CLICK_SCALE)
        .flat_map(|v| std::iter::repeat(v).take(channels))
        .collect();
    let feeder = std::thread::Builder::new()
        .name("cf-servo-feed".into())
        .spawn(move || feed_clicks(rate, channels, &train, first_capture_ns, cal_tx))
        .ok()?;
    // The system default microphone listens, at the listening position.
    let mic_res = crossfeed_audio::mic::capture_from(None, mic_duration);
    *shared.calibration_source.lock().unwrap() = None;
    let _ = feeder.join();
    let mic = mic_res.ok()?;
    let mic_rate = mic.sample_rate;
    let expected_first_ns = first_capture_ns + target_delay_ns + offset_ns + adaptive_ns;
    let expected_first = (expected_first_ns - mic.start_ns) as f64 * mic_rate as f64 / 1e9;
    let template = calibrate::click_template(mic_rate);
    calibrate::detect_delay(&mic.samples, mic_rate, &template, expected_first, clicks)
}

/// Clicks per servo round for this link type.
fn servo_clicks(wireless: bool) -> usize {
    if wireless { SERVO_CLICKS_WIRELESS } else { SERVO_CLICKS }
}

/// One servo round: measure every due device and nudge its offset a bounded
/// step toward zero residual. Music keeps playing throughout — the clicks
/// are mixed in additively, nothing is muted. Wired devices are due every
/// [`SERVO_INTERVAL`], wireless ones every [`SERVO_INTERVAL_WIRELESS`]; a
/// device not yet due is carried over unmeasured.
fn run_servo_round(shared: &Shared, socket: &UdpSocket, local_name: &str, has_local: bool) {
    // Manual calibration wins: never stomp an in-progress measurement.
    if shared.calibration_source.lock().unwrap().is_some() {
        return;
    }
    let peers: Vec<(SocketAddr, String, f64, f64, bool)> = {
        shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.subscribed)
            .map(|(a, p)| {
                let r = p.report.as_ref();
                (
                    *a,
                    p.name.clone(),
                    r.map(|r| r.user_offset_ms as f64).unwrap_or(0.0),
                    r.map(|r| r.adaptive_delay_ms as f64).unwrap_or(0.0),
                    r.map(|r| Transport::from_u8(r.transport).is_wireless()).unwrap_or(false),
                )
            })
            .collect()
    };

    let mut entries: Vec<ServoDevice> = Vec::new();
    let mut error: Option<String> = None;
    let mut prev = shared.servo.state.lock().unwrap();
    let mut measured_any = false;
    // A device not measured for its interval is due again.
    let due = |name: &str, wireless: bool, prev: &ServoState| -> bool {
        let interval = if wireless { SERVO_INTERVAL_WIRELESS } else { SERVO_INTERVAL };
        match prev.devices.iter().find(|d| d.name == name).and_then(|d| d.measured) {
            Some(t) => t.elapsed() >= interval,
            None => true,
        }
    };
    // Not due or not heard: keep the previous status entry as-is.
    let carry = |name: &str, prev: &ServoState, entries: &mut Vec<ServoDevice>| {
        if let Some(d) = prev.devices.iter().find(|d| d.name == name) {
            entries.push(d.clone());
        }
    };
    let prior = |name: &str, prev: &ServoState| -> (f64, u32) {
        prev.devices.iter().find(|d| d.name == name).map(|d| (d.trim_ms, d.big_rounds)).unwrap_or((0.0, 0))
    };

    if has_local {
        let wireless = Transport::from_u8(shared.local_transport.load(Ordering::Relaxed)).is_wireless();
        if !due(local_name, wireless, &prev) {
            carry(local_name, &prev, &mut entries);
        } else {
            measured_any = true;
            let cur_ms = shared.local_offset_ns.load(Ordering::Relaxed) as f64 / 1e6;
            let adaptive_ns = shared
                .local_net
                .as_ref()
                .map(|n| (n.lock().unwrap().stats().adaptive_delay_ms * 1e6) as i64)
                .unwrap_or(0);
            match servo_measure(shared, (cur_ms * 1e6).round() as i64, adaptive_ns, servo_clicks(wireless)) {
                Some((residual_s, spread_s)) => {
                    let residual_ms = residual_s * 1e3;
                    let (trim, big) = prior(local_name, &prev);
                    let delta = servo_correction(residual_ms, trim, wireless);
                    if let Some(d) = delta {
                        let new_ns = ((cur_ms + d) * 1e6).round() as i64;
                        shared.local_offset_ns.store(new_ns, Ordering::Relaxed);
                        if let Some(n) = &shared.local_net {
                            n.lock().unwrap().set_user_offset_ns(new_ns);
                        }
                    }
                    let big_rounds = if residual_ms.abs() > SERVO_BIG_RESIDUAL_MS { big + 1 } else { 0 };
                    entries.push(ServoDevice {
                        name: local_name.to_string(),
                        residual_ms,
                        spread_ms: spread_s * 1e3,
                        trim_ms: trim + delta.unwrap_or(0.0),
                        measured: Some(Instant::now()),
                        big_rounds,
                    });
                }
                None => {
                    carry(local_name, &prev, &mut entries);
                    error = Some(format!("{local_name}: clicks not heard"));
                }
            }
        }
    }

    for (addr, name, offset_ms, adaptive_ms, wireless) in peers {
        if !due(&name, wireless, &prev) {
            carry(&name, &prev, &mut entries);
            continue;
        }
        measured_any = true;
        match servo_measure(shared, (offset_ms * 1e6) as i64, (adaptive_ms * 1e6) as i64, servo_clicks(wireless)) {
            Some((residual_s, spread_s)) => {
                let residual_ms = residual_s * 1e3;
                let (trim, big) = prior(&name, &prev);
                let delta = servo_correction(residual_ms, trim, wireless);
                if let Some(d) = delta {
                    let new_offset_ns = ((offset_ms + d) * 1e6).round() as i64;
                    let (mut out, mut sealed) = (Vec::new(), Vec::new());
                    Message::SetOffset { session: shared.session, offset_ns: new_offset_ns }.encode(&mut out);
                    let peers = shared.peers.lock().unwrap();
                    if let Some(peer) = peers.get(&addr) {
                        peer.sealer.seal(&out, &mut sealed);
                        let _ = socket.send_to(&sealed, addr);
                    }
                }
                let big_rounds = if residual_ms.abs() > SERVO_BIG_RESIDUAL_MS { big + 1 } else { 0 };
                entries.push(ServoDevice {
                    name,
                    residual_ms,
                    spread_ms: spread_s * 1e3,
                    trim_ms: trim + delta.unwrap_or(0.0),
                    measured: Some(Instant::now()),
                    big_rounds,
                });
            }
            None => {
                carry(&name, &prev, &mut entries);
                error = Some(format!("{name}: clicks not heard"));
            }
        }
    }

    prev.devices = entries;
    if measured_any {
        prev.last_round = Some(Instant::now());
    }
    prev.error = error;
}

/// Servo worker: while music plays, measure due devices and nudge. Each
/// device is due on its own cadence (wireless links more often). Cheap to
/// keep running: sleeps almost all the time.
fn servo_loop(shared: Arc<Shared>, socket: UdpSocket, local_name: String, has_local: bool) {
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(2));
        if !shared.servo.enabled.load(Ordering::Relaxed) {
            continue;
        }
        let energy = {
            let a = shared.source.lock().unwrap();
            a.bands().iter().map(|&v| v as f32).sum::<f32>()
        };
        if energy < SERVO_MIN_ENERGY {
            continue; // silence: clicks would be audible, nothing to sync
        }
        run_servo_round(&shared, &socket, &local_name, has_local);
    }
}

/// A device to calibrate: `None` is this machine's own speakers.
#[derive(Clone, Debug)]
pub struct CalibrationDevice {
    pub addr: Option<SocketAddr>,
    pub name: String,
}

pub struct CalibrationOutcome {
    pub name: String,
    pub addr: Option<SocketAddr>,
    pub measured_delay_ms: f64,
    pub offset_ms: f64,
    pub status: String,
    /// Max-min spread of the agreeing clicks (ms): a small spread means a
    /// clean measurement; don't trust the delay to better than this.
    pub spread_ms: f64,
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
            .map(|(a, p)| PeerStatus { name: p.name.clone(), addr: *a, report: p.report.clone(), last_seen_ms: p.last_seen.elapsed().as_millis() as u64 })
            .collect();
        v.sort_by_key(|a| a.last_seen_ms);
        let mut seen = std::collections::HashSet::new();
        v.retain(|p| seen.insert(p.name.clone()));
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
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
        if let Some((p, _)) = &self.local {
            let mut p = p.lock().unwrap();
            p.maintain();
            self.shared.local_transport.store(p.transport() as u8, Ordering::Relaxed);
        }
        self.adapt_delay();
    }

    /// Largest shared delay any device has asked for after a long network
    /// hole (ms, absolute; 0 = none), with the device that asked. See
    /// `Report::headroom_need_ms`.
    fn network_need(&self) -> (f64, String) {
        let mut need = (0.0f64, String::new());
        if let Some(n) = &self.shared.local_net {
            let ms = n.lock().unwrap().stats().headroom_need_ms;
            if ms > need.0 {
                need = (ms, self.name.clone());
            }
        }
        for p in self.peers() {
            if let Some(r) = &p.report {
                if r.headroom_need_ms as f64 > need.0 {
                    need = (r.headroom_need_ms as f64, p.name.clone());
                }
            }
        }
        need
    }

    /// Auto mode: the shared delay must cover the slowest device's output
    /// latency (Bluetooth ≈ 150–300 ms, AirPlay ≈ 2 s) plus any negative
    /// trim, with headroom for the network; otherwise that device can only
    /// buffer. Raises promptly, lowers with hysteresis. Latency reports
    /// are smoothed per device so a jittery driver cannot oscillate the
    /// delay (each change re-seeks every device).
    ///
    /// Network holes count too, in both modes: a device that had to
    /// re-buffer after a long Wi-Fi burst asks for a larger total delay
    /// (`network_need`), and the whole group moves to it together. Without
    /// this the device would play late on its own — an audible echo
    /// against the others — until its headroom decayed a minute later.
    fn adapt_delay(&self) {
        const HEADROOM_MS: f64 = 130.0;
        let auto = self.auto_delay.load(Ordering::Relaxed);
        let mut need = (0.0f64, String::new());
        let mut consider = |name: &str, latency_ms: f64, offset_ms: f64, transport: Transport| {
            let latency_ms = self.smoothed_latency(name, latency_ms);
            let n = latency_ms + (-offset_ms).max(0.0) + HEADROOM_MS;
            if n > need.0 {
                let trim = if offset_ms < 0.0 { format!(", trim {offset_ms:.0} ms") } else { String::new() };
                need = (n, format!("{name} ({}, {latency_ms:.0} ms{trim})", transport.label()));
            }
        };
        if auto {
            if let Some((t, l)) = self.local_output_info() {
                consider(&self.name.clone(), l, self.shared.local_offset_ns.load(Ordering::Relaxed) as f64 / 1e6, t);
            }
            for p in self.peers() {
                if let Some(r) = &p.report {
                    let label = if r.output.is_empty() { p.name.clone() } else { format!("{} · {}", p.name, r.output) };
                    consider(&label, r.output_latency_ms as f64, r.user_offset_ms as f64, Transport::from_u8(r.transport));
                }
            }
        }
        let (net_ms, net_who) = self.network_need();
        if net_ms > need.0 {
            need = (net_ms, format!("{net_who} (network re-buffer)"));
        }
        let base = self.base_delay_ns.load(Ordering::Relaxed) as f64 / 1e6;
        let want = (need.0.max(base) / 10.0).ceil() * 10.0;
        let want = want.min(3000.0);
        let cur = self.target_delay_ns() as f64 / 1e6;
        *self.delay_reason.lock().unwrap() = if need.0 > base { need.1 } else { String::new() };
        // Raise only for a full step above (the report jittered around a
        // step boundary would otherwise flip the delay back and forth);
        // lower with a wide margin.
        if want > cur + 9.0 || want < cur - 50.0 {
            self.apply_delay((want * 1e6) as i64);
        }
    }

    /// Floor of the driver's reported latency: drops apply immediately,
    /// rises only after [`LATENCY_FLOOR_HOLD`] so one jittery report
    /// cannot move the shared delay.
    fn smoothed_latency(&self, key: &str, ms: f64) -> f64 {
        const LATENCY_FLOOR_HOLD: Duration = Duration::from_secs(3);
        let mut m = self.latency_floor.lock().unwrap();
        let e = m.entry(key.to_string()).or_insert((ms, Instant::now()));
        // Follow drops instantly, rise only after a hold: one jittery report
        // (a Bluetooth buffer position) must not move the shared delay.
        if ms < e.0 || e.1.elapsed() >= LATENCY_FLOOR_HOLD {
            e.0 = ms;
            e.1 = Instant::now();
        }
        e.0
    }

    /// Auto shared delay on/off (on by default).
    pub fn set_auto_delay(&self, on: bool) {
        self.auto_delay.store(on, Ordering::Relaxed);
        if !on {
            self.apply_delay(self.base_delay_ns.load(Ordering::Relaxed));
            self.delay_reason.lock().unwrap().clear();
        }
    }

    /// The delay the user asked for (auto mode's minimum).
    pub fn base_delay_ns(&self) -> i64 {
        self.base_delay_ns.load(Ordering::Relaxed)
    }

    pub fn auto_delay(&self) -> bool {
        self.auto_delay.load(Ordering::Relaxed)
    }

    /// Which device forced the shared delay up, if any.
    pub fn delay_reason(&self) -> String {
        self.delay_reason.lock().unwrap().clone()
    }

    /// Stats of the sender's own speakers.
    pub fn local_stats(&self) -> Option<ReceiverStats> {
        self.shared.local_net.as_ref().map(|n| n.lock().unwrap().stats())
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

    /// Enable/disable the real-time trim servo (quiet periodic clicks keep
    /// every device's offset on target as its latency drifts).
    pub fn set_servo(&self, on: bool) {
        self.shared.servo.enabled.store(on, Ordering::Relaxed);
        if !on {
            self.shared.servo.state.lock().unwrap().error = None;
        }
    }

    pub fn servo_enabled(&self) -> bool {
        self.shared.servo.enabled.load(Ordering::Relaxed)
    }

    pub fn servo_status(&self) -> ServoStatus {
        let s = self.shared.servo.state.lock().unwrap();
        ServoStatus {
            enabled: self.servo_enabled(),
            last_round_ago_s: s.last_round.map(|t| t.elapsed().as_secs_f64()),
            devices: s.devices.iter().map(|d| ServoDeviceStatus {
                name: d.name.clone(),
                residual_ms: d.residual_ms,
                spread_ms: d.spread_ms,
                trim_ms: d.trim_ms,
                recalibrate: d.big_rounds >= 2,
            }).collect(),
            error: s.error.clone(),
        }
    }

    /// Set the shared delay (in auto mode: the minimum; slow devices may
    /// raise it). Every device re-seeks once.
    pub fn set_target_delay_ns(&self, ns: i64) {
        self.base_delay_ns.store(ns, Ordering::Relaxed);
        if self.auto_delay.load(Ordering::Relaxed) {
            self.adapt_delay();
            if self.target_delay_ns() != ns && self.delay_reason().is_empty() {
                self.apply_delay(ns);
            }
        } else {
            self.apply_delay(ns);
        }
    }

    fn apply_delay(&self, ns: i64) {
        self.shared.target_delay_ns.store(ns, Ordering::Relaxed);
        if let Some(n) = &self.shared.local_net {
            n.lock().unwrap().set_target_delay_ns(ns);
        }
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        welcome(&self.shared, &mut out);
        for (addr, p) in self.shared.peers.lock().unwrap().iter().filter(|(_, p)| p.subscribed) {
            p.sealer.seal(&out, &mut sealed);
            let _ = self.socket.send_to(&sealed, addr);
        }
    }

    /// Measure each device's real acoustic delay with a microphone and set
    /// offsets so everything is heard at once. Blocks while the mic records.
    /// The device with the largest delay becomes the reference (offset 0).
    pub fn run_calibration(&self, devices: &[CalibrationDevice], mic: Option<&str>) -> Result<Vec<CalibrationOutcome>, Error> {
        let results = self.measure_isolated(devices, mic)?;

        // Align to the slowest measured device.
        let max_delay = results.iter().map(|(_, d, _)| *d).filter(|d| d.is_finite()).fold(f64::MIN, f64::max);
        let mut out = Vec::new();
        for (dev, delay, spread) in results {
            if !delay.is_finite() {
                out.push(CalibrationOutcome {
                    name: dev.name.clone(),
                    addr: dev.addr,
                    measured_delay_ms: 0.0,
                    offset_ms: 0.0,
                    status: "not heard (check the microphone and that this device is playing)".into(),
                    spread_ms: 0.0,
                });
                continue;
            }
            let offset_ms = (max_delay - delay) * 1e3;
            let offset_ns = (offset_ms * 1e6).round() as i64;
            match dev.addr {
                None => self.set_local_offset_ns(offset_ns),
                Some(a) => self.set_peer_offset_ns(a, offset_ns)?,
            }
            out.push(CalibrationOutcome {
                name: dev.name.clone(),
                addr: dev.addr,
                measured_delay_ms: delay * 1e3,
                offset_ms,
                status: "ok".into(),
                spread_ms: spread * 1e3,
            });
        }
        Ok(out)
    }

    /// Re-measure with the offsets already applied: the returned delay IS
    /// the residual error (≈ 0 when calibration worked; a large residual
    /// means the device's latency changed — e.g. a Bluetooth codec
    /// re-buffered — and calibration should be redone). Nothing is changed.
    pub fn verify_calibration(&self, devices: &[CalibrationDevice], mic: Option<&str>) -> Result<Vec<CalibrationOutcome>, Error> {
        let results = self.measure_isolated(devices, mic)?;
        Ok(results
            .into_iter()
            .map(|(dev, delay, spread)| CalibrationOutcome {
                name: dev.name.clone(),
                addr: dev.addr,
                measured_delay_ms: delay * 1e3,
                offset_ms: 0.0,
                status: if delay.is_finite() { "ok" } else { "not heard (check the microphone and that this device is playing)" }.into(),
                spread_ms: spread * 1e3,
            })
            .collect())
    }

    /// The measurement half of calibration/verification: refresh the shared
    /// delay, mute everything, measure each device in turn with boosted OS
    /// volumes, restore everything (even on error). Returns per-device
    /// (delay, spread) in seconds.
    fn measure_isolated(&self, devices: &[CalibrationDevice], mic: Option<&str>) -> Result<Vec<(CalibrationDevice, f64, f64)>, Error> {
        const CLICKS: usize = 6;
        const LEAD_NS: i64 = 300_000_000;

        // A device that just joined may not have raised the shared delay
        // yet (auto delay ticks, and its first measurement would be
        // scheduled against a delay too small for its real latency,
        // starving its buffer mid-train). Refresh it from the latest
        // reports before scheduling anything.
        if self.auto_delay() {
            self.adapt_delay();
        }

        // Remember current volumes (and offsets) to restore afterwards.
        let local_vol = self.local_volume();
        let peer_vols: Vec<(SocketAddr, Option<(f32, bool)>)> = self
            .shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(a, p)| (*a, p.report.as_ref().map(|r| (r.volume, r.muted))))
            .collect();

        // Mute everything.
        self.set_local_volume(0.0, true);
        for (a, _) in &peer_vols {
            let _ = self.set_peer_volume(*a, 0.0, true);
        }

        // Raise every device's OS volume to 100 % so quiet or distant
        // speakers still reach the microphone (Crossfeed's own gain is muted
        // above, so nothing gets louder until a device is measured). Sent
        // twice: it is a single UDP datagram.
        let local_boost = self
            .local_output_name()
            .map(|n| if n.is_empty() { crossfeed_audio::default_output_name().unwrap_or_default() } else { n })
            .and_then(|n| crossfeed_audio::sysvol::boost(&n));
        for _ in 0..2 {
            for (a, _) in &peer_vols {
                let _ = self.set_peer_sys_boost(*a, true);
            }
        }
        std::thread::sleep(Duration::from_millis(200));

        // Measure each device in turn. Volumes are restored no matter how
        // this returns (e.g. no microphone).
        let measured = self.measure_devices(devices, CLICKS, LEAD_NS, mic);

        // Restore OS volumes, then Crossfeed volumes.
        for _ in 0..2 {
            for (a, _) in &peer_vols {
                let _ = self.set_peer_sys_boost(*a, false);
            }
        }
        if let Some(saved) = local_boost {
            saved.restore();
        }
        if let Some((v, m)) = local_vol {
            self.set_local_volume(v, m);
        }
        for (a, v) in &peer_vols {
            if let Some((vol, m)) = v {
                let _ = self.set_peer_volume(*a, *vol, *m);
            }
        }

        measured
    }

    /// The output link type of a device (its receiver's latest report, or the
    /// local output's driver).
    fn device_transport(&self, dev: &CalibrationDevice) -> Transport {
        match dev.addr {
            None => self.local_output_info().map(|(t, _)| t).unwrap_or_default(),
            Some(addr) => self
                .shared
                .peers
                .lock()
                .unwrap()
                .get(&addr)
                .and_then(|p| p.report.as_ref())
                .map(|r| Transport::from_u8(r.transport))
                .unwrap_or_default(),
        }
    }

    /// Play the click train through one device at a time and listen. Every
    /// other device is (re)muted for each measurement, the train is fed in
    /// real time so the clicks are actually playing while the mic records,
    /// and detection runs at the microphone's own sample rate.
    ///
    /// Wireless links (Bluetooth, AirPlay) get more clicks and a repeat
    /// measurement: codec smearing and link blips make a single round
    /// unreliable. Two rounds must agree within 2 ms, else a third is taken
    /// and the median wins.
    fn measure_devices(
        &self,
        devices: &[CalibrationDevice],
        clicks: usize,
        lead_ns: i64,
        mic: Option<&str>,
    ) -> Result<Vec<(CalibrationDevice, f64, f64)>, Error> {
        /// Wireless rounds must agree to this (seconds) or a third runs.
        const WIRELESS_AGREE_S: f64 = 0.002;
        let mut results = Vec::new();
        for dev in devices {
            // Unmute only this device (everything else stays silent).
            // Sent twice: each is a single UDP datagram, and a lost one
            // would leave the device silent for its whole measurement.
            match dev.addr {
                None => {
                    self.set_local_volume(1.0, false);
                    self.set_local_volume(1.0, false);
                }
                Some(a) => {
                    let _ = self.set_peer_volume(a, 1.0, false);
                    let _ = self.set_peer_volume(a, 1.0, false);
                }
            }
            std::thread::sleep(Duration::from_millis(150));

            let wireless = self.device_transport(dev).is_wireless();
            let clicks = if wireless { clicks.max(8) } else { clicks };
            let mut m = self.measure_one(dev, clicks, lead_ns, mic)?;
            if wireless && m.0.is_finite() {
                let m2 = self.measure_one(dev, clicks, lead_ns, mic)?;
                if m2.0.is_finite() {
                    if (m.0 - m2.0).abs() <= WIRELESS_AGREE_S {
                        // Agreement: average, and fold the round difference
                        // into the reported spread (it bounds the error).
                        m = ((m.0 + m2.0) / 2.0, m.1.max(m2.1) + (m.0 - m2.0).abs() / 2.0);
                    } else {
                        let m3 = self.measure_one(dev, clicks, lead_ns, mic)?;
                        let mut ds: Vec<f64> = [m.0, m2.0, m3.0].into_iter().filter(|d| d.is_finite()).collect();
                        ds.sort_by(f64::total_cmp);
                        let spread = m.1.max(m2.1).max(m3.1) + (ds[ds.len() - 1] - ds[0]) / 2.0;
                        m = (ds[ds.len() / 2], spread);
                    }
                }
            }
            results.push((dev.clone(), m.0, m.1));

            // Mute this device again before measuring the next one.
            match dev.addr {
                None => self.set_local_volume(0.0, true),
                Some(a) => {
                    let _ = self.set_peer_volume(a, 0.0, true);
                }
            }
        }
        Ok(results)
    }

    /// One measurement round: play the click train through `dev` while the
    /// microphone records, return the measured `(delay, spread)` in seconds
    /// (NaN delay when the clicks were not heard).
    fn measure_one(&self, dev: &CalibrationDevice, clicks: usize, lead_ns: i64, mic: Option<&str>) -> Result<(f64, f64), Error> {
        use crossfeed_core::calibrate;
        let rate = self.shared.rate;
        let channels = self.shared.channels as usize;
        let (offset_ns, adaptive_ns) = match dev.addr {
            None => (
                self.shared.local_offset_ns.load(Ordering::Relaxed),
                self.shared
                    .local_net
                    .as_ref()
                    .map(|n| (n.lock().unwrap().stats().adaptive_delay_ms * 1e6) as i64)
                    .unwrap_or(0),
            ),
            Some(addr) => {
                let peers = self.shared.peers.lock().unwrap();
                let r = peers.get(&addr).and_then(|p| p.report.as_ref());
                (
                    r.map(|r| r.user_offset_ms as f64 * 1e6).unwrap_or(0.0) as i64,
                    r.map(|r| r.adaptive_delay_ms as f64 * 1e6).unwrap_or(0.0) as i64,
                )
            }
        };
        let target_delay_ns = self.shared.target_delay_ns.load(Ordering::Relaxed);

        // Record long enough for the whole train to arrive: it is only
        // heard after the lead, the shared delay (raised for Bluetooth),
        // any positive trim, the receiver's adaptive network headroom and
        // up to a click interval of extra latency.
        let scheduled_s = (lead_ns + target_delay_ns + offset_ns.max(0) + adaptive_ns.max(0)) as f64 / 1e9;
        let mic_duration = Duration::from_secs_f64(scheduled_s + (clicks as f64 + 1.0) * calibrate::CLICK_INTERVAL_S + 0.5);

        // Schedule the train first, then start the microphone: the
        // clicks must be playing while the mic is recording. The train
        // is mono; the stream is interleaved, so copy it to every channel
        // (fed as-is it would play at `channels`× speed and pitch).
        let (cal_tx, cal_rx) = capture_channel(rate, channels);
        let first_capture_ns = now_ns() + lead_ns;
        *self.shared.calibration_source.lock().unwrap() = Some((cal_rx, false));
        let train: Vec<f32> = calibrate::click_train(rate, clicks)
            .into_iter()
            .flat_map(|v| std::iter::repeat(v).take(channels))
            .collect();
        let feeder = std::thread::Builder::new()
            .name("cf-cal-feed".into())
            .spawn(move || feed_clicks(rate, channels, &train, first_capture_ns, cal_tx))
            .map_err(|e| Box::new(e) as Error)?;
        let mic_res = crossfeed_audio::mic::capture_from(mic, mic_duration);
        self.shared.calibration_source.lock().unwrap().take();
        let _ = feeder.join();
        let mic = mic_res?;
        // Scheduler target = capture + shared_delay + offset. The
        // microphone may run at a different rate than the engine, so
        // both the template and the expected position use its rate.
        let mic_rate = mic.sample_rate;
        let expected_first_ns = first_capture_ns + target_delay_ns + offset_ns + adaptive_ns;
        let expected_first = (expected_first_ns - mic.start_ns) as f64 * mic_rate as f64 / 1e9;
        let template = calibrate::click_template(mic_rate);
        Ok(calibrate::detect_delay(&mic.samples, mic_rate, &template, expected_first, clicks).unwrap_or((f64::NAN, 0.0)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servo_correction_math() {
        // Dead zone: tiny residuals are not chased.
        assert_eq!(servo_correction(0.5, 0.0, false), None);
        assert_eq!(servo_correction(-0.9, 0.0, false), None);
        // Late device → negative trim (plays earlier), 35% of the residual
        // (within the per-step clamp).
        let d = servo_correction(1.2, 0.0, false).unwrap();
        assert!((d - (-0.42)).abs() < 1e-9);
        // Early device → positive trim.
        let d = servo_correction(-1.2, 0.0, false).unwrap();
        assert!((d - 0.42).abs() < 1e-9);
        // Per-step clamp: large residuals move at most 0.5 ms per round.
        assert_eq!(servo_correction(100.0, 0.0, false), Some(-0.5));
        // Total clamp near the cap: only the remainder fits.
        let d = servo_correction(-100.0, 29.9, false).unwrap();
        assert!((d - (30.0 - 29.9)).abs() < 1e-9);
        // At the cap nothing moves.
        assert_eq!(servo_correction(-100.0, 30.0, false), None);
        // Wireless links get more authority: a Bluetooth re-buffer of
        // 100+ ms must be converged on, at up to 2 ms per round.
        assert_eq!(servo_correction(100.0, 0.0, true), Some(-2.0));
        assert_eq!(servo_correction(-600.0, 0.0, true), Some(2.0));
        let d = servo_correction(-600.0, 149.5, true).unwrap();
        assert!((d - 0.5).abs() < 1e-9);
        assert_eq!(servo_correction(-600.0, 150.0, true), None);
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
