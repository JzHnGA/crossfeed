//! # crossfeed-core
//!
//! The platform-independent heart of Crossfeed. Nothing in this crate touches
//! sockets or audio devices; platform layers feed it timestamps, packets and
//! output buffers, which keeps every timing decision testable in simulation.
//!
//! ## Timing model
//!
//! All timestamps are `i64` nanoseconds on some device's monotonic clock.
//!
//! * The **sender** stamps every audio packet with the sender-clock time at
//!   which its first frame was captured (`pts_ns`).
//! * Each **receiver** estimates the mapping between its own clock and the
//!   sender's clock ([`clock::ClockSync`], an NTP-style min-delay filter plus
//!   linear drift fit).
//! * A frame captured at sender time `pts` must leave every speaker at sender
//!   time `pts + target_delay + user_offset`. The [`receiver::Receiver`]
//!   converts that into local time, compares it with where its read head
//!   actually is, and corrects the difference by resampling by a few ppm
//!   ([`resample::SincInterpolator`]) instead of dropping or repeating frames.

pub mod calibrate;
pub mod clock;
pub mod fit;
pub mod jitter;
pub mod loss;
pub mod packet;
pub mod receiver;
pub mod resample;
pub mod rng;
pub mod rt;
pub mod sender;
pub mod sim;
pub mod spectrum;
pub mod watermark;

pub use clock::{ClockMap, ClockSample, ClockStats, ClockSync};
pub use packet::{AudioPacket, Codec, Message};
pub use receiver::{PacketHeader, Receiver, ReceiverConfig, ReceiverStats, Scheduler, SyncState};
pub use sender::Sender;

/// Nanoseconds per second.
pub const NS_PER_S: i64 = 1_000_000_000;
