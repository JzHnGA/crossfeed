//! Crossfeed transport. Plain unicast UDP on the local network (milestone 2
//! is unauthenticated and unencrypted by design; pairing lands in M3).

#[cfg(any(target_os = "ios", target_os = "macos"))]
mod bonjour;
pub mod discovery;
pub mod level;
pub mod playback;
pub mod receiver;
pub mod secure;
pub mod sender;
mod sock;
pub mod sysmaster;

pub use discovery::{browse, device_name, Advert, Peer, Role, SERVICE};
pub use receiver::{start_receiver, ReceiverHandle, ReceiverOptions};
pub use sender::{start_sender, PeerStatus, SenderHandle, SenderOptions, WatermarkDeviceStatus, WatermarkStatus};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Default sender port.
pub const DEFAULT_PORT: u16 = 47_800;
