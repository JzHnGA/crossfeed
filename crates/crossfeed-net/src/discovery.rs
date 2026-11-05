//! Zero-config discovery over mDNS / DNS-SD (`_crossfeed._udp`).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::Error;

pub const SERVICE: &str = "_crossfeed._udp.local.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Sender,
    Receiver,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Role::Sender => "sender",
            Role::Receiver => "receiver",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Peer {
    pub name: String,
    pub role: Role,
    pub os: String,
    pub addr: SocketAddr,
    pub protocol: u8,
}

/// This machine's name as shown to other devices.
pub fn device_name() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        if unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..end]).to_string();
            return name.trim_end_matches(".local").to_string();
        }
    }
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "crossfeed".into())
}

/// A registered advertisement; withdrawn when dropped.
pub struct Advert {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advert {
    pub fn register(name: &str, role: Role, port: u16) -> Result<Self, Error> {
        // iOS: raw multicast needs an Apple entitlement and nothing browses
        // for receivers, so iOS receivers do not advertise.
        if cfg!(target_os = "ios") {
            return Err("advertising is not used on iOS".into());
        }
        let daemon = ServiceDaemon::new()?;
        let instance = format!("{name} ({})", role.as_str());
        let host = format!("{}.local.", name.replace([' ', '.'], "-"));
        let props = [
            ("role", role.as_str()),
            ("name", name),
            ("os", std::env::consts::OS),
            ("v", "7"),
        ];
        let info = ServiceInfo::new(SERVICE, &instance, &host, "", port, &props[..])?.enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon.register(info)?;
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Advert {
    fn drop(&mut self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(Duration::from_millis(300));
        }
        let _ = self.daemon.shutdown();
    }
}

/// Browse for `wait`, returning every resolved peer (IPv4 preferred).
pub fn browse(wait: Duration) -> Result<Vec<Peer>, Error> {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    if std::env::var_os("CROSSFEED_MDNS_SD").is_none() {
        return crate::bonjour::browse(SERVICE, wait);
    }
    browse_mdns(wait)
}

fn browse_mdns(wait: Duration) -> Result<Vec<Peer>, Error> {
    let daemon = ServiceDaemon::new()?;
    let rx = daemon.browse(SERVICE)?;
    let deadline = Instant::now() + wait;
    let mut found: HashMap<String, Peer> = HashMap::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let role = match info.get_property_val_str("role") {
                    Some("sender") => Role::Sender,
                    _ => Role::Receiver,
                };
                let mut addrs: Vec<IpAddr> = info.get_addresses().iter().map(|a| a.to_ip_addr()).collect();
                addrs.sort_by_key(|a| (!a.is_ipv4(), a.is_loopback()));
                let Some(ip) = addrs.first().copied() else { continue };
                found.insert(
                    info.get_fullname().to_string(),
                    Peer {
                        name: info.get_property_val_str("name").unwrap_or("?").to_string(),
                        role,
                        os: info.get_property_val_str("os").unwrap_or("?").to_string(),
                        addr: SocketAddr::new(ip, info.get_port()),
                        protocol: info.get_property_val_str("v").and_then(|v| v.parse().ok()).unwrap_or(0),
                    },
                );
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.shutdown();
    let mut peers: Vec<Peer> = found.into_values().collect();
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(peers)
}
