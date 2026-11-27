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
    #[cfg(unix)]
    stamp::enable(&u);
    u.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(u)
}

/// Receive one datagram together with the local time it arrived, on the
/// [`crossfeed_audio::now_ns`] timeline.
///
/// Clock exchanges stamp receipt (t2 on the sender, t4 on the receiver)
/// with this. On Unix the kernel records the arrival (SO_TIMESTAMP), so the
/// time a datagram waits in the socket buffer while the loop is busy (relaying
/// group state, decrypting, waiting on a lock) no longer counts as network
/// delay. Elsewhere, or when the kernel gives no stamp, it is the time the
/// call returned, as before.
pub fn recv_stamped(sock: &UdpSocket, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr, i64)> {
    #[cfg(unix)]
    {
        stamp::recv(sock, buf)
    }
    #[cfg(not(unix))]
    {
        let (n, from) = sock.recv_from(buf)?;
        Ok((n, from, crossfeed_audio::now_ns()))
    }
}

#[cfg(unix)]
mod stamp {
    use std::mem::{size_of, zeroed, MaybeUninit};
    use std::net::{SocketAddr, UdpSocket};
    use std::os::fd::AsRawFd;

    use crossfeed_audio::now_ns;

    pub fn enable(sock: &UdpSocket) {
        let on: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                sock.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_TIMESTAMP,
                &on as *const _ as *const libc::c_void,
                size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }

    // Field widths differ between platforms (time_t, suseconds_t), so the
    // casts are needed on some and redundant on others.
    #[allow(clippy::unnecessary_cast)]
    fn realtime_ns() -> i64 {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) };
        ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
    }

    #[allow(clippy::unnecessary_cast)]
    pub fn recv(sock: &UdpSocket, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr, i64)> {
        let mut addr: MaybeUninit<libc::sockaddr_storage> = MaybeUninit::zeroed();
        let mut iov = libc::iovec { iov_base: buf.as_mut_ptr() as *mut libc::c_void, iov_len: buf.len() };
        // Room for one SO_TIMESTAMP control message (a timeval) and slack.
        let mut control = [0u64; 16];
        let mut msg: libc::msghdr = unsafe { zeroed() };
        msg.msg_name = addr.as_mut_ptr() as *mut libc::c_void;
        msg.msg_namelen = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = size_of::<[u64; 16]>() as _;

        let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, 0) };
        // Both clocks are read right after the call returns; the kernel's
        // stamp is on the realtime clock, so convert it as "this long ago".
        let (mono, real) = (now_ns(), realtime_ns());
        if n < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let from = sockaddr_to_std(unsafe { addr.assume_init_ref() }).ok_or_else(|| std::io::Error::other("unknown address family"))?;

        let mut arrived = mono;
        unsafe {
            let mut c = libc::CMSG_FIRSTHDR(&msg);
            while !c.is_null() {
                if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_TIMESTAMP {
                    let tv = std::ptr::read_unaligned(libc::CMSG_DATA(c) as *const libc::timeval);
                    let stamped = tv.tv_sec as i64 * 1_000_000_000 + tv.tv_usec as i64 * 1_000;
                    let age = real - stamped;
                    // A wall-clock step (NTP, user change) between the stamp
                    // and now would give a nonsense age: keep the plain time.
                    if (0..1_000_000_000).contains(&age) {
                        arrived = mono - age;
                    }
                }
                c = libc::CMSG_NXTHDR(&msg, c);
            }
        }
        Ok((n as usize, from, arrived))
    }

    fn sockaddr_to_std(a: &libc::sockaddr_storage) -> Option<SocketAddr> {
        match a.ss_family as libc::c_int {
            libc::AF_INET => {
                let a = unsafe { &*(a as *const _ as *const libc::sockaddr_in) };
                let ip = std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                Some(SocketAddr::from((ip, u16::from_be(a.sin_port))))
            }
            libc::AF_INET6 => {
                let a = unsafe { &*(a as *const _ as *const libc::sockaddr_in6) };
                let ip = std::net::Ipv6Addr::from(a.sin6_addr.s6_addr);
                Some(std::net::SocketAddrV6::new(ip, u16::from_be(a.sin6_port), a.sin6_flowinfo, a.sin6_scope_id).into())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// A datagram that waits in the socket buffer is stamped with its
    /// arrival, not with the time it was read (Unix); elsewhere the stamp
    /// is the read time.
    #[test]
    fn stamp_is_arrival_not_read_time() {
        let rx = udp(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let tx = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut buf = [0u8; 64];
        // Linux switches packet timestamping on lazily (deferred work after
        // the first SO_TIMESTAMP socket), so the first few datagrams can
        // carry the read time. Real sessions exchange thousands; the test
        // warms up until a stamp shows the wait, for at most a second.
        if cfg!(unix) {
            for _ in 0..50 {
                tx.send_to(b"warm-up", rx.local_addr().unwrap()).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                let (_, _, at) = recv_stamped(&rx, &mut buf).unwrap();
                if crossfeed_audio::now_ns() - at > 15_000_000 {
                    break;
                }
            }
        }
        tx.send_to(b"hello", rx.local_addr().unwrap()).unwrap();
        let sent = crossfeed_audio::now_ns();
        std::thread::sleep(Duration::from_millis(40));
        let (n, from, at) = recv_stamped(&rx, &mut buf).unwrap();
        let read = crossfeed_audio::now_ns();
        assert_eq!(&buf[..n], b"hello");
        assert_eq!(from, tx.local_addr().unwrap());
        assert!(at <= read, "stamp {at} after read {read}");
        if cfg!(unix) {
            // Arrived right after the send; read 40+ ms later.
            assert!(at - sent < 20_000_000, "stamped {} ms after send", (at - sent) as f64 / 1e6);
            assert!(read - at >= 35_000_000, "waited only {} ms", (read - at) as f64 / 1e6);
        }
    }

    #[test]
    fn read_timeout_still_errors() {
        let rx = udp(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let mut buf = [0u8; 8];
        let e = recv_stamped(&rx, &mut buf).unwrap_err();
        assert!(matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut), "{e:?}");
    }
}
