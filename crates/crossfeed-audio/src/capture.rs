//! Capture plumbing shared by every source (system tap, WASAPI loopback,
//! test tone): a real-time-safe channel from the capture callback to the
//! network sender thread.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::now_ns;

/// One captured block: `frames` interleaved frames whose first frame was
/// captured at `capture_ns` (on [`now_ns`]'s timeline).
#[derive(Clone, Copy, Debug)]
pub struct BlockInfo {
    pub frames: u32,
    pub capture_ns: i64,
}

/// Capture-callback side. Never blocks or allocates.
pub struct CaptureTx {
    info: Producer<BlockInfo>,
    samples: Producer<f32>,
    channels: usize,
    overflows: Arc<AtomicU64>,
}

/// Sender-thread side.
pub struct CaptureRx {
    info: Consumer<BlockInfo>,
    samples: Consumer<f32>,
    pub channels: usize,
    pub sample_rate: u32,
    overflows: Arc<AtomicU64>,
}

/// Two seconds of buffering between the capture callback and the sender.
pub fn capture_channel(sample_rate: u32, channels: usize) -> (CaptureTx, CaptureRx) {
    let (itx, irx) = RingBuffer::new(4096);
    let (stx, srx) = RingBuffer::new(sample_rate as usize * channels * 2);
    let overflows = Arc::new(AtomicU64::new(0));
    (
        CaptureTx { info: itx, samples: stx, channels, overflows: overflows.clone() },
        CaptureRx { info: irx, samples: srx, channels, sample_rate, overflows },
    )
}

impl CaptureTx {
    /// Push interleaved samples (any multiple of `channels`).
    pub fn push(&mut self, samples: &[f32], capture_ns: i64) {
        let n = samples.len() / self.channels * self.channels;
        if n == 0 {
            return;
        }
        if self.info.slots() == 0 || self.samples.slots() < n {
            self.overflows.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Ok(mut chunk) = self.samples.write_chunk_uninit(n) {
            let (a, b) = chunk.as_mut_slices();
            for (d, s) in a.iter_mut().chain(b.iter_mut()).zip(samples) {
                d.write(*s);
            }
            unsafe { chunk.commit_all() };
        }
        let _ = self.info.push(BlockInfo { frames: (n / self.channels) as u32, capture_ns });
    }
}

impl CaptureRx {
    /// Pop the next block into `out` (cleared first).
    pub fn pop(&mut self, out: &mut Vec<f32>) -> Option<BlockInfo> {
        let info = self.info.pop().ok()?;
        let n = info.frames as usize * self.channels;
        out.clear();
        if let Ok(chunk) = self.samples.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
        }
        Some(info)
    }

    pub fn overflows(&self) -> u64 {
        self.overflows.load(Ordering::Relaxed)
    }
}

/// A running capture source; stops when dropped.
pub trait Capture: Send {
    fn description(&self) -> String;
    /// Peak level since the last call, if the source measures it.
    fn take_peak(&self) -> Option<f32> {
        None
    }
    /// The underlying stream reported an error. The next [`Capture::maintain`]
    /// rebuilds it.
    fn failed(&self) -> bool {
        false
    }
    /// Called every few hundred ms by the session owner: rebuild the stream
    /// after errors or device changes. Default: nothing to maintain.
    fn maintain(&self) {}
    /// Last runtime error worth showing the user (stream died, capture
    /// device went away, …); `None` when healthy.
    fn last_error(&self) -> Option<String> {
        None
    }
}

/// Test signal clocked exactly by [`now_ns`]: the simulator's multitone
/// with a 5.2 kHz click every 250 ms. Timestamps are perfect, so any error
/// measured downstream belongs to the network/sync/playback path.
pub struct ToneSource {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    rate: u32,
    /// Stream time 0 of the tone on [`now_ns`]'s timeline.
    pub start_ns: i64,
}

impl ToneSource {
    pub fn start(sample_rate: u32, mut tx: CaptureTx) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let start = now_ns();
        let thread = std::thread::Builder::new()
            .name("crossfeed-tone".into())
            .spawn(move || {
                let mut made: u64 = 0;
                let mut buf = Vec::with_capacity(sample_rate as usize / 50 * 2);
                while !s.load(Ordering::Relaxed) {
                    let due = ((now_ns() - start) as f64 * sample_rate as f64 / 1e9) as u64;
                    while made + 240 <= due {
                        buf.clear();
                        for k in 0..240 {
                            let v = crossfeed_core::sim::signal((made + k) as f64 / sample_rate as f64) as f32;
                            buf.push(v);
                            buf.push(v);
                        }
                        let ts = start + (made as f64 * 1e9 / sample_rate as f64).round() as i64;
                        tx.push(&buf, ts);
                        made += 240;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            })
            .expect("spawn tone thread");
        Self { stop, thread: Some(thread), rate: sample_rate, start_ns: start }
    }
}

impl Capture for ToneSource {
    fn description(&self) -> String {
        format!("test tone · {} Hz", self.rate)
    }
}

impl Drop for ToneSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
