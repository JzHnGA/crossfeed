//! Packet-loss recovery by selective retransmission (NACK).
//!
//! Wi-Fi loss is bursty: a laptop radio dozing or roaming drops tens to
//! hundreds of milliseconds of packets at once, so per-packet redundancy
//! (which only covers isolated losses and would double the bandwidth) helps
//! little. Instead every receiver watches the sequence numbers, and when a
//! gap appears it asks the sender for exactly the missing packets. The
//! shared playback delay (150–200 ms) is far longer than a LAN round trip
//! (1–5 ms), so a lost packet can be re-requested many times before its play
//! time arrives. A request stops when the packet arrives or can no longer
//! be played.

/// Most packets requested in one NACK datagram.
pub const MAX_NACK: usize = 64;
/// Larger jumps are treated as a stream restart, not a loss.
const MAX_GAP: u32 = 1024;

#[derive(Clone, Copy, Debug)]
struct Missing {
    seq: u32,
    since: i64,
    last_request: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LossStats {
    /// Packets detected missing.
    pub missing: u64,
    /// Missing packets that arrived later (retransmitted or reordered).
    pub recovered: u64,
    /// Missing packets given up on (their play time passed).
    pub abandoned: u64,
    /// NACK requests sent (one per packet per attempt).
    pub requests: u64,
}

#[derive(Clone, Debug)]
pub struct LossTracker {
    highest: Option<u32>,
    /// Arrival time of `highest`; packets in a gap were due right after it,
    /// so their deadline counts from here, not from when the gap is noticed
    /// (which, after an outage, is only when the link comes back).
    highest_at: i64,
    pending: Vec<Missing>,
    /// Re-request a packet at most this often.
    pub retry_ns: i64,
    /// Give up this long after the gap was noticed.
    pub max_age_ns: i64,
    stats: LossStats,
}

impl LossTracker {
    /// `deadline_ns` is roughly how long a lost packet stays playable
    /// (the shared delay minus a safety margin).
    pub fn new(deadline_ns: i64) -> Self {
        Self { highest: None, highest_at: 0, pending: Vec::new(), retry_ns: 12_000_000, max_age_ns: deadline_ns.max(10_000_000), stats: LossStats::default() }
    }

    pub fn reset(&mut self) {
        self.highest = None;
        self.pending.clear();
    }

    pub fn stats(&self) -> LossStats {
        self.stats
    }

    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// A packet with sequence number `seq` arrived at local time `now`.
    pub fn on_packet(&mut self, seq: u32, now: i64) {
        let Some(high) = self.highest else {
            self.highest = Some(seq);
            self.highest_at = now;
            return;
        };
        let ahead = seq.wrapping_sub(high);
        if ahead == 0 {
            return;
        }
        if ahead < MAX_GAP {
            for k in 1..ahead {
                // Packets were sent evenly, so packet k of the gap was due
                // proportionally between the two arrivals around it.
                let due = self.highest_at + (now - self.highest_at) * k as i64 / ahead as i64;
                self.pending.push(Missing { seq: high.wrapping_add(k), since: due, last_request: None });
                self.stats.missing += 1;
            }
            self.highest = Some(seq);
            self.highest_at = now;
        } else if high.wrapping_sub(seq) < MAX_GAP {
            // Older than the newest: a retransmission or reordering.
            if let Some(i) = self.pending.iter().position(|m| m.seq == seq) {
                self.pending.swap_remove(i);
                self.stats.recovered += 1;
            }
        } else {
            // Sender restarted its sequence.
            self.reset();
            self.highest = Some(seq);
            self.highest_at = now;
        }
    }

    /// Sequence numbers to request now (appended to `out`, at most
    /// [`MAX_NACK`]). Drops packets that can no longer be played.
    pub fn due(&mut self, now: i64, out: &mut Vec<u32>) {
        let before = self.pending.len();
        let max_age = self.max_age_ns;
        self.pending.retain(|m| now - m.since < max_age);
        self.stats.abandoned += (before - self.pending.len()) as u64;
        for m in self.pending.iter_mut() {
            if out.len() >= MAX_NACK {
                break;
            }
            if m.last_request.map_or(true, |t| now - t >= self.retry_ns) {
                m.last_request = Some(now);
                out.push(m.seq);
                self.stats.requests += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn requests_gap_retries_and_recovers() {
        let mut t = LossTracker::new(150 * MS);
        let mut out = Vec::new();
        t.on_packet(10, 0);
        t.on_packet(14, MS); // 11, 12, 13 lost
        t.due(MS, &mut out);
        assert_eq!(out, vec![11, 12, 13]);
        out.clear();
        t.due(5 * MS, &mut out);
        assert!(out.is_empty(), "no retry before retry_ns");
        t.on_packet(12, 6 * MS);
        t.due(20 * MS, &mut out);
        assert_eq!(out, vec![11, 13]);
        assert_eq!(t.stats().recovered, 1);
    }

    #[test]
    fn gives_up_at_deadline_and_handles_wrap_and_restart() {
        let mut t = LossTracker::new(100 * MS);
        let mut out = Vec::new();
        t.on_packet(u32::MAX - 1, 0);
        t.on_packet(1, 0); // MAX, 0 lost across the wrap
        t.due(0, &mut out);
        assert_eq!(out, vec![u32::MAX, 0]);
        out.clear();
        t.due(200 * MS, &mut out);
        assert!(out.is_empty());
        assert_eq!(t.stats().abandoned, 2);
        t.on_packet(5_000_000, 0); // restart, not a 5M-packet loss
        assert_eq!(t.pending(), 0);
    }

    #[test]
    fn deadline_counts_from_last_arrival_not_detection() {
        let mut t = LossTracker::new(100 * MS);
        let mut out = Vec::new();
        t.on_packet(1, 0);
        t.on_packet(31, 300 * MS); // 300 ms outage, 10 ms packets
        t.due(300 * MS, &mut out);
        // 2..=21 were due ≥ 100 ms ago; 22..=30 can still be played.
        assert_eq!(t.stats().abandoned, 20);
        assert_eq!(out, (22..=30).collect::<Vec<u32>>());
    }
}
