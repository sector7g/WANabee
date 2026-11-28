// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! HAProxy config generation (design doc §8).
//!
//! WANabee's frontends go in /run/wanabee/haproxy.cfg, which a runtime systemd drop-in
//! (/run/systemd/system/...) makes the haproxy service load. Both live in /run, so a reboot
//! removes them (D-28).

use crate::binding::Binding;
use crate::profile::Profile;

pub const MAIN_CFG: &str = "/etc/haproxy/haproxy.cfg";
pub const OWN_CFG: &str = "/run/wanabee/haproxy.cfg";
pub const DROPIN: &str = "/run/systemd/system/haproxy.service.d/wanabee.conf";

/// Debian's unit runs `haproxy -f $CONFIG ...`; systemd splits an unbraced $VAR on spaces,
/// so this makes HAProxy load both files, for start, reload and the reload-time check.
pub fn dropin_text(main_cfg: &str, own_cfg: &str) -> String {
    format!(
        "# Written by `wanabee apply`; removed by `wanabee clear` and by any reboot (/run).\n[Service]\nEnvironment=\"CONFIG={main_cfg} -f {own_cfg}\"\n"
    )
}

pub const HEADER: &str = "# Managed by WANabee. Do not edit: `wanabee apply/clear` rewrites this file.\n";

/// At least 10 x the worst-case target RTT; floors 30s connect, 300s client/server.
pub fn timeouts(p: &Profile) -> (u64, u64) {
    let worst_rtt_s = (p.down.delay_ms + p.up.delay_ms + 3.0 * (p.down.jitter_ms + p.up.jitter_ms)) / 1000.0;
    let ten = (10.0 * worst_rtt_s).round_ties_even() as u64;
    (ten.max(30), ten.max(300))
}

pub fn render(bindings: &[&Binding]) -> String {
    let mut out = String::from(HEADER);
    for b in bindings {
        // impair-only binding: no frontend of WANabee's
        let Some(backend) = &b.backend else { continue };
        let (connect, idle) = timeouts(&b.target);
        let name = format!("wb_{}", b.port);
        let addr = match &b.bind_ip {
            Some(ip) if ip.contains(':') => format!("[{ip}]"),
            Some(ip) => ip.clone(),
            None => String::new(),
        };
        out.push_str(&format!(
            "
frontend {name}
    mode tcp
    bind {addr}:{port}
    timeout client {idle}s
    option tcplog
    default_backend {name}_be

backend {name}_be
    mode tcp
    timeout connect {connect}s
    timeout server {idle}s
    server s1 {backend}
",
            port = b.port
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::{make_binding, Spec};
    use crate::compensate::Baseline;
    use crate::profile::get;

    fn binding(port: u16, backend: Option<&str>) -> Binding {
        let spec = Spec {
            backend: backend.map(String::from),
            baseline: Some(Baseline::rtt(2.0, 0.0, "manual")),
            ..Default::default()
        };
        make_binding(get("transatlantic-mpls").unwrap(), port, "enp1s0", spec)
    }

    // test_core.py::test_haproxy_render
    #[test]
    fn haproxy_render() {
        let (b1, b2) = (binding(8443, Some("10.0.0.20:443")), binding(9443, None));
        let cfg = render(&[&b1, &b2]);
        assert!(cfg.contains("bind :8443") && cfg.contains("server s1 10.0.0.20:443") && cfg.contains("mode tcp"));
        assert!(!cfg.contains("9443"));
        assert_eq!(timeouts(&get("satellite-geo").unwrap()), (30, 300));
        assert!(cfg.starts_with(HEADER));
    }

    #[test]
    fn frontend_can_listen_on_one_address() {
        let mut b = binding(8443, Some("10.0.0.20:443"));
        b.bind_ip = Some("192.0.2.10".into());
        assert!(render(&[&b]).contains("bind 192.0.2.10:8443"));
        b.bind_ip = Some("fd00::5".into());
        assert!(render(&[&b]).contains("bind [fd00::5]:8443"));
    }

}
