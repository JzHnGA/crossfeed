//! Packetiser for captured audio.
//!
//! Capture callbacks deliver variable-sized blocks with a timestamp for their
//! first frame. The sender re-blocks them into fixed-size packets and stamps
//! each packet with the capture time of its first frame.

use crate::packet::{AudioPacket, Codec};

#[derive(Clone, Debug)]
pub struct Sender {
    session: u32,
    sample_rate: u32,
    channels: u8,
    codec: Codec,
    frames_per_packet: usize,
    seq: u32,
    next_sample: u64,
    pending: Vec<f32>,
    /// Capture time of the first pending frame.
    pending_pts: f64,
    ns_per_frame: f64,
}

impl Sender {
    /// Default packet size: 5 ms (240 frames at 48 kHz).
    pub fn new(session: u32, sample_rate: u32, channels: u8, codec: Codec) -> Self {
        Self::with_packet_frames(session, sample_rate, channels, codec, (sample_rate / 200) as usize)
    }

    pub fn with_packet_frames(session: u32, sample_rate: u32, channels: u8, codec: Codec, frames_per_packet: usize) -> Self {
        let max_frames = (crate::packet::MAX_DATAGRAM - crate::packet::AUDIO_HEADER_LEN)
            / (channels as usize * codec.bytes_per_sample());
        let frames_per_packet = frames_per_packet.clamp(1, max_frames);
        Self {
            session,
            sample_rate,
            channels,
            codec,
            frames_per_packet,
            seq: 0,
            next_sample: 0,
            pending: Vec::with_capacity(frames_per_packet * channels as usize * 2),
            pending_pts: 0.0,
            ns_per_frame: 1e9 / sample_rate as f64,
        }
    }

    pub fn session(&self) -> u32 {
        self.session
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u8 {
        self.channels
    }

    /// Stream position of the next frame to be captured.
    pub fn position(&self) -> u64 {
        self.next_sample + (self.pending.len() / self.channels as usize) as u64
    }

    /// Add a captured block. `capture_ns` is the sender-clock time at which
    /// the block's first frame was captured. Completed packets are appended
    /// to `out`.
    pub fn push(&mut self, samples: &[f32], capture_ns: i64, out: &mut Vec<AudioPacket>) {
        let ch = self.channels as usize;
        // Sources such as WASAPI loopback stop delivering while nothing is
        // playing. Keep the stream position linear in time across the gap:
        // fill short gaps with silence, skip long ones.
        if self.seq > 0 || !self.pending.is_empty() {
            let expected = self.pending_pts + (self.pending.len() / ch) as f64 * self.ns_per_frame;
            let gap = ((capture_ns as f64 - expected) / self.ns_per_frame).round() as i64;
            if gap > self.sample_rate as i64 / 100 {
                if gap <= 2 * self.sample_rate as i64 {
                    self.pending.resize(self.pending.len() + gap as usize * ch, 0.0);
                } else {
                    // Drop what is pending and jump; receivers re-seek.
                    self.next_sample += (self.pending.len() / ch) as u64 + gap as u64;
                    self.pending.clear();
                }
            }
        }
        let pending_frames = self.pending.len() / ch;
        // Re-anchor on every callback: the newest hardware timestamp wins.
        self.pending_pts = capture_ns as f64 - pending_frames as f64 * self.ns_per_frame;
        self.pending.extend_from_slice(&samples[..samples.len() / ch * ch]);

        let packet_len = self.frames_per_packet * ch;
        let mut consumed = 0;
        while self.pending.len() - consumed >= packet_len {
            let samples = self.pending[consumed..consumed + packet_len].to_vec();
            out.push(AudioPacket {
                session: self.session,
                seq: self.seq,
                first_sample: self.next_sample,
                pts_ns: self.pending_pts.round() as i64,
                sample_rate: self.sample_rate,
                channels: self.channels,
                codec: self.codec,
                samples,
            });
            self.seq = self.seq.wrapping_add(1);
            self.next_sample += self.frames_per_packet as u64;
            self.pending_pts += self.frames_per_packet as f64 * self.ns_per_frame;
            consumed += packet_len;
        }
        self.pending.drain(..consumed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_gaps_keep_position_linear() {
        let mut s = Sender::with_packet_frames(1, 48_000, 2, Codec::PcmF32, 240);
        let mut out = Vec::new();
        let ns = |frames: i64| frames * 1_000_000_000 / 48_000;
        s.push(&vec![0.5; 960], 0, &mut out);
        // 100 ms of nothing (loopback idle), then audio resumes.
        s.push(&vec![0.5; 960], ns(480 + 4800), &mut out);
        // 5 s gap: jump instead of sending silence.
        s.push(&vec![0.5; 960], ns(480 + 4800 + 480 + 240_000), &mut out);
        for p in &out {
            let want = ns(p.first_sample as i64) as f64;
            assert!((p.pts_ns as f64 - want).abs() <= 1.0, "pkt at {}: {} vs {want}", p.first_sample, p.pts_ns);
        }
        assert!(out.iter().any(|p| p.samples.iter().all(|&v| v == 0.0)), "short gap filled with silence");
        assert!(out.len() < 60, "long gap must not be filled ({} packets)", out.len());
    }

    #[test]
    fn reblocks_and_timestamps() {
        let mut s = Sender::with_packet_frames(1, 48_000, 2, Codec::PcmS16, 240);
        let mut out = Vec::new();
        // 512-frame callbacks, timestamps exactly on the nominal clock.
        for k in 0..10i64 {
            let block = vec![0.0f32; 1024];
            s.push(&block, 5_000_000 + k * 512 * 1_000_000_000 / 48_000, &mut out);
        }
        assert_eq!(out.len(), 5120 / 240);
        for (i, p) in out.iter().enumerate() {
            assert_eq!(p.first_sample, i as u64 * 240);
            assert_eq!(p.seq, i as u32);
            let want = 5_000_000.0 + p.first_sample as f64 * 1e9 / 48_000.0;
            assert!((p.pts_ns as f64 - want).abs() <= 1.0, "pkt {i}: {} vs {want}", p.pts_ns);
        }
    }
}
