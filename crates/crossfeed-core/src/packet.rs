//! Crossfeed UDP wire format (version 7). All integers little-endian.
//!
//! ```text
//! common    magic "CF" (2) | version u8 | kind u8 | session u32
//! audio     seq u32 | first_sample u64 | pts_ns i64 | sample_rate u32
//!           | channels u8 | codec u8 | frames u16 | payload
//! clockreq  id u32 | t1 i64
//! clockrsp  id u32 | t1 i64 | t2 i64 | t3 i64
//! subscribe name_len u8 | name (UTF-8, ≤ 63 bytes)      receiver → sender, 1 Hz
//! welcome   sample_rate u32 | channels u8 | target_delay_ns i64   sender → receiver
//! leave     (empty)                                       receiver → sender
//! report    see [`Report`]                                receiver → sender, 5 Hz
//! nack      count u8 | seq u32 × count (≤ 64)              receiver → sender: resend these
//! setoffset offset_ns i64                                   sender → receiver: manual trim
//! setvolume volume f32 | muted u8                           sender → receiver: output level
//! setchannel channel u8 (see [`Channel`])                   sender → receiver: which channel to play
//! sysboost  on u8                                           sender → receiver: OS volume to 100 % (1) / restore (0), for calibration
//! layout    version u32 | len u16 | JSON (≤ 1200 B)          both ways: shared room layout (sender's copy wins)
//! pairreq   nonce u64 | name_len u8 | name | spake (33 B)   receiver → sender, plaintext
//! pairrsp   nonce u64 | spake (33 B) | confirm (32 B)       sender → receiver, plaintext
//! pairrej   nonce u64 | reason u8                           sender → receiver, plaintext
//! sealed    counter u64 | ChaCha20-Poly1305(inner datagram) every other message once paired
//! ```
//!
//! Only the three pairing messages travel in plaintext; everything else is
//! wrapped in `sealed` by `crossfeed-net` (the session field of a sealed
//! datagram is 0 and the common header is the AEAD's associated data).
//!
//! ```text
//! ```
//!
//! Subscribe doubles as the keepalive; a sender drops receivers it has not
//! heard from for 3 s.
//!
//! `first_sample` is the stream position (frames since the stream started) of
//! the first frame in the packet, so the receiver can place packets that
//! arrive out of order or after a loss. `pts_ns` is the sender-clock capture
//! time of that frame.

use std::fmt;

pub const MAGIC: [u8; 2] = *b"CF";
pub const VERSION: u8 = 7;
pub const COMMON_LEN: usize = 8;
pub const AUDIO_HEADER_LEN: usize = COMMON_LEN + 28;
/// Keep datagrams under a 1500-byte Ethernet MTU (minus IP/UDP headers).
pub const MAX_DATAGRAM: usize = 1472;

const KIND_AUDIO: u8 = 1;
const KIND_CLOCK_REQ: u8 = 2;
const KIND_CLOCK_RSP: u8 = 3;
const KIND_SUBSCRIBE: u8 = 4;
const KIND_WELCOME: u8 = 5;
const KIND_LEAVE: u8 = 6;
const KIND_REPORT: u8 = 7;
const KIND_NACK: u8 = 8;
/// Authenticated-encrypted wrapper; handled by `crossfeed-net`.
pub const KIND_SEALED: u8 = 9;
const KIND_SET_OFFSET: u8 = 10;
const KIND_PAIR_REQ: u8 = 11;
const KIND_PAIR_RSP: u8 = 12;
const KIND_PAIR_REJ: u8 = 13;

/// Why a sender refused to pair.
pub const REJECT_RATE_LIMIT: u8 = 1;

/// True if `buf` is a sealed (encrypted) Crossfeed datagram.
pub fn is_sealed(buf: &[u8]) -> bool {
    buf.len() >= COMMON_LEN && buf[0..2] == MAGIC && buf[2] == VERSION && buf[3] == KIND_SEALED
}
const REPORT_LEN: usize = 4 * 7 + 8 * 4 + 4 + 1 + 8 * 2 + 4 + 1 + crate::spectrum::BANDS + 1 + 4 + 1 + 1;
const KIND_SET_VOLUME: u8 = 14;
const KIND_SET_CHANNEL: u8 = 15;
/// New kind, same protocol version: older receivers ignore it as unknown.
const KIND_SYS_BOOST: u8 = 16;
const KIND_LAYOUT: u8 = 17;
/// Largest layout document that still fits a sealed datagram.
pub const MAX_LAYOUT_BYTES: usize = 1200;
const KIND_GROUP: u8 = 18;
/// sender → receiver: 2×2 output matrix (room / surround mode).
const KIND_SET_MIX: u8 = 19;
/// sender → receiver: master volume as the device's OS output volume.
const KIND_SET_SYS_VOLUME: u8 = 20;
/// Devices per group digest: keeps the datagram under [`MAX_DATAGRAM`]
/// even with maximal names (a report is [`REPORT_LEN`] bytes, a name ≤ 64).
pub const GROUP_MAX_DEVICES: usize = 7;

/// Which part of the stereo stream a device plays (on all its speakers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Channel {
    #[default]
    Stereo = 0,
    Left = 1,
    Right = 2,
    Mono = 3,
    /// A free 2×2 matrix set with [`Message::SetMix`] (room surround mode).
    Mix = 4,
}

impl Channel {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Channel::Left,
            2 => Channel::Right,
            3 => Channel::Mono,
            4 => Channel::Mix,
            _ => Channel::Stereo,
        }
    }
}

/// Receiver health, sent back to the sender for its diagnostics view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub sync_error_us: f32,
    pub correction_ppm: f32,
    pub drift_ppm: f32,
    pub buffer_ms: f32,
    pub clock_jitter_us: f32,
    pub rtt_min_us: f32,
    pub user_offset_ms: f32,
    pub packets: u64,
    pub late_packets: u64,
    pub dropped_packets: u64,
    pub missing_frames: u64,
    pub resyncs: u32,
    /// [`crate::SyncState`] as u8.
    pub state: u8,
    /// Lost packets recovered by retransmission.
    pub recovered: u64,
    /// Lost packets that could not be recovered in time.
    pub abandoned: u64,
    /// Output volume, 0–1 (gain = volume²).
    pub volume: f32,
    pub muted: bool,
    /// Level spectrum of what this device is playing (see [`crate::spectrum`]).
    pub spectrum: crate::spectrum::Bands,
    pub channel: Channel,
    /// Output latency the device's driver reports, ms.
    pub output_latency_ms: f32,
    /// Adaptive network headroom the scheduler has added to the shared
    /// delay, ms. The sender folds this into calibration expectations;
    /// only the direct Report carries it (the Group relay strips it, so
    /// older receivers parse Group unchanged).
    pub adaptive_delay_ms: f32,
    /// Total shared delay this device asks the group for after a long
    /// network hole, ms (absolute; 0 = none). The sender raises the shared
    /// delay to cover it. Direct Report only, after `adaptive_delay_ms`;
    /// older receivers omit it (read as 0) and older senders ignore it.
    pub headroom_need_ms: f32,
    /// Output link type (`crossfeed_audio::Transport` as u8).
    pub transport: u8,
    /// Output device name (≤ 48 bytes).
    pub output: String,
}

/// A device together with its latest report: one entry of [`Message::Group`].
#[derive(Clone, Debug, PartialEq)]
pub struct GroupDevice {
    pub name: String,
    pub report: Report,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    /// 16-bit PCM with TPDF dither.
    PcmS16 = 0,
    /// 32-bit float PCM.
    PcmF32 = 1,
}

/// Append a [`Report`] in its fixed wire layout (see [`REPORT_LEN`]). With
/// `trailing_adaptive`, eight more bytes (adaptive_delay_ms, headroom_need_ms) follow the output
/// name; only the direct Report message carries them — the Group relay keeps
/// the old stride so older receivers still parse it.
fn encode_report_ex(out: &mut Vec<u8>, r: &Report, trailing_adaptive: bool) {
    for f in [r.sync_error_us, r.correction_ppm, r.drift_ppm, r.buffer_ms, r.clock_jitter_us, r.rtt_min_us, r.user_offset_ms] {
        out.extend_from_slice(&f.to_le_bytes());
    }
    for u in [r.packets, r.late_packets, r.dropped_packets, r.missing_frames] {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&r.resyncs.to_le_bytes());
    out.push(r.state);
    out.extend_from_slice(&r.recovered.to_le_bytes());
    out.extend_from_slice(&r.abandoned.to_le_bytes());
    out.extend_from_slice(&r.volume.to_le_bytes());
    out.push(r.muted as u8);
    out.extend_from_slice(&r.spectrum);
    out.push(r.channel as u8);
    out.extend_from_slice(&r.output_latency_ms.to_le_bytes());
    out.push(r.transport);
    let mut end = r.output.len().min(48);
    while !r.output.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8);
    out.extend_from_slice(&r.output.as_bytes()[..end]);
    if trailing_adaptive {
        out.extend_from_slice(&r.adaptive_delay_ms.to_le_bytes());
        out.extend_from_slice(&r.headroom_need_ms.to_le_bytes());
    }
}

/// Parse a [`Report`] whose first byte sits at `at`; `None` when truncated.
/// With `trailing_adaptive`, read the adaptive_delay_ms appended after the
/// output name (direct Report messages only — inside a Group the next
/// device's bytes follow immediately and are not an adaptive field).
fn decode_report_ex(buf: &[u8], at: usize, trailing_adaptive: bool) -> Option<Report> {
    if buf.len() < at + REPORT_LEN {
        return None;
    }
    let f = |i: usize| f32::from_le_bytes(u32_at(buf, at + 4 * i).to_le_bytes());
    let u = |i: usize| u64_at(buf, at + 28 + 8 * i);
    let out_len_at = at + 116;
    let n = *buf.get(out_len_at)? as usize;
    // Newer senders append adaptive_delay_ms after the output name; treat it
    // as absent (0) on shorter datagrams.
    let adaptive_at = out_len_at + 1 + n;
    let trailing_f32 = |at: usize| match trailing_adaptive.then(|| buf.get(at..at + 4)).flatten() {
        Some(b) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        None => 0.0,
    };
    let adaptive_delay_ms = trailing_f32(adaptive_at);
    // Newer still: the absolute headroom request follows it.
    let headroom_need_ms = trailing_f32(adaptive_at + 4);
    Some(Report {
        sync_error_us: f(0),
        correction_ppm: f(1),
        drift_ppm: f(2),
        buffer_ms: f(3),
        clock_jitter_us: f(4),
        rtt_min_us: f(5),
        user_offset_ms: f(6),
        packets: u(0),
        late_packets: u(1),
        dropped_packets: u(2),
        missing_frames: u(3),
        resyncs: u32_at(buf, at + 60),
        state: buf[at + 64],
        recovered: u64_at(buf, at + 65),
        abandoned: u64_at(buf, at + 73),
        volume: f32::from_le_bytes(u32_at(buf, at + 81).to_le_bytes()),
        muted: buf[at + 85] != 0,
        spectrum: {
            let mut b = [0u8; crate::spectrum::BANDS];
            b.copy_from_slice(&buf[at + 86..at + 86 + crate::spectrum::BANDS]);
            b
        },
        channel: Channel::from_u8(buf[at + 110]),
        output_latency_ms: f32::from_le_bytes(u32_at(buf, at + 111).to_le_bytes()),
        transport: buf[at + 115],
        output: String::from_utf8_lossy(buf.get(out_len_at + 1..out_len_at + 1 + n).unwrap_or(&[])).into_owned(),
        adaptive_delay_ms,
        headroom_need_ms,
    })
}

impl Codec {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            Codec::PcmS16 => 2,
            Codec::PcmF32 => 4,
        }
    }

    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Codec::PcmS16),
            1 => Some(Codec::PcmF32),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioPacket {
    pub session: u32,
    pub seq: u32,
    pub first_sample: u64,
    pub pts_ns: i64,
    pub sample_rate: u32,
    pub channels: u8,
    pub codec: Codec,
    /// Interleaved samples, `frames * channels` long.
    pub samples: Vec<f32>,
}

impl AudioPacket {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Audio(AudioPacket),
    ClockRequest { session: u32, id: u32, t1: i64 },
    ClockResponse { session: u32, id: u32, t1: i64, t2: i64, t3: i64 },
    Subscribe { name: String },
    Welcome { session: u32, sample_rate: u32, channels: u8, target_delay_ns: i64 },
    Leave,
    Report { session: u32, report: Report },
    Nack { session: u32, seqs: Vec<u32> },
    SetOffset { session: u32, offset_ns: i64 },
    SetVolume { session: u32, volume: f32, muted: bool },
    SetChannel { session: u32, channel: Channel },
    /// Play `[ll, lr, rl, rr]`: out_left = ll·L + lr·R, out_right = rl·L + rr·R.
    /// Receivers that predate it reject the unknown kind and keep playing.
    SetMix { session: u32, m: [f32; 4] },
    /// Calibration: raise the receiver's OS output volume to 100 % (`on`),
    /// or put it back as it was (`!on`).
    SysBoost { session: u32, on: bool },
    /// Master volume: set the receiver's OS output volume to `level`
    /// (0–1, unmuted). A device without an OS volume control applies it
    /// as gain instead. Receivers that predate it ignore the unknown kind.
    SetSysVolume { session: u32, level: f32 },
    /// The room layout (positions, listener, channel choices) as an opaque
    /// JSON document the apps understand. Sender → receiver: the current
    /// shared copy, `version` increasing with every change. Receiver →
    /// sender: an edit made on that device (`version` ignored).
    Layout { session: u32, version: u32, json: String },
    /// Sender → receivers: every paired device's latest report, relayed so
    /// each screen can show the whole group (state, sync error, spectrum,
    /// volume, trim) even though reports only travel receiver → sender.
    /// The sender's own speakers are not included: they are the sender.
    Group { session: u32, devices: Vec<GroupDevice> },
    PairRequest { nonce: u64, name: String, spake: Vec<u8> },
    PairResponse { nonce: u64, spake: Vec<u8>, confirm: [u8; 32] },
    PairReject { nonce: u64, reason: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownKind(u8),
    UnknownCodec(u8),
    LengthMismatch { expected: usize, got: usize },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::TooShort => write!(f, "datagram too short"),
            DecodeError::BadMagic => write!(f, "not a Crossfeed datagram"),
            DecodeError::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            DecodeError::UnknownKind(k) => write!(f, "unknown message kind {k}"),
            DecodeError::UnknownCodec(c) => write!(f, "unknown codec {c}"),
            DecodeError::LengthMismatch { expected, got } => {
                write!(f, "payload length {got}, expected {expected}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

fn put_common(out: &mut Vec<u8>, kind: u8, session: u32) {
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(kind);
    out.extend_from_slice(&session.to_le_bytes());
}

/// Hash used as a dither seed so encoding stays stateless and deterministic.
#[inline]
fn mix(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^ (x >> 33)
}

impl Message {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.clear();
        match self {
            Message::Audio(p) => {
                put_common(out, KIND_AUDIO, p.session);
                out.extend_from_slice(&p.seq.to_le_bytes());
                out.extend_from_slice(&p.first_sample.to_le_bytes());
                out.extend_from_slice(&p.pts_ns.to_le_bytes());
                out.extend_from_slice(&p.sample_rate.to_le_bytes());
                out.push(p.channels);
                out.push(p.codec as u8);
                out.extend_from_slice(&(p.frames() as u16).to_le_bytes());
                match p.codec {
                    Codec::PcmF32 => {
                        for s in &p.samples {
                            out.extend_from_slice(&s.to_le_bytes());
                        }
                    }
                    Codec::PcmS16 => {
                        let mut state = mix(p.first_sample ^ ((p.session as u64) << 40));
                        for &s in &p.samples {
                            // TPDF dither: sum of two uniform values, ±1 LSB.
                            state = mix(state);
                            let a = (state & 0xffff) as f32 / 65536.0;
                            let b = ((state >> 16) & 0xffff) as f32 / 65536.0;
                            let v = (s * 32767.0 + (a - b)).round().clamp(-32768.0, 32767.0) as i16;
                            out.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                }
            }
            Message::ClockRequest { session, id, t1 } => {
                put_common(out, KIND_CLOCK_REQ, *session);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&t1.to_le_bytes());
            }
            Message::ClockResponse { session, id, t1, t2, t3 } => {
                put_common(out, KIND_CLOCK_RSP, *session);
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&t1.to_le_bytes());
                out.extend_from_slice(&t2.to_le_bytes());
                out.extend_from_slice(&t3.to_le_bytes());
            }
            Message::Subscribe { name } => {
                put_common(out, KIND_SUBSCRIBE, 0);
                let mut end = name.len().min(63);
                while !name.is_char_boundary(end) {
                    end -= 1;
                }
                out.push(end as u8);
                out.extend_from_slice(&name.as_bytes()[..end]);
            }
            Message::Welcome { session, sample_rate, channels, target_delay_ns } => {
                put_common(out, KIND_WELCOME, *session);
                out.extend_from_slice(&sample_rate.to_le_bytes());
                out.push(*channels);
                out.extend_from_slice(&target_delay_ns.to_le_bytes());
            }
            Message::Leave => put_common(out, KIND_LEAVE, 0),
            Message::Report { session, report: r } => {
                put_common(out, KIND_REPORT, *session);
                encode_report_ex(out, r, true);
            }
            Message::SetChannel { session, channel } => {
                put_common(out, KIND_SET_CHANNEL, *session);
                out.push(*channel as u8);
            }
            Message::SetMix { session, m } => {
                put_common(out, KIND_SET_MIX, *session);
                for v in m {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            Message::SysBoost { session, on } => {
                put_common(out, KIND_SYS_BOOST, *session);
                out.push(*on as u8);
            }
            Message::SetSysVolume { session, level } => {
                put_common(out, KIND_SET_SYS_VOLUME, *session);
                out.extend_from_slice(&level.to_le_bytes());
            }
            Message::Layout { session, version, json } => {
                put_common(out, KIND_LAYOUT, *session);
                out.extend_from_slice(&version.to_le_bytes());
                let mut end = json.len().min(MAX_LAYOUT_BYTES);
                while !json.is_char_boundary(end) {
                    end -= 1;
                }
                out.extend_from_slice(&(end as u16).to_le_bytes());
                out.extend_from_slice(&json.as_bytes()[..end]);
            }
            Message::SetVolume { session, volume, muted } => {
                put_common(out, KIND_SET_VOLUME, *session);
                out.extend_from_slice(&volume.to_le_bytes());
                out.push(*muted as u8);
            }
            Message::SetOffset { session, offset_ns } => {
                put_common(out, KIND_SET_OFFSET, *session);
                out.extend_from_slice(&offset_ns.to_le_bytes());
            }
            Message::PairRequest { nonce, name, spake } => {
                put_common(out, KIND_PAIR_REQ, 0);
                out.extend_from_slice(&nonce.to_le_bytes());
                let mut end = name.len().min(63);
                while !name.is_char_boundary(end) {
                    end -= 1;
                }
                out.push(end as u8);
                out.extend_from_slice(&name.as_bytes()[..end]);
                out.push(spake.len().min(255) as u8);
                out.extend_from_slice(&spake[..spake.len().min(255)]);
            }
            Message::PairResponse { nonce, spake, confirm } => {
                put_common(out, KIND_PAIR_RSP, 0);
                out.extend_from_slice(&nonce.to_le_bytes());
                out.push(spake.len().min(255) as u8);
                out.extend_from_slice(&spake[..spake.len().min(255)]);
                out.extend_from_slice(confirm);
            }
            Message::PairReject { nonce, reason } => {
                put_common(out, KIND_PAIR_REJ, 0);
                out.extend_from_slice(&nonce.to_le_bytes());
                out.push(*reason);
            }
            Message::Nack { session, seqs } => {
                put_common(out, KIND_NACK, *session);
                let n = seqs.len().min(crate::loss::MAX_NACK);
                out.push(n as u8);
                for s in &seqs[..n] {
                    out.extend_from_slice(&s.to_le_bytes());
                }
            }
            Message::Group { session, devices } => {
                put_common(out, KIND_GROUP, *session);
                let n = devices.len().min(GROUP_MAX_DEVICES);
                out.push(n as u8);
                for d in &devices[..n] {
                    let mut end = d.name.len().min(63);
                    while !d.name.is_char_boundary(end) {
                        end -= 1;
                    }
                    out.push(end as u8);
                    out.extend_from_slice(&d.name.as_bytes()[..end]);
                    encode_report_ex(out, &d.report, false);
                }
            }
        }
    }

    pub fn decode(buf: &[u8]) -> Result<Message, DecodeError> {
        if buf.len() < COMMON_LEN {
            return Err(DecodeError::TooShort);
        }
        if buf[0..2] != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        if buf[2] != VERSION {
            return Err(DecodeError::UnsupportedVersion(buf[2]));
        }
        let kind = buf[3];
        let session = u32_at(buf, 4);
        match kind {
            KIND_AUDIO => {
                if buf.len() < AUDIO_HEADER_LEN {
                    return Err(DecodeError::TooShort);
                }
                let seq = u32_at(buf, 8);
                let first_sample = u64_at(buf, 12);
                let pts_ns = u64_at(buf, 20) as i64;
                let sample_rate = u32_at(buf, 28);
                let channels = buf[32];
                let codec = Codec::from_u8(buf[33]).ok_or(DecodeError::UnknownCodec(buf[33]))?;
                let frames = u16::from_le_bytes([buf[34], buf[35]]) as usize;
                let n = frames * channels as usize;
                let payload = &buf[AUDIO_HEADER_LEN..];
                let expected = n * codec.bytes_per_sample();
                if payload.len() != expected {
                    return Err(DecodeError::LengthMismatch { expected, got: payload.len() });
                }
                let samples = match codec {
                    Codec::PcmF32 => payload
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect(),
                    Codec::PcmS16 => payload
                        .chunks_exact(2)
                        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                        .collect(),
                };
                Ok(Message::Audio(AudioPacket {
                    session,
                    seq,
                    first_sample,
                    pts_ns,
                    sample_rate,
                    channels,
                    codec,
                    samples,
                }))
            }
            KIND_CLOCK_REQ => {
                if buf.len() < COMMON_LEN + 12 {
                    return Err(DecodeError::TooShort);
                }
                Ok(Message::ClockRequest { session, id: u32_at(buf, 8), t1: u64_at(buf, 12) as i64 })
            }
            KIND_CLOCK_RSP => {
                if buf.len() < COMMON_LEN + 28 {
                    return Err(DecodeError::TooShort);
                }
                Ok(Message::ClockResponse {
                    session,
                    id: u32_at(buf, 8),
                    t1: u64_at(buf, 12) as i64,
                    t2: u64_at(buf, 20) as i64,
                    t3: u64_at(buf, 28) as i64,
                })
            }
            KIND_SUBSCRIBE => {
                let len = *buf.get(8).ok_or(DecodeError::TooShort)? as usize;
                let bytes = buf.get(9..9 + len).ok_or(DecodeError::TooShort)?;
                Ok(Message::Subscribe { name: String::from_utf8_lossy(bytes).into_owned() })
            }
            KIND_WELCOME => {
                if buf.len() < COMMON_LEN + 13 {
                    return Err(DecodeError::TooShort);
                }
                Ok(Message::Welcome {
                    session,
                    sample_rate: u32_at(buf, 8),
                    channels: buf[12],
                    target_delay_ns: u64_at(buf, 13) as i64,
                })
            }
            KIND_LEAVE => Ok(Message::Leave),
            KIND_REPORT => {
                let report = decode_report_ex(buf, 8, true).ok_or(DecodeError::TooShort)?;
                Ok(Message::Report { session, report })
            }
            KIND_GROUP => {
                let n = *buf.get(8).ok_or(DecodeError::TooShort)? as usize;
                let mut devices = Vec::with_capacity(n);
                let mut at = 9;
                for _ in 0..n {
                    let nl = *buf.get(at).ok_or(DecodeError::TooShort)? as usize;
                    let name = buf.get(at + 1..at + 1 + nl).ok_or(DecodeError::TooShort)?;
                    let name = String::from_utf8_lossy(name).into_owned();
                    let rep_at = at + 1 + nl;
                    let report = decode_report_ex(buf, rep_at, false).ok_or(DecodeError::TooShort)?;
                    devices.push(GroupDevice { name, report });
                    // Past the fixed report plus its output string.
                    let out_len = *buf.get(rep_at + REPORT_LEN - 1).ok_or(DecodeError::TooShort)? as usize;
                    at = rep_at + REPORT_LEN + out_len;
                }
                Ok(Message::Group { session, devices })
            }
            KIND_SET_CHANNEL => {
                let c = *buf.get(8).ok_or(DecodeError::TooShort)?;
                Ok(Message::SetChannel { session, channel: Channel::from_u8(c) })
            }
            KIND_SET_MIX => {
                if buf.len() < COMMON_LEN + 16 {
                    return Err(DecodeError::TooShort);
                }
                let m = core::array::from_fn(|i| f32::from_bits(u32_at(buf, 8 + 4 * i)));
                Ok(Message::SetMix { session, m })
            }
            KIND_SYS_BOOST => {
                let on = *buf.get(8).ok_or(DecodeError::TooShort)?;
                Ok(Message::SysBoost { session, on: on != 0 })
            }
            KIND_SET_SYS_VOLUME => {
                if buf.len() < COMMON_LEN + 4 {
                    return Err(DecodeError::TooShort);
                }
                Ok(Message::SetSysVolume { session, level: f32::from_bits(u32_at(buf, 8)) })
            }
            KIND_LAYOUT => {
                if buf.len() < COMMON_LEN + 6 {
                    return Err(DecodeError::TooShort);
                }
                let version = u32_at(buf, 8);
                let len = u16::from_le_bytes([buf[12], buf[13]]) as usize;
                let body = buf.get(14..14 + len).ok_or(DecodeError::TooShort)?;
                Ok(Message::Layout { session, version, json: String::from_utf8_lossy(body).into_owned() })
            }
            KIND_SET_VOLUME => {
                if buf.len() < COMMON_LEN + 5 {
                    return Err(DecodeError::TooShort);
                }
                Ok(Message::SetVolume { session, volume: f32::from_le_bytes(u32_at(buf, 8).to_le_bytes()), muted: buf[12] != 0 })
            }
            KIND_SET_OFFSET => {
                if buf.len() < COMMON_LEN + 8 {
                    return Err(DecodeError::TooShort);
                }
                Ok(Message::SetOffset { session, offset_ns: u64_at(buf, 8) as i64 })
            }
            KIND_PAIR_REQ => {
                let nonce = u64_at(buf.get(..16).ok_or(DecodeError::TooShort)?, 8);
                let nl = *buf.get(16).ok_or(DecodeError::TooShort)? as usize;
                let name = buf.get(17..17 + nl).ok_or(DecodeError::TooShort)?;
                let sl = *buf.get(17 + nl).ok_or(DecodeError::TooShort)? as usize;
                let spake = buf.get(18 + nl..18 + nl + sl).ok_or(DecodeError::TooShort)?;
                Ok(Message::PairRequest { nonce, name: String::from_utf8_lossy(name).into_owned(), spake: spake.to_vec() })
            }
            KIND_PAIR_RSP => {
                let nonce = u64_at(buf.get(..16).ok_or(DecodeError::TooShort)?, 8);
                let sl = *buf.get(16).ok_or(DecodeError::TooShort)? as usize;
                let spake = buf.get(17..17 + sl).ok_or(DecodeError::TooShort)?;
                let c = buf.get(17 + sl..17 + sl + 32).ok_or(DecodeError::TooShort)?;
                let mut confirm = [0u8; 32];
                confirm.copy_from_slice(c);
                Ok(Message::PairResponse { nonce, spake: spake.to_vec(), confirm })
            }
            KIND_PAIR_REJ => {
                let nonce = u64_at(buf.get(..16).ok_or(DecodeError::TooShort)?, 8);
                Ok(Message::PairReject { nonce, reason: *buf.get(16).ok_or(DecodeError::TooShort)? })
            }
            KIND_NACK => {
                let n = *buf.get(8).ok_or(DecodeError::TooShort)? as usize;
                let body = buf.get(9..9 + 4 * n).ok_or(DecodeError::TooShort)?;
                Ok(Message::Nack { session, seqs: body.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() })
            }
            k => Err(DecodeError::UnknownKind(k)),
        }
    }
}

#[inline]
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

#[inline]
fn u64_at(b: &[u8], i: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[i..i + 8]);
    u64::from_le_bytes(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(codec: Codec) -> AudioPacket {
        AudioPacket {
            session: 0xdead_beef,
            seq: 42,
            first_sample: 1 << 40,
            pts_ns: -123_456_789,
            sample_rate: 48_000,
            channels: 2,
            codec,
            samples: (0..340).map(|i| ((i as f32) * 0.01).sin() * 0.8).collect(),
        }
    }

    #[test]
    fn f32_roundtrip_is_exact() {
        let m = Message::Audio(pkt(Codec::PcmF32));
        let mut buf = Vec::new();
        m.encode(&mut buf);
        assert!(buf.len() <= MAX_DATAGRAM);
        assert_eq!(Message::decode(&buf).unwrap(), m);
    }

    #[test]
    fn s16_roundtrip_within_dither() {
        let p = pkt(Codec::PcmS16);
        let mut buf = Vec::new();
        Message::Audio(p.clone()).encode(&mut buf);
        let Message::Audio(d) = Message::decode(&buf).unwrap() else { panic!() };
        assert_eq!(d.first_sample, p.first_sample);
        assert_eq!(d.pts_ns, p.pts_ns);
        for (a, b) in p.samples.iter().zip(&d.samples) {
            assert!((a - b).abs() < 3.0 / 32768.0);
        }
    }

    #[test]
    fn clock_messages_roundtrip() {
        let mut buf = Vec::new();
        for m in [
            Message::ClockRequest { session: 1, id: 9, t1: i64::MAX - 5 },
            Message::ClockResponse { session: 1, id: 9, t1: 1, t2: -2, t3: 3 },
            Message::Subscribe { name: "kitchen-ipad 厨房".into() },
            Message::Welcome { session: 7, sample_rate: 44_100, channels: 2, target_delay_ns: 150_000_000 },
            Message::Leave,
            Message::Report {
                session: 7,
                report: Report {
                    sync_error_us: -3.5,
                    correction_ppm: 12.0,
                    drift_ppm: 41.25,
                    buffer_ms: 120.0,
                    clock_jitter_us: 8.0,
                    rtt_min_us: 900.0,
                    user_offset_ms: -4.2,
                    packets: 1 << 33,
                    late_packets: 2,
                    dropped_packets: 3,
                    missing_frames: 4,
                    resyncs: 5,
                    state: 3,
                    recovered: 6,
                    abandoned: 7,
                    volume: 0.8,
                    muted: true,
                    spectrum: core::array::from_fn(|i| i as u8 * 10),
                    channel: Channel::Right,
                    output_latency_ms: 182.5,
                    transport: 2,
                    output: "Jack’s AirPods Pro".into(),
                    adaptive_delay_ms: 42.5,
                    headroom_need_ms: 330.0,
                },
            },
            Message::Nack { session: 7, seqs: vec![1, u32::MAX, 42] },
            Message::SetOffset { session: 7, offset_ns: -4_200_000 },
            Message::SetVolume { session: 7, volume: 0.35, muted: false },
            Message::SetChannel { session: 7, channel: Channel::Left },
            Message::SetChannel { session: 7, channel: Channel::Mix },
            Message::SetMix { session: 7, m: [0.8, -0.25, 0.0, 1.0] },
            Message::SysBoost { session: 7, on: true },
            Message::SysBoost { session: 7, on: false },
            Message::SetSysVolume { session: 7, level: 0.65 },
            Message::Layout { session: 7, version: 42, json: r#"{"pos":{"客厅":{"x":0.5,"y":0.25}}}"#.into() },
            Message::Group {
                session: 7,
                devices: vec![
                    GroupDevice {
                        name: "kitchen-ipad 厨房".into(),
                        report: Report { drift_ppm: -3.0, state: 3, output: "iPad speakers".into(), ..Default::default() },
                    },
                    GroupDevice { name: "studio-mac".into(), report: Report::default() },
                ],
            },
            Message::PairRequest { nonce: u64::MAX - 3, name: "客厅 pc".into(), spake: vec![9; 33] },
            Message::PairResponse { nonce: 5, spake: vec![1; 33], confirm: [7; 32] },
            Message::PairReject { nonce: 5, reason: REJECT_RATE_LIMIT },
        ] {
            m.encode(&mut buf);
            assert_eq!(Message::decode(&buf).unwrap(), m);
        }
    }

    /// A Report from a receiver that predates `headroom_need_ms` (or
    /// `adaptive_delay_ms`) still decodes, with the missing fields as 0.
    #[test]
    fn report_without_trailing_fields_decodes() {
        let r = Report { adaptive_delay_ms: 12.0, headroom_need_ms: 340.0, output: "spk".into(), ..Default::default() };
        let mut buf = Vec::new();
        Message::Report { session: 7, report: r.clone() }.encode(&mut buf);
        for (cut, adaptive, need) in [(4, 12.0, 0.0), (8, 0.0, 0.0)] {
            let short = &buf[..buf.len() - cut];
            let Ok(Message::Report { report, .. }) = Message::decode(short) else { panic!("decode with {cut} bytes cut") };
            assert_eq!((report.adaptive_delay_ms, report.headroom_need_ms), (adaptive, need));
            assert_eq!(report.output, "spk");
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(Message::decode(b"XX\x07\x01\0\0\0\0"), Err(DecodeError::BadMagic));
        assert_eq!(Message::decode(b"CF\x06\x01\0\0\0\0"), Err(DecodeError::UnsupportedVersion(6)));
        assert_eq!(Message::decode(b"CF"), Err(DecodeError::TooShort));
        let mut buf = Vec::new();
        Message::Audio(pkt(Codec::PcmS16)).encode(&mut buf);
        buf.pop();
        assert!(matches!(Message::decode(&buf), Err(DecodeError::LengthMismatch { .. })));
    }
}
