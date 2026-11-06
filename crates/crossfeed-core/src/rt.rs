//! Real-time split of a receiver across two threads.
//!
//! ```text
//!  network thread                          audio callback
//!  ─────────────────                       ─────────────────
//!  NetSide                                 AudioSide
//!    ClockSync (allocates) ──ClockSlot──▶    reads ClockMap (lock-free)
//!    on_audio  ──rtrb<PacketHeader>────▶     Scheduler::on_audio
//!              ──rtrb<f32> samples─────▶
//!    controls  ──atomics───────────────▶     offset / delay / latency
//!    stats()   ◀──rtrb<ReceiverStats>──      after each render
//! ```
//!
//! Nothing on the audio side locks or allocates.

use std::sync::atomic::{fence, AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::clock::{ClockMap, ClockSample, ClockSync};
use crate::fit::Line;
use crate::packet::{AudioPacket, AUDIO_HEADER_LEN, MAX_DATAGRAM};
use crate::receiver::{PacketHeader, ReceiverConfig, ReceiverStats, Scheduler};

/// Seqlock holding a [`ClockMap`]; one writer, any number of readers.
#[derive(Default)]
pub struct ClockSlot {
    seq: AtomicU32,
    present: AtomicBool,
    ready: AtomicBool,
    x0: AtomicI64,
    y0: AtomicU64,
    slope: AtomicU64,
}

impl ClockSlot {
    pub fn store(&self, m: &ClockMap) {
        let s = self.seq.load(Ordering::Relaxed);
        self.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        let l = m.line.unwrap_or(Line { x0: 0, y0: 0.0, slope: 0.0 });
        self.present.store(m.line.is_some(), Ordering::Relaxed);
        self.ready.store(m.ready, Ordering::Relaxed);
        self.x0.store(l.x0, Ordering::Relaxed);
        self.y0.store(l.y0.to_bits(), Ordering::Relaxed);
        self.slope.store(l.slope.to_bits(), Ordering::Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    pub fn load(&self) -> ClockMap {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let present = self.present.load(Ordering::Relaxed);
            let ready = self.ready.load(Ordering::Relaxed);
            let line = Line {
                x0: self.x0.load(Ordering::Relaxed),
                y0: f64::from_bits(self.y0.load(Ordering::Relaxed)),
                slope: f64::from_bits(self.slope.load(Ordering::Relaxed)),
            };
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                return ClockMap { line: present.then_some(line), ready };
            }
        }
    }
}

/// Wait-free "latest value" channel (triple buffer), one writer, one reader.
pub struct Latest<T: Copy> {
    slots: [std::cell::UnsafeCell<T>; 3],
    /// Index of the middle slot, plus bit 2 = "fresh".
    middle: AtomicU32,
}

// SAFETY: writer and reader only ever touch disjoint slots; the middle slot
// is handed over through an atomic swap.
unsafe impl<T: Copy + Send> Sync for Latest<T> {}

const FRESH: u32 = 4;

impl<T: Copy> Latest<T> {
    pub fn new(v: T) -> Self {
        Self { slots: [v.into(), v.into(), v.into()], middle: AtomicU32::new(1) }
    }
}

pub struct LatestWriter<T: Copy> {
    cell: Arc<Latest<T>>,
    back: u32,
}

pub struct LatestReader<T: Copy> {
    cell: Arc<Latest<T>>,
    front: u32,
}

pub fn latest<T: Copy + Send>(v: T) -> (LatestWriter<T>, LatestReader<T>) {
    let cell = Arc::new(Latest::new(v));
    (LatestWriter { cell: cell.clone(), back: 0 }, LatestReader { cell, front: 2 })
}

impl<T: Copy> LatestWriter<T> {
    pub fn write(&mut self, v: T) {
        unsafe { *self.cell.slots[self.back as usize].get() = v };
        let old = self.cell.middle.swap(self.back | FRESH, Ordering::AcqRel);
        self.back = old & 3;
    }
}

impl<T: Copy> LatestReader<T> {
    pub fn read(&mut self) -> T {
        if self.cell.middle.load(Ordering::Relaxed) & FRESH != 0 {
            let old = self.cell.middle.swap(self.front, Ordering::AcqRel);
            self.front = old & 3;
        }
        unsafe { *self.cell.slots[self.front as usize].get() }
    }
}

#[derive(Default)]
struct Shared {
    clock: ClockSlot,
    user_offset_ns: AtomicI64,
    target_delay_ns: AtomicI64,
    extra_latency_ns: AtomicI64,
}

/// Largest sample count one datagram can carry.
const MAX_PACKET_SAMPLES: usize = (MAX_DATAGRAM - AUDIO_HEADER_LEN) / 2;

pub struct NetSide {
    clock: ClockSync,
    shared: Arc<Shared>,
    headers: Producer<PacketHeader>,
    samples: Producer<f32>,
    stats_rx: LatestReader<ReceiverStats>,
    overflows: u64,
}

pub struct AudioSide {
    sched: Scheduler,
    shared: Arc<Shared>,
    headers: Consumer<PacketHeader>,
    samples: Consumer<f32>,
    stats_tx: LatestWriter<ReceiverStats>,
    scratch: Vec<f32>,
}

/// Create the two halves. `local = true` means the sender's own speakers
/// (identity clock).
pub fn split(cfg: ReceiverConfig, local: bool) -> (NetSide, AudioSide) {
    let shared = Arc::new(Shared::default());
    shared.user_offset_ns.store(cfg.user_offset_ns, Ordering::Relaxed);
    shared.target_delay_ns.store(cfg.target_delay_ns, Ordering::Relaxed);
    shared.extra_latency_ns.store(cfg.extra_output_latency_ns, Ordering::Relaxed);
    let clock = if local { ClockSync::identity() } else { ClockSync::new() };
    shared.clock.store(&clock.map());
    // One second of headroom between threads.
    let (htx, hrx) = RingBuffer::new(512);
    let (stx, srx) = RingBuffer::new(cfg.stream_rate as usize * cfg.channels);
    let (ttx, trx) = latest(ReceiverStats::default());
    (
        NetSide {
            clock,
            shared: shared.clone(),
            headers: htx,
            samples: stx,
            stats_rx: trx,
            overflows: 0,
        },
        AudioSide {
            sched: Scheduler::new(cfg),
            shared,
            headers: hrx,
            samples: srx,
            stats_tx: ttx,
            scratch: vec![0.0; MAX_PACKET_SAMPLES],
        },
    )
}

impl NetSide {
    pub fn on_clock_sample(&mut self, s: ClockSample) {
        self.clock.add(s);
        self.shared.clock.store(&self.clock.map());
    }

    pub fn on_audio(&mut self, p: &AudioPacket) {
        let n = p.samples.len();
        if n > MAX_PACKET_SAMPLES || self.headers.slots() == 0 || self.samples.slots() < n {
            // Audio thread stalled (device stopped); drop rather than block.
            self.overflows += 1;
            return;
        }
        if let Ok(mut chunk) = self.samples.write_chunk_uninit(n) {
            let (a, b) = chunk.as_mut_slices();
            for (dst, src) in a.iter_mut().chain(b.iter_mut()).zip(&p.samples) {
                dst.write(*src);
            }
            unsafe { chunk.commit_all() };
        }
        let _ = self.headers.push(PacketHeader::from(p));
    }

    pub fn set_user_offset_ns(&self, ns: i64) {
        self.shared.user_offset_ns.store(ns, Ordering::Relaxed);
    }

    pub fn set_target_delay_ns(&self, ns: i64) {
        self.shared.target_delay_ns.store(ns, Ordering::Relaxed);
    }

    pub fn set_extra_output_latency_ns(&self, ns: i64) {
        self.shared.extra_latency_ns.store(ns, Ordering::Relaxed);
    }

    pub fn clock(&self) -> &ClockSync {
        &self.clock
    }

    /// Discard the clock estimate after a local suspend was detected: the
    /// samples that arrive now all disagree with the old fit, and waiting
    /// for the step detector would cost a few extra exchanges. The audio
    /// side falls back to WaitingClock until the sync reconverges.
    pub fn reset_clock(&mut self) {
        self.clock.reset();
        self.shared.clock.store(&self.clock.map());
    }

    /// Latest scheduler stats merged with the clock estimate.
    pub fn stats(&mut self) -> ReceiverStats {
        let mut s = self.stats_rx.read();
        s.clock = self.clock.stats();
        s.dropped_packets += self.overflows;
        s
    }
}

impl AudioSide {
    pub fn sample_rate(&self) -> u32 {
        self.sched.config().output_rate
    }

    pub fn channels(&self) -> usize {
        self.sched.config().channels
    }

    /// Output device or rate changed. Allocates; call while the stream is
    /// being (re)built, not from inside a running callback.
    pub fn reset_output(&mut self, output_rate: u32) {
        self.sched.reset_output(output_rate);
    }

    /// Real-time safe render.
    pub fn render(&mut self, out: &mut [f32], presentation_ns: i64) {
        while let Ok(h) = self.headers.pop() {
            let n = h.frames as usize * h.channels as usize;
            if let Ok(chunk) = self.samples.read_chunk(n) {
                let (a, b) = chunk.as_slices();
                self.scratch[..a.len()].copy_from_slice(a);
                self.scratch[a.len()..n].copy_from_slice(b);
                chunk.commit_all();
                self.sched.on_audio(&h, &self.scratch[..n]);
            }
        }
        self.sched.set_user_offset_ns(self.shared.user_offset_ns.load(Ordering::Relaxed));
        self.sched.set_target_delay_ns(self.shared.target_delay_ns.load(Ordering::Relaxed));
        self.sched.set_extra_output_latency_ns(self.shared.extra_latency_ns.load(Ordering::Relaxed));
        let map = self.shared.clock.load();
        self.sched.render(out, presentation_ns, &map);
        self.stats_tx.write(self.sched.stats());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_slot_roundtrip() {
        let slot = ClockSlot::default();
        assert_eq!(slot.load(), ClockMap::default());
        let m = ClockMap { line: Some(Line { x0: -5, y0: 1.5e12, slope: 3.2e-5 }), ready: true };
        slot.store(&m);
        assert_eq!(slot.load(), m);
    }

    #[test]
    fn latest_delivers_newest_and_never_tears() {
        let (mut w, mut r) = latest((0u64, 0u64));
        let t = std::thread::spawn(move || {
            for i in 1..=300_000u64 {
                w.write((i, i * 3));
            }
        });
        let mut last = 0;
        for _ in 0..300_000 {
            let (a, b) = r.read();
            assert_eq!(b, a * 3);
            assert!(a >= last);
            last = a;
        }
        t.join().unwrap();
        assert_eq!(r.read().0, 300_000);
    }

    #[test]
    fn clock_slot_is_never_torn() {
        let slot = Arc::new(ClockSlot::default());
        let w = slot.clone();
        let writer = std::thread::spawn(move || {
            for i in 0..200_000i64 {
                let v = i as f64;
                w.store(&ClockMap { line: Some(Line { x0: i, y0: v, slope: -v }), ready: true });
            }
        });
        for _ in 0..200_000 {
            if let Some(l) = slot.load().line {
                assert_eq!(l.x0 as f64, l.y0);
                assert_eq!(l.y0, -l.slope);
            }
        }
        writer.join().unwrap();
    }
}
