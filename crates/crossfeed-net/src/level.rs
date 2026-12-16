//! Output volume and "what is this device playing" spectrum.
//!
//! The audio callback owns a [`LevelWriter`]: it applies the volume (lock-
//! free atomics) and copies a mono mix into a ring buffer. The control side
//! holds a [`Level`] and turns the ring into display bands on demand.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crossfeed_core::packet::Channel;
use std::sync::{Arc, Mutex};

use crossfeed_core::spectrum::{Analyzer, Bands};
use rtrb::{Consumer, Producer, RingBuffer};

struct Shared {
    volume: AtomicU32,
    muted: AtomicBool,
    channel: AtomicU8,
    /// Output matrix `[ll, lr, rl, rr]` as f32 bits (see [`matrix_for`]).
    mix: [AtomicU32; 4],
    /// Peak |sample| handed to the device since the last
    /// [`Level::take_output_peak`] (f32 bits; non-negative floats order
    /// like their bits).
    out_peak: AtomicU32,
    /// Output callbacks so far.
    callbacks: AtomicU64,
}

/// The fixed matrix of a channel choice (`Mix` keeps whatever was set).
pub fn matrix_for(c: Channel) -> Option<[f32; 4]> {
    Some(match c {
        Channel::Stereo => [1.0, 0.0, 0.0, 1.0],
        Channel::Left => [1.0, 0.0, 1.0, 0.0],
        Channel::Right => [0.0, 1.0, 0.0, 1.0],
        Channel::Mono => [0.5, 0.5, 0.5, 0.5],
        Channel::Mix => return None,
    })
}

pub struct Level {
    shared: Arc<Shared>,
    rx: Mutex<(Consumer<f32>, Analyzer)>,
}

pub struct LevelWriter {
    shared: Arc<Shared>,
    tx: Producer<f32>,
    /// Fixed extra gain after the analyser (0 = silent tests).
    base: f32,
    /// Matrix in use, gliding towards the requested one so a speaker
    /// dragged across the room map does not click.
    cur: [f32; 4],
}

pub fn level(sample_rate: u32, volume: f32, muted: bool, base: f32) -> (Arc<Level>, LevelWriter) {
    let shared = Arc::new(Shared { volume: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()), muted: AtomicBool::new(muted), channel: AtomicU8::new(0), mix: [1.0f32, 0.0, 0.0, 1.0].map(|v| AtomicU32::new(v.to_bits())), out_peak: AtomicU32::new(0), callbacks: AtomicU64::new(0) });
    let (tx, rx) = RingBuffer::new(sample_rate as usize);
    (
        Arc::new(Level { shared: shared.clone(), rx: Mutex::new((rx, Analyzer::new(sample_rate))) }),
        LevelWriter { shared, tx, base, cur: [1.0, 0.0, 0.0, 1.0] },
    )
}

impl Level {
    pub fn set(&self, volume: f32, muted: bool) {
        self.shared.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_channel(&self, c: Channel) {
        if let Some(m) = matrix_for(c) {
            self.store_mix(m);
        }
        self.shared.channel.store(c as u8, Ordering::Relaxed);
    }

    /// Play a free 2×2 matrix (room surround). Coefficients are clamped
    /// to ±2 so a bad message cannot blast the speakers.
    pub fn set_mix(&self, m: [f32; 4]) {
        self.store_mix(m.map(|v| if v.is_finite() { v.clamp(-2.0, 2.0) } else { 0.0 }));
        self.shared.channel.store(Channel::Mix as u8, Ordering::Relaxed);
    }

    pub fn mix(&self) -> [f32; 4] {
        core::array::from_fn(|i| f32::from_bits(self.shared.mix[i].load(Ordering::Relaxed)))
    }

    fn store_mix(&self, m: [f32; 4]) {
        for (a, v) in self.shared.mix.iter().zip(m) {
            a.store(v.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn channel(&self) -> Channel {
        Channel::from_u8(self.shared.channel.load(Ordering::Relaxed))
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.shared.volume.load(Ordering::Relaxed))
    }

    pub fn muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    /// (Peak |sample| sent to the output device since the last call, output
    /// callbacks so far): what actually left Crossfeed for the speaker.
    pub fn take_output_peak(&self) -> (f32, u64) {
        (f32::from_bits(self.shared.out_peak.swap(0, Ordering::Relaxed)), self.shared.callbacks.load(Ordering::Relaxed))
    }

    pub fn bands(&self) -> Bands {
        let mut g = self.rx.lock().unwrap();
        let (rx, an) = &mut *g;
        let n = rx.slots();
        if let Ok(chunk) = rx.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            an.push(a);
            an.push(b);
            chunk.commit_all();
        }
        an.bands()
    }
}

impl LevelWriter {
    /// Real-time safe. `stereo` is interleaved L/R.
    pub fn process(&mut self, stereo: &mut [f32]) {
        let v = f32::from_bits(self.shared.volume.load(Ordering::Relaxed));
        let g = if self.shared.muted.load(Ordering::Relaxed) { 0.0 } else { v * v };
        let want: [f32; 4] = core::array::from_fn(|i| f32::from_bits(self.shared.mix[i].load(Ordering::Relaxed)));
        // ~10 ms glide at 48 kHz.
        const GLIDE: f32 = 1.0 / 480.0;
        let mut peak = 0.0f32;
        for f in stereo.chunks_exact_mut(2) {
            let m = &mut self.cur;
            for (c, w) in m.iter_mut().zip(want) {
                *c += (w - *c) * GLIDE;
            }
            let (l, r) = (m[0] * f[0] + m[1] * f[1], m[2] * f[0] + m[3] * f[1]);
            f[0] = l * g;
            f[1] = r * g;
            let _ = self.tx.push(0.5 * (f[0] + f[1]));
            f[0] *= self.base;
            f[1] *= self.base;
            peak = peak.max(f[0].abs()).max(f[1].abs());
        }
        if peak.is_finite() {
            self.shared.out_peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
        self.shared.callbacks.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod mix_tests {
    use super::*;

    fn run(w: &mut LevelWriter, frames: usize) -> Vec<f32> {
        let mut buf: Vec<f32> = (0..frames).flat_map(|_| [0.5f32, 0.25]).collect();
        w.process(&mut buf);
        buf
    }

    #[test]
    fn matrix_glides_to_target_and_clamps() {
        let (l, mut w) = level(48_000, 1.0, false, 1.0);
        assert_eq!(&run(&mut w, 4)[..2], &[0.5, 0.25], "identity by default");
        l.set_mix([0.0, 1.0, 1.0, 0.0]); // swap sides
        assert_eq!(l.channel(), Channel::Mix);
        let first = run(&mut w, 1);
        assert!((first[0] - 0.5).abs() < 0.01, "no jump on the first frame: {first:?}");
        let out = run(&mut w, 4800);
        let n = out.len();
        assert!((out[n - 2] - 0.25).abs() < 1e-3 && (out[n - 1] - 0.5).abs() < 1e-3, "{:?}", &out[n - 2..]);
        l.set_mix([f32::NAN, 9.0, -9.0, 0.0]);
        assert_eq!(l.mix(), [0.0, 2.0, -2.0, 0.0]);
        l.set_channel(Channel::Left);
        assert_eq!(l.mix(), [1.0, 0.0, 1.0, 0.0]);
    }
}
