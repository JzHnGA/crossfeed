//! Crossfeed UDP wire format (version 1). All integers little-endian.
//!
//! ```text
//! common   magic "CF" (2) | version u8 | kind u8 | session u32
//! audio    seq u32 | first_sample u64 | pts_ns i64 | sample_rate u32
//!          | channels u8 | codec u8 | frames u16 | payload
//! clockreq id u32 | t1 i64
//! clockrsp id u32 | t1 i64 | t2 i64 | t3 i64
//! ```
//!
//! `first_sample` is the stream position (frames since the stream started) of
//! the first frame in the packet, so the receiver can place packets that
//! arrive out of order or after a loss. `pts_ns` is the sender-clock capture
//! time of that frame.

use std::fmt;

pub const MAGIC: [u8; 2] = *b"CF";
pub const VERSION: u8 = 1;
pub const COMMON_LEN: usize = 8;
pub const AUDIO_HEADER_LEN: usize = COMMON_LEN + 28;
/// Keep datagrams under a 1500-byte Ethernet MTU (minus IP/UDP headers).
pub const MAX_DATAGRAM: usize = 1472;

const KIND_AUDIO: u8 = 1;
const KIND_CLOCK_REQ: u8 = 2;
const KIND_CLOCK_RSP: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    /// 16-bit PCM with TPDF dither.
    PcmS16 = 0,
    /// 32-bit float PCM.
    PcmF32 = 1,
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
        ] {
            m.encode(&mut buf);
            assert_eq!(Message::decode(&buf).unwrap(), m);
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(Message::decode(b"XX\x01\x01\0\0\0\0"), Err(DecodeError::BadMagic));
        assert_eq!(Message::decode(b"CF"), Err(DecodeError::TooShort));
        let mut buf = Vec::new();
        Message::Audio(pkt(Codec::PcmS16)).encode(&mut buf);
        buf.pop();
        assert!(matches!(Message::decode(&buf), Err(DecodeError::LengthMismatch { .. })));
    }
}
