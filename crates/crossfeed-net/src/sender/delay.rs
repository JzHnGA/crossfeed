//! The shared target delay: the user's base delay, raised in auto mode for
//! slow outputs and, always, for a device that asked for more headroom after
//! a network hole.

use super::*;

impl SenderHandle {
    /// Largest shared delay any device has asked for after a long network
    /// hole (ms, absolute; 0 = none), with the device that asked. See
    /// `Report::headroom_need_ms`.
    fn network_need(&self) -> (f64, String) {
        let mut need = (0.0f64, String::new());
        if let Some(n) = &self.shared.local_net {
            let ms = n.lock().unwrap().stats().headroom_need_ms;
            if ms > need.0 {
                need = (ms, self.name.clone());
            }
        }
        for p in self.peers() {
            if let Some(r) = &p.report {
                if r.headroom_need_ms as f64 > need.0 {
                    need = (r.headroom_need_ms as f64, p.name.clone());
                }
            }
        }
        need
    }

    /// Auto mode: the shared delay must cover the slowest device's output
    /// latency (Bluetooth ≈ 150–300 ms, AirPlay ≈ 2 s) plus any negative
    /// trim, with headroom for the network; otherwise that device can only
    /// buffer. Raises promptly, lowers with hysteresis. Latency reports
    /// are smoothed per device so a jittery driver cannot oscillate the
    /// delay (each change re-seeks every device).
    ///
    /// Network holes count too, in both modes: a device that had to
    /// re-buffer after a long Wi-Fi burst asks for a larger total delay
    /// (`network_need`), and the whole group moves to it together. Without
    /// this the device would play late on its own — an audible echo
    /// against the others — until its headroom decayed a minute later.
    pub(super) fn adapt_delay(&self) {
        const HEADROOM_MS: f64 = 130.0;
        let auto = self.auto_delay.load(Ordering::Relaxed);
        let mut need = (0.0f64, String::new());
        let mut consider = |name: &str, latency_ms: f64, offset_ms: f64, transport: Transport| {
            let latency_ms = self.smoothed_latency(name, latency_ms);
            let n = latency_ms + (-offset_ms).max(0.0) + HEADROOM_MS;
            if n > need.0 {
                let trim = if offset_ms < 0.0 { format!(", trim {offset_ms:.0} ms") } else { String::new() };
                need = (n, format!("{name} ({}, {latency_ms:.0} ms{trim})", transport.label()));
            }
        };
        if auto {
            if let Some((t, l)) = self.local_output_info() {
                consider(&self.name.clone(), l, self.shared.local_offset_ns.load(Ordering::Relaxed) as f64 / 1e6, t);
            }
            for p in self.peers() {
                if let Some(r) = &p.report {
                    let label = if r.output.is_empty() { p.name.clone() } else { format!("{} · {}", p.name, r.output) };
                    consider(&label, r.output_latency_ms as f64, r.user_offset_ms as f64, Transport::from_u8(r.transport));
                }
            }
        }
        let (net_ms, net_who) = self.network_need();
        if net_ms > need.0 {
            need = (net_ms, format!("{net_who} (network re-buffer)"));
        }
        let base = self.base_delay_ns.load(Ordering::Relaxed) as f64 / 1e6;
        let want = (need.0.max(base) / 10.0).ceil() * 10.0;
        let want = want.min(3000.0);
        let cur = self.target_delay_ns() as f64 / 1e6;
        *self.delay_reason.lock().unwrap() = if need.0 > base { need.1 } else { String::new() };
        // Raise only for a full step above (the report jittered around a
        // step boundary would otherwise flip the delay back and forth);
        // lower with a wide margin.
        if want > cur + 9.0 || want < cur - 50.0 {
            self.apply_delay((want * 1e6) as i64);
        }
    }

    /// Floor of the driver's reported latency: drops apply immediately,
    /// rises only after [`LATENCY_FLOOR_HOLD`] so one jittery report
    /// cannot move the shared delay.
    fn smoothed_latency(&self, key: &str, ms: f64) -> f64 {
        const LATENCY_FLOOR_HOLD: Duration = Duration::from_secs(3);
        let mut m = self.latency_floor.lock().unwrap();
        let e = m.entry(key.to_string()).or_insert((ms, Instant::now()));
        // Follow drops instantly, rise only after a hold: one jittery report
        // (a Bluetooth buffer position) must not move the shared delay.
        if ms < e.0 || e.1.elapsed() >= LATENCY_FLOOR_HOLD {
            e.0 = ms;
            e.1 = Instant::now();
        }
        e.0
    }

    /// Auto shared delay on/off (on by default).
    pub fn set_auto_delay(&self, on: bool) {
        self.auto_delay.store(on, Ordering::Relaxed);
        if !on {
            self.apply_delay(self.base_delay_ns.load(Ordering::Relaxed));
            self.delay_reason.lock().unwrap().clear();
        }
    }

    /// The delay the user asked for (auto mode's minimum).
    pub fn base_delay_ns(&self) -> i64 {
        self.base_delay_ns.load(Ordering::Relaxed)
    }

    pub fn auto_delay(&self) -> bool {
        self.auto_delay.load(Ordering::Relaxed)
    }

    /// Which device forced the shared delay up, if any.
    pub fn delay_reason(&self) -> String {
        self.delay_reason.lock().unwrap().clone()
    }

    /// Set the shared delay (in auto mode: the minimum; slow devices may
    /// raise it). Every device re-seeks once.
    pub fn set_target_delay_ns(&self, ns: i64) {
        self.base_delay_ns.store(ns, Ordering::Relaxed);
        if self.auto_delay.load(Ordering::Relaxed) {
            self.adapt_delay();
            if self.target_delay_ns() != ns && self.delay_reason().is_empty() {
                self.apply_delay(ns);
            }
        } else {
            self.apply_delay(ns);
        }
    }

    fn apply_delay(&self, ns: i64) {
        self.shared.target_delay_ns.store(ns, Ordering::Relaxed);
        if let Some(n) = &self.shared.local_net {
            n.lock().unwrap().set_target_delay_ns(ns);
        }
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        welcome(&self.shared, &mut out);
        for (addr, p) in self.shared.peers.lock().unwrap().iter().filter(|(_, p)| p.subscribed) {
            p.sealer.seal(&out, &mut sealed);
            let _ = self.socket.send_to(&sealed, addr);
        }
    }

    pub fn target_delay_ns(&self) -> i64 {
        self.shared.target_delay_ns.load(Ordering::Relaxed)
    }
}
