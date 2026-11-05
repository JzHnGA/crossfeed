//! Pairing and transport encryption.
//!
//! **Pairing.** The sender shows a 6-digit code. A receiver proves it knows
//! the code with SPAKE2 (a password-authenticated key exchange): both sides
//! end up with the same 256-bit key if and only if they used the same code,
//! and an eavesdropper learns nothing that lets it test codes offline. An
//! active attacker gets one guess per handshake, and the sender accepts at
//! most [`MAX_PAIR_ATTEMPTS`] handshakes per IP per minute.
//!
//! **Transport.** The shared key is expanded (HKDF-SHA256, bound to the
//! handshake nonce) into one ChaCha20-Poly1305 key per direction plus a
//! confirmation tag. Every datagram after pairing is sealed: 64-bit counter
//! nonce, common header as associated data, and a 1024-entry replay window.
//! Retransmissions are re-sealed with a fresh counter.

use std::sync::atomic::{AtomicU64, Ordering};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use crossfeed_core::packet::{is_sealed, COMMON_LEN, KIND_SEALED, MAGIC, VERSION};
use hkdf::Hkdf;
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

const ID_RECEIVER: &[u8] = b"crossfeed receiver";
const ID_SENDER: &[u8] = b"crossfeed sender";
const SEALED_HEADER: usize = COMMON_LEN + 8;
/// Bytes a sealed datagram adds to its inner message.
pub const SEAL_OVERHEAD: usize = SEALED_HEADER + 16;
/// New pairing handshakes allowed per IP per minute.
pub const MAX_PAIR_ATTEMPTS: usize = 10;

pub fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).expect("OS random number generator");
    u64::from_le_bytes(b)
}

/// A fresh 6-digit pairing code.
pub fn new_code() -> String {
    // Rejection sampling avoids modulo bias.
    loop {
        let v = random_u64();
        if v < u64::MAX - u64::MAX % 1_000_000 {
            return format!("{:06}", v % 1_000_000);
        }
    }
}

/// Accepts "123456", "123 456", "123-456"; `None` unless exactly six digits.
pub fn normalize_code(code: &str) -> Option<String> {
    let d: String = code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (d.len() == 6 && d.chars().all(|c| c.is_ascii_digit())).then_some(d)
}

#[derive(Debug, PartialEq, Eq)]
pub enum PairError {
    /// Confirmation tags differ: the codes did not match.
    WrongCode,
    Protocol,
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PairError::WrongCode => "wrong pairing code",
            PairError::Protocol => "pairing handshake failed",
        })
    }
}

impl std::error::Error for PairError {}

/// Encrypts outgoing datagrams. Shareable across threads.
pub struct Sealer {
    cipher: ChaCha20Poly1305,
    counter: AtomicU64,
}

/// Decrypts incoming datagrams and rejects replays.
pub struct Opener {
    cipher: ChaCha20Poly1305,
    highest: u64,
    seen: Vec<u64>,
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&counter.to_le_bytes());
    *Nonce::from_slice(&n)
}

impl Sealer {
    /// Wrap the encoded message `plain` into `out`.
    pub fn seal(&self, plain: &[u8], out: &mut Vec<u8>) {
        let c = self.counter.fetch_add(1, Ordering::Relaxed);
        out.clear();
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(KIND_SEALED);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&c.to_le_bytes());
        let ct = self
            .cipher
            .encrypt(&nonce(c), Payload { msg: plain, aad: &out[..SEALED_HEADER] })
            .expect("ChaCha20-Poly1305 encryption cannot fail for small inputs");
        out.extend_from_slice(&ct);
    }
}

const WINDOW: usize = 1024;

impl Opener {
    /// Authenticate and decrypt `buf` into `out`. `false` for anything that
    /// is not a valid, fresh datagram from the peer.
    pub fn open(&mut self, buf: &[u8], out: &mut Vec<u8>) -> bool {
        if !is_sealed(buf) || buf.len() < SEAL_OVERHEAD {
            return false;
        }
        let mut cb = [0u8; 8];
        cb.copy_from_slice(&buf[COMMON_LEN..SEALED_HEADER]);
        let c = u64::from_le_bytes(cb);
        if c + WINDOW as u64 <= self.highest || self.seen[c as usize % WINDOW] == c {
            return false;
        }
        let Ok(plain) = self.cipher.decrypt(&nonce(c), Payload { msg: &buf[SEALED_HEADER..], aad: &buf[..SEALED_HEADER] }) else {
            return false;
        };
        self.seen[c as usize % WINDOW] = c;
        self.highest = self.highest.max(c);
        out.clear();
        out.extend_from_slice(&plain);
        true
    }
}

struct Derived {
    r2s: [u8; 32],
    s2r: [u8; 32],
    confirm: [u8; 32],
}

fn derive(shared: &[u8], nonce: u64) -> Derived {
    let hk = Hkdf::<Sha256>::new(Some(b"crossfeed v4 pairing"), shared);
    let mut d = Derived { r2s: [0; 32], s2r: [0; 32], confirm: [0; 32] };
    let n = nonce.to_le_bytes();
    for (label, dst) in [(&b"r2s"[..], &mut d.r2s), (b"s2r", &mut d.s2r), (b"confirm", &mut d.confirm)] {
        hk.expand_multi_info(&[label, &n], dst).expect("32 bytes is a valid HKDF length");
    }
    d
}

fn pair(send: &[u8; 32], recv: &[u8; 32]) -> (Sealer, Opener) {
    (
        Sealer { cipher: ChaCha20Poly1305::new(Key::from_slice(send)), counter: AtomicU64::new(1) },
        Opener { cipher: ChaCha20Poly1305::new(Key::from_slice(recv)), highest: 0, seen: vec![u64::MAX; WINDOW] },
    )
}

/// Receiver half of a handshake.
pub struct PairingStart {
    state: Spake2<Ed25519Group>,
    pub nonce: u64,
    pub message: Vec<u8>,
}

pub fn start_pairing(code: &str) -> PairingStart {
    let (state, message) =
        Spake2::<Ed25519Group>::start_a(&Password::new(code.as_bytes()), &Identity::new(ID_RECEIVER), &Identity::new(ID_SENDER));
    PairingStart { state, nonce: random_u64(), message }
}

impl PairingStart {
    pub fn finish(self, sender_message: &[u8], confirm: &[u8; 32]) -> Result<(Sealer, Opener), PairError> {
        let shared = self.state.finish(sender_message).map_err(|_| PairError::Protocol)?;
        let d = derive(&shared, self.nonce);
        // Constant-time comparison of the confirmation tag.
        if d.confirm.iter().zip(confirm).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 {
            return Err(PairError::WrongCode);
        }
        Ok(pair(&d.r2s, &d.s2r))
    }
}

/// Sender half: answer a receiver's request. Always "succeeds"; if the codes
/// differ the keys are useless and the receiver reports a wrong code.
pub struct PairingReply {
    pub message: Vec<u8>,
    pub confirm: [u8; 32],
    pub sealer: Sealer,
    pub opener: Opener,
}

pub fn answer_pairing(code: &str, nonce: u64, receiver_message: &[u8]) -> Result<PairingReply, PairError> {
    let (state, message) =
        Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &Identity::new(ID_RECEIVER), &Identity::new(ID_SENDER));
    let shared = state.finish(receiver_message).map_err(|_| PairError::Protocol)?;
    let d = derive(&shared, nonce);
    let (sealer, opener) = pair(&d.s2r, &d.r2s);
    Ok(PairingReply { message, confirm: d.confirm, sealer, opener })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake(rx_code: &str, tx_code: &str) -> Result<((Sealer, Opener), PairingReply), PairError> {
        let a = start_pairing(rx_code);
        let nonce = a.nonce;
        let reply = answer_pairing(tx_code, nonce, &a.message)?;
        let rx = a.finish(&reply.message, &reply.confirm)?;
        Ok((rx, reply))
    }

    #[test]
    fn matching_codes_talk_both_ways() {
        let ((rx_seal, mut rx_open), mut tx) = handshake("482913", "482913").unwrap();
        let (mut wire, mut plain) = (Vec::new(), Vec::new());
        rx_seal.seal(b"hello sender", &mut wire);
        assert!(tx.opener.open(&wire, &mut plain));
        assert_eq!(plain, b"hello sender");
        tx.sealer.seal(b"hello receiver", &mut wire);
        assert!(rx_open.open(&wire, &mut plain));
        assert_eq!(plain, b"hello receiver");
    }

    #[test]
    fn wrong_code_is_detected() {
        assert_eq!(handshake("482913", "482914").err(), Some(PairError::WrongCode));
    }

    #[test]
    fn rejects_replay_tamper_and_wrong_direction() {
        let ((rx_seal, _), mut tx) = handshake("000001", "000001").unwrap();
        let (mut wire, mut plain) = (Vec::new(), Vec::new());
        rx_seal.seal(b"once", &mut wire);
        assert!(tx.opener.open(&wire, &mut plain));
        assert!(!tx.opener.open(&wire, &mut plain), "replay accepted");
        rx_seal.seal(b"twice", &mut wire);
        let last = wire.len() - 1;
        wire[last] ^= 1;
        assert!(!tx.opener.open(&wire, &mut plain), "tampered datagram accepted");
        tx.sealer.seal(b"reflected", &mut wire);
        assert!(!tx.opener.open(&wire, &mut plain), "own datagram reflected back accepted");
    }

    #[test]
    fn out_of_order_within_window_is_fine() {
        let ((rx_seal, _), mut tx) = handshake("123456", "123456").unwrap();
        let mut packets = Vec::new();
        for i in 0..20u8 {
            let mut w = Vec::new();
            rx_seal.seal(&[i], &mut w);
            packets.push(w);
        }
        let mut plain = Vec::new();
        for i in (0..20).rev() {
            assert!(tx.opener.open(&packets[i], &mut plain));
        }
    }

    #[test]
    fn codes() {
        assert_eq!(normalize_code("482 913").as_deref(), Some("482913"));
        assert_eq!(normalize_code("48291"), None);
        assert_eq!(normalize_code("48291a"), None);
        let c = new_code();
        assert_eq!(c.len(), 6);
    }
}
