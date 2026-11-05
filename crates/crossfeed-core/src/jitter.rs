//! Jitter buffer indexed by absolute stream position.
//!
//! Each ring slot remembers which stream frame it holds, so out-of-order,
//! duplicated and lost packets need no bookkeeping: a lookup either finds the
//! exact frame or reports it missing.

const EMPTY: u64 = u64::MAX;

#[derive(Clone, Debug)]
pub struct JitterBuffer {
    channels: usize,
    mask: u64,
    data: Vec<f32>,
    tags: Vec<u64>,
    /// One past the newest frame ever inserted.
    end: Option<u64>,
    /// Oldest frame inserted since the last clear.
    start: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insert {
    Stored,
    /// Packet would overwrite frames that may still be needed; dropped.
    TooFarAhead,
}

impl JitterBuffer {
    /// `capacity_frames` is rounded up to a power of two.
    pub fn new(channels: usize, capacity_frames: usize) -> Self {
        let cap = capacity_frames.next_power_of_two();
        Self {
            channels,
            mask: cap as u64 - 1,
            data: vec![0.0; cap * channels],
            tags: vec![EMPTY; cap],
            end: None,
            start: None,
        }
    }

    pub fn capacity(&self) -> usize {
        self.tags.len()
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn end(&self) -> Option<u64> {
        self.end
    }

    pub fn start(&self) -> Option<u64> {
        self.start
    }

    pub fn clear(&mut self) {
        self.tags.fill(EMPTY);
        self.end = None;
        self.start = None;
    }

    /// Store interleaved `samples` starting at stream frame `first`.
    /// `read_floor` is the oldest frame the reader may still need.
    pub fn insert(&mut self, first: u64, samples: &[f32], read_floor: Option<u64>) -> Insert {
        let frames = samples.len() / self.channels;
        if let Some(floor) = read_floor {
            if first + frames as u64 > floor + self.capacity() as u64 {
                return Insert::TooFarAhead;
            }
        }
        for i in 0..frames {
            let idx = first + i as u64;
            let slot = (idx & self.mask) as usize;
            self.tags[slot] = idx;
            let d = slot * self.channels;
            self.data[d..d + self.channels].copy_from_slice(&samples[i * self.channels..(i + 1) * self.channels]);
        }
        let new_end = first + frames as u64;
        self.end = Some(self.end.map_or(new_end, |e| e.max(new_end)));
        self.start = Some(self.start.map_or(first, |s| s.min(first)));
        Insert::Stored
    }

    /// The frame at stream position `idx`, if present.
    #[inline]
    pub fn frame(&self, idx: i64) -> Option<&[f32]> {
        if idx < 0 {
            return None;
        }
        let idx = idx as u64;
        let slot = (idx & self.mask) as usize;
        if self.tags[slot] == idx {
            let d = slot * self.channels;
            Some(&self.data[d..d + self.channels])
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_order_and_gaps() {
        let mut jb = JitterBuffer::new(2, 1000);
        assert_eq!(jb.capacity(), 1024);
        jb.insert(20, &[1.0; 20], None);
        jb.insert(0, &[2.0; 20], None);
        assert_eq!(jb.frame(5), Some(&[2.0, 2.0][..]));
        assert_eq!(jb.frame(25), Some(&[1.0, 1.0][..]));
        assert_eq!(jb.frame(30), None);
        assert_eq!(jb.frame(-1), None);
        assert_eq!(jb.end(), Some(30));
    }

    #[test]
    fn wraparound_does_not_alias() {
        let mut jb = JitterBuffer::new(1, 16);
        jb.insert(0, &[1.0; 4], None);
        jb.insert(16, &[2.0; 4], None);
        assert_eq!(jb.frame(0), None);
        assert_eq!(jb.frame(16), Some(&[2.0][..]));
        assert_eq!(jb.insert(100, &[0.0; 4], Some(17)), Insert::TooFarAhead);
    }
}
