use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

/// UDP socket with large buffers and DSCP EF (expedited forwarding), which
/// Wi-Fi WMM maps to the voice access category.
pub fn udp(bind: SocketAddr) -> std::io::Result<UdpSocket> {
    let s = Socket::new(Domain::for_address(bind), Type::DGRAM, Some(Protocol::UDP))?;
    let _ = s.set_recv_buffer_size(1 << 20);
    let _ = s.set_send_buffer_size(1 << 20);
    if bind.is_ipv4() {
        let _ = s.set_tos_v4(0xB8);
    }
    s.bind(&bind.into())?;
    let u: UdpSocket = s.into();
    u.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(u)
}
