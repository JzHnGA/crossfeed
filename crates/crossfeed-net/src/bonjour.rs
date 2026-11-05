//! Browsing with Apple's DNS-SD API (libSystem). On iOS raw multicast
//! sockets need a special entitlement; the system Bonjour service does not,
//! only `NSBonjourServices` + `NSLocalNetworkUsageDescription` in Info.plist.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use crate::discovery::{Peer, Role};

type Ref = *mut c_void;
const NO_ERR: i32 = 0;
const FLAG_ADD: u32 = 0x2;
const PROTO_IPV4: u32 = 0x01;

type BrowseCb = extern "C" fn(Ref, u32, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
type ResolveCb = extern "C" fn(Ref, u32, u32, i32, *const c_char, *const c_char, u16, u16, *const u8, *mut c_void);
type AddrCb = extern "C" fn(Ref, u32, u32, i32, *const c_char, *const libc::sockaddr, u32, *mut c_void);

extern "C" {
    fn DNSServiceBrowse(r: *mut Ref, flags: u32, ifi: u32, regtype: *const c_char, domain: *const c_char, cb: BrowseCb, ctx: *mut c_void) -> i32;
    fn DNSServiceResolve(r: *mut Ref, flags: u32, ifi: u32, name: *const c_char, regtype: *const c_char, domain: *const c_char, cb: ResolveCb, ctx: *mut c_void) -> i32;
    fn DNSServiceGetAddrInfo(r: *mut Ref, flags: u32, ifi: u32, proto: u32, host: *const c_char, cb: AddrCb, ctx: *mut c_void) -> i32;
    fn DNSServiceRefSockFD(r: Ref) -> c_int;
    fn DNSServiceProcessResult(r: Ref) -> i32;
    fn DNSServiceRefDeallocate(r: Ref);
}

/// Pump `r` until `done()` or `deadline`.
fn pump(r: Ref, deadline: Instant, mut done: impl FnMut() -> bool) {
    let fd = unsafe { DNSServiceRefSockFD(r) };
    while !done() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || fd < 0 {
            return;
        }
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let n = unsafe { libc::poll(&mut p, 1, left.as_millis().min(i32::MAX as u128) as c_int) };
        if n <= 0 || unsafe { DNSServiceProcessResult(r) } != NO_ERR {
            return;
        }
    }
}

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

extern "C" fn on_browse(_: Ref, flags: u32, ifi: u32, err: i32, name: *const c_char, regtype: *const c_char, domain: *const c_char, ctx: *mut c_void) {
    if err == NO_ERR && flags & FLAG_ADD != 0 {
        let v = unsafe { &mut *(ctx as *mut Vec<(String, String, String, u32)>) };
        v.push((cstr(name), cstr(regtype), cstr(domain), ifi));
    }
}

#[derive(Default)]
struct Resolved {
    host: String,
    port: u16,
    txt: Vec<(String, String)>,
    done: bool,
}

extern "C" fn on_resolve(_: Ref, _: u32, _: u32, err: i32, _: *const c_char, host: *const c_char, port: u16, len: u16, txt: *const u8, ctx: *mut c_void) {
    let r = unsafe { &mut *(ctx as *mut Resolved) };
    r.done = true;
    if err != NO_ERR {
        return;
    }
    r.host = cstr(host);
    r.port = u16::from_be(port);
    let bytes = if txt.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(txt, len as usize) } };
    let mut i = 0;
    while i < bytes.len() {
        let n = bytes[i] as usize;
        let item = &bytes[(i + 1).min(bytes.len())..(i + 1 + n).min(bytes.len())];
        let s = String::from_utf8_lossy(item);
        if let Some((k, v)) = s.split_once('=') {
            r.txt.push((k.to_string(), v.to_string()));
        }
        i += 1 + n;
    }
}

extern "C" fn on_addr(_: Ref, _: u32, _: u32, err: i32, _: *const c_char, addr: *const libc::sockaddr, _: u32, ctx: *mut c_void) {
    let out = unsafe { &mut *(ctx as *mut Option<Ipv4Addr>) };
    if err == NO_ERR && !addr.is_null() && unsafe { (*addr).sa_family } as c_int == libc::AF_INET {
        let a = unsafe { &*(addr as *const libc::sockaddr_in) };
        *out = Some(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)));
    }
}

pub fn browse(service: &str, wait: Duration) -> Result<Vec<Peer>, crate::Error> {
    let regtype = CString::new(service.trim_end_matches(".local.").trim_end_matches('.'))?;
    let mut found: Vec<(String, String, String, u32)> = Vec::new();
    let mut r: Ref = std::ptr::null_mut();
    let e = unsafe { DNSServiceBrowse(&mut r, 0, 0, regtype.as_ptr(), std::ptr::null(), on_browse, &mut found as *mut _ as *mut c_void) };
    if e != NO_ERR {
        return Err(format!("Bonjour browse failed ({e}); is local-network access allowed?").into());
    }
    pump(r, Instant::now() + wait.mul_f32(0.6), || false);
    unsafe { DNSServiceRefDeallocate(r) };
    found.sort();
    found.dedup();

    let mut peers = Vec::new();
    // Each entry gets its own short budget so a stale record cannot starve the rest.
    let cap = Instant::now() + wait.max(Duration::from_secs(2));
    for (name, rt, domain, ifi) in found {
        let (n, t, d) = (CString::new(name.clone())?, CString::new(rt)?, CString::new(domain)?);
        let resolve_until = (Instant::now() + Duration::from_millis(500)).min(cap);
        let mut res = Resolved::default();
        let mut rr: Ref = std::ptr::null_mut();
        if unsafe { DNSServiceResolve(&mut rr, 0, ifi, n.as_ptr(), t.as_ptr(), d.as_ptr(), on_resolve, &mut res as *mut _ as *mut c_void) } != NO_ERR {
            continue;
        }
        pump(rr, resolve_until, || res.done);
        unsafe { DNSServiceRefDeallocate(rr) };
        if res.host.is_empty() {
            continue;
        }
        let host = CString::new(res.host.clone())?;
        let mut ip: Option<Ipv4Addr> = None;
        let mut ar: Ref = std::ptr::null_mut();
        if unsafe { DNSServiceGetAddrInfo(&mut ar, 0, ifi, PROTO_IPV4, host.as_ptr(), on_addr, &mut ip as *mut _ as *mut c_void) } == NO_ERR {
            pump(ar, resolve_until.max(Instant::now() + Duration::from_millis(300)), || ip.is_some());
            unsafe { DNSServiceRefDeallocate(ar) };
        }
        let Some(ip) = ip else { continue };
        let get = |k: &str| res.txt.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        peers.push(Peer {
            name: get("name").unwrap_or(name),
            role: if get("role").as_deref() == Some("sender") { Role::Sender } else { Role::Receiver },
            os: get("os").unwrap_or_else(|| "?".into()),
            addr: SocketAddr::new(IpAddr::V4(ip), res.port),
            protocol: get("v").and_then(|v| v.parse().ok()).unwrap_or(0),
        });
    }
    // One entry per service: prefer a LAN address over loopback.
    peers.sort_by(|a, b| (a.name.clone(), a.addr.ip().is_loopback()).cmp(&(b.name.clone(), b.addr.ip().is_loopback())));
    peers.dedup_by(|a, b| a.name == b.name && a.role == b.role);
    Ok(peers)
}
