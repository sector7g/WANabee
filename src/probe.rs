// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Baseline measurement of the real path (design doc §6.2).
//!
//! path = client <-> proxy leg + proxy <-> backend leg, both measured from this host.
//!   backend leg: TCP connect time (SYN -> SYN-ACK) to the backend.
//!   client leg:  only when the client is named (--client): ICMP ping to it. If it doesn't
//!                answer (a firewall), the leg is left out with a warning.

use crate::compensate::Baseline;
use crate::stats::{parse_ping_rtt, summarize};
use std::collections::BTreeMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Command;
use std::time::{Duration, Instant};

/// Split `host:port` (also `[v6]:port`).
/// `host:port` or `[v6]:port`. The host must be an IP address or a valid host name, and the port
/// 1-65535: anything else is refused, since a backend ends up in HAProxy's configuration.
pub fn split_host_port(target: &str) -> Option<(String, u16)> {
    let (host, port) = target.rsplit_once(':')?;
    let port: u16 = port.parse().ok().filter(|p| *p > 0)?;
    let host = match host.strip_prefix('[') {
        Some(inner) => inner.strip_suffix(']').filter(|h| h.parse::<std::net::Ipv6Addr>().is_ok())?,
        None => host,
    };
    valid_host(host).then(|| (host.to_string(), port))
}

/// An IP address, or a DNS name: dot-separated labels of letters, digits and '-' (not at either
/// end of a label), 253 characters at most.
pub fn valid_host(host: &str) -> bool {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    host.len() <= 253
        && !host.is_empty()
        && host.split('.').all(|l| {
            !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// One timed TCP connect in ms, or None if it failed.
pub fn tcp_connect_rtt(host: &str, port: u16, timeout: Duration) -> Option<f64> {
    let t0 = Instant::now();
    let addrs = (host, port).to_socket_addrs().ok()?;
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return Some(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    None
}

/// How many connects in a row may fail, with none answered, before the backend is called
/// unavailable (rather than trying all `n`).
pub const GIVE_UP_AFTER: usize = 10;

pub fn tcp_connect_rtts(host: &str, port: u16, n: usize) -> (Vec<f64>, usize) {
    let (mut rtts, mut fails) = (vec![], 0);
    for _ in 0..n {
        if rtts.is_empty() && fails >= GIVE_UP_AFTER {
            break;
        }
        match tcp_connect_rtt(host, port, Duration::from_secs(1)) {
            Some(r) => rtts.push(r),
            None => fails += 1,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    (rtts, fails)
}

pub fn ping_rtts(host: &str, n: usize) -> (Vec<f64>, usize) {
    let out = Command::new("ping").args(["-n", "-c", &n.to_string(), "-i", "0.2", "-W", "1", host]).output();
    let Ok(out) = out else { return (vec![], n) };
    let rtts: Vec<f64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.contains("time="))
        .filter_map(parse_ping_rtt)
        .collect();
    let lost = n.saturating_sub(rtts.len());
    (rtts, lost)
}

/// Shown when the client doesn't answer ping.
pub const BACKEND_UNANSWERED_WARNING: &str = "backend not answering: nothing to measure, so no compensation (the profile's values are applied as they are); clients will fail to connect until it answers";
pub const CLIENT_UNANSWERED_WARNING: &str = "client leg not measured: the client doesn't answer ping (often its firewall), so the baseline is the backend leg only; allow ICMP echo on the client to include it";

#[derive(Debug, Clone, PartialEq)]
pub struct LegReport {
    pub method: String,
    pub median_ms: f64,
    pub jitter_ms: f64,
    pub samples: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub legs: BTreeMap<String, LegReport>,
    pub observed_loss_pct: f64,
    /// a client was given but didn't answer ping, so its leg is left out
    pub client_unanswered: bool,
    /// the backend didn't answer any connect, so there is no baseline to subtract
    pub backend_unanswered: bool,
}

impl Report {
    /// Per-leg [median, spread], the controller's starting point.
    pub fn legs(&self) -> BTreeMap<String, [f64; 2]> {
        self.legs.iter().map(|(k, r)| (k.clone(), [r.median_ms, r.jitter_ms])).collect()
    }

    /// Per-leg measurement method: tcp, icmp, or "no reply" for an unanswered client.
    pub fn methods(&self) -> BTreeMap<String, String> {
        let mut m: BTreeMap<String, String> = self.legs.iter().map(|(k, r)| (k.clone(), r.method.clone())).collect();
        if self.client_unanswered {
            m.insert("client".into(), "no reply".into());
        }
        if self.backend_unanswered {
            m.insert("backend".into(), "no reply".into());
        }
        m
    }
}

/// Measure both legs.
pub fn measure(backend: Option<&str>, client: Option<&str>, samples: usize, log: &dyn Fn(&str)) -> Result<(Baseline, Report), String> {
    let mut report = Report::default();
    let (mut med_total, mut var_total, mut keep) = (0.0, 0.0, 1.0);

    if let Some(backend) = backend {
        let (host, port) = split_host_port(backend).ok_or_else(|| format!("backend must be host:port, got '{backend}'"))?;
        log(&format!("backend leg: {samples} TCP connects to {backend} ..."));
        let (rtts, fails) = tcp_connect_rtts(&host, port, samples);
        if rtts.is_empty() {
            // not an error: the link is applied anyway, uncompensated, and says so
            log(&format!("  no answer after {fails} connects: applying without compensation"));
            report.backend_unanswered = true;
            report.observed_loss_pct = 0.0;
            let b = Baseline { source: "unavailable".into(), ..Default::default() };
            return Ok((b, report));
        }
        let (med, jit) = summarize(&rtts);
        report.legs.insert(
            "backend".into(),
            LegReport { method: "tcp".into(), median_ms: med, jitter_ms: jit, samples: rtts.len(), failed: fails },
        );
        med_total += med;
        var_total += jit * jit;
        keep *= 1.0 - fails as f64 / samples as f64;
    }

    if let Some(client) = client {
        log(&format!("client leg: {samples} pings to {client} ..."));
        let (rtts, lost) = ping_rtts(client, samples);
        if rtts.is_empty() {
            report.client_unanswered = true;
            log("  no reply (often the client's firewall): leaving the client leg out; the baseline is the backend leg only");
        } else {
            let (med, jit) = summarize(&rtts);
            report.legs.insert(
                "client".into(),
                LegReport { method: "icmp".into(), median_ms: med, jitter_ms: jit, samples: rtts.len(), failed: lost },
            );
            keep *= 1.0 - lost as f64 / samples as f64;
            med_total += med;
            var_total += jit * jit;
        }
    }

    // A short probe run can't resolve sub-percent loss, so loss is reported, not compensated
    // (design doc §6.2). Pass --baseline-loss to compensate a known loss.
    report.observed_loss_pct = ((1.0 - keep) * 100.0).max(0.0);
    let b = Baseline { rtt_ms: med_total, jitter_ms: var_total.sqrt(), loss_pct: 0.0, source: "measured".into(), ..Default::default() };
    Ok((b, report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("10.0.0.20:443"), Some(("10.0.0.20".into(), 443)));
        assert_eq!(split_host_port("[fd00::1]:8443"), Some(("fd00::1".into(), 8443)));
        assert_eq!(split_host_port("nohost"), None);
        assert_eq!(split_host_port("web-01.lab.example:443"), Some(("web-01.lab.example".into(), 443)));
        // nothing that could end up as extra HAProxy configuration, and no port 0
        for bad in ["10.0.0.20:0", "a b:80", "x\n  stats enable:80", "evil;id:80", "[not-v6]:80", "-x.example:80", "x..y:80", ":80"] {
            assert_eq!(split_host_port(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn tcp_connect_timing_against_a_local_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(tcp_connect_rtt("127.0.0.1", port, Duration::from_secs(1)).unwrap() < 1000.0);
        drop(l);
        assert!(tcp_connect_rtt("127.0.0.1", port, Duration::from_secs(1)).is_none());
    }

    #[test]
    fn an_unavailable_backend_is_a_warning_and_gives_up_after_ten_connects() {
        // nothing listens on port 1 here: every connect is refused at once
        let t0 = std::time::Instant::now();
        let (b, r) = measure(Some("127.0.0.1:1"), None, 50, &|_| {}).unwrap();
        assert!(r.backend_unanswered && r.legs.is_empty());
        assert_eq!((b.rtt_ms, b.source.as_str()), (0.0, "unavailable"));
        assert_eq!(r.methods()["backend"], "no reply");
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "{:?}", t0.elapsed()); // 10 tries, not 50
    }

}
