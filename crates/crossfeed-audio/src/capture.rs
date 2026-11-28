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
    /// Tell the source how long after capture its audio is actually heard
    /// (Crossfeed's end-to-end delay), so it can report that to the OS as
    /// output latency and video players hold their picture back to match.
    /// Default: the source has no way to report it.
    fn set_presentation_latency_ns(&self, _ns: i64) {}
    /// True if [`Capture::set_presentation_latency_ns`] reaches the OS.
    fn reports_presentation_latency(&self) -> bool {
        false
    }
    /// Last runtime error worth showing the user (stream died, capture
    /// device went away, …); `None` when healthy.
    fn last_error(&self) -> Option<String> {
        None
    }
}

/// Notices that the machine slept (or the process was otherwise frozen):
/// the wall clock jumped further between two [`ResumeWatch::check`] calls
/// than the caller's loop ever waits. Captures call it from `maintain`,
/// which the session runs every few hundred ms, so a gap of several seconds
/// means nothing ran in between. After a sleep a WASAPI loopback stream
/// usually neither errors nor delivers again, so this is the only signal.
pub struct ResumeWatch {
    last: std::sync::Mutex<Option<std::time::SystemTime>>,
    gap: std::time::Duration,
}

impl ResumeWatch {
    pub fn new(gap: std::time::Duration) -> Self {
        Self { last: std::sync::Mutex::new(None), gap }
    }

    /// True once after each gap longer than the threshold.
    pub fn check(&self) -> bool {
        self.check_at(std::time::SystemTime::now())
    }

    fn check_at(&self, now: std::time::SystemTime) -> bool {
        let mut last = self.last.lock().unwrap();
        let prev = last.replace(now);
        // A clock set backwards reads as an error here: not a sleep.
        prev.and_then(|p| now.duration_since(p).ok()).is_some_and(|d| d > self.gap)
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

#[cfg(test)]
mod tests {
    use super::ResumeWatch;
    use std::time::{Duration, SystemTime};

    #[test]
    fn resume_watch_fires_once_per_gap() {
        let w = ResumeWatch::new(Duration::from_secs(5));
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        assert!(!w.check_at(t0), "first call has nothing to compare");
        assert!(!w.check_at(t0 + Duration::from_millis(300)));
        assert!(w.check_at(t0 + Duration::from_secs(60)), "a minute asleep");
        assert!(!w.check_at(t0 + Duration::from_millis(60_300)), "only once");
        assert!(!w.check_at(t0), "clock set back is not a sleep");
    }
}
