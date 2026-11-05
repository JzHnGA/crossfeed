//! Output volume and "what is this device playing" spectrum.
//!
//! The audio callback owns a [`LevelWriter`]: it applies the volume (lock-
//! free atomics) and copies a mono mix into a ring buffer. The control side
//! holds a [`Level`] and turns the ring into display bands on demand.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use crossfeed_core::packet::Channel;
use std::sync::{Arc, Mutex};

use crossfeed_core::spectrum::{Analyzer, Bands};
use rtrb::{Consumer, Producer, RingBuffer};

struct Shared {
    volume: AtomicU32,
    muted: AtomicBool,
    channel: AtomicU8,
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
}

pub fn level(sample_rate: u32, volume: f32, muted: bool, base: f32) -> (Arc<Level>, LevelWriter) {
    let shared = Arc::new(Shared { volume: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()), muted: AtomicBool::new(muted), channel: AtomicU8::new(0) });
    let (tx, rx) = RingBuffer::new(sample_rate as usize);
    (
        Arc::new(Level { shared: shared.clone(), rx: Mutex::new((rx, Analyzer::new(sample_rate))) }),
        LevelWriter { shared, tx, base },
    )
}

impl Level {
    pub fn set(&self, volume: f32, muted: bool) {
        self.shared.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_channel(&self, c: Channel) {
        self.shared.channel.store(c as u8, Ordering::Relaxed);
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
        let ch = Channel::from_u8(self.shared.channel.load(Ordering::Relaxed));
        for f in stereo.chunks_exact_mut(2) {
            // Spatial assignment: this device plays one side on all its speakers.
            let (l, r) = match ch {
                Channel::Stereo => (f[0], f[1]),
                Channel::Left => (f[0], f[0]),
                Channel::Right => (f[1], f[1]),
                Channel::Mono => {
                    let m = 0.5 * (f[0] + f[1]);
                    (m, m)
                }
            };
            f[0] = l * g;
            f[1] = r * g;
            let _ = self.tx.push(0.5 * (f[0] + f[1]));
            f[0] *= self.base;
            f[1] *= self.base;
        }
    }
}
