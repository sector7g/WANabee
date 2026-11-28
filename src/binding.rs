// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! A binding = one emulated port (proxied, or a local listener) with a profile, and what is applied for it.

use crate::clock;
use crate::compensate::{apply_baseline, Baseline};
use crate::profile::{self, Profile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Controller updates older than this mean the controller isn't running.
pub const CONTROLLER_STALE_S: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Compensate {
    Continuous,
    #[default]
    Once,
    Off,
}

impl Compensate {
    pub fn as_str(self) -> &'static str {
        match self {
            Compensate::Continuous => "continuous",
            Compensate::Once => "once",
            Compensate::Off => "off",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "continuous" => Some(Compensate::Continuous),
            "once" => Some(Compensate::Once),
            "off" => Some(Compensate::Off),
            _ => None,
        }
    }
}

impl fmt::Display for Compensate {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which traffic to the port is emulated. UDP is local mode only: HAProxy proxies TCP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
    Both,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
            Protocol::Both => "both",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tcp" => Some(Protocol::Tcp),
            "udp" => Some(Protocol::Udp),
            "both" => Some(Protocol::Both),
            _ => None,
        }
    }
    /// The IP protocols tc matches for this setting.
    pub fn ip_protos(self) -> &'static [&'static str] {
        match self {
            Protocol::Tcp => &["tcp"],
            Protocol::Udp => &["udp"],
            Protocol::Both => &["tcp", "udp"],
        }
    }
    /// How it's shown after a port: "", "/udp" or "/tcp+udp".
    pub fn suffix(self) -> &'static str {
        match self {
            Protocol::Tcp => "",
            Protocol::Udp => "/udp",
            Protocol::Both => "/tcp+udp",
        }
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One binding as kept in the state file. Field order matches the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub port: u16,
    pub iface: String,
    /// host:port; None = no proxy: impair a service already listening on this port (local mode)
    #[serde(default)]
    pub backend: Option<String>,
    /// the one address WANabee's frontend listens on; None = every address (older versions)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_ip: Option<String>,
    /// the only clients let through (tc drops the rest): an address or CIDR; None = anyone
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    /// tcp (and every binding from older versions), udp or both; udp and both are local mode only
    #[serde(default)]
    pub protocol: Protocol,
    pub target: Profile,
    #[serde(default)]
    pub baseline: Baseline,
    #[serde(default)]
    pub compensate: Compensate,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub applied_at: String,
    pub applied: Profile,
    /// client address the client leg is measured to
    #[serde(default)]
    pub client: Option<String>,
    /// host:port the backend leg is measured to
    #[serde(default)]
    pub probe: Option<String>,
    /// leg -> [median ms, spread ms], latest known
    #[serde(default)]
    pub legs: BTreeMap<String, [f64; 2]>,
    /// leg -> tcp | icmp | held | no reply
    #[serde(default)]
    pub leg_status: BTreeMap<String, String>,
    /// when the controller last changed netem
    #[serde(default)]
    pub last_adjust: String,
    /// when the controller last looked at this binding
    #[serde(default)]
    pub last_tick: String,
}

impl Binding {
    pub fn new(target: Profile, port: u16, iface: &str) -> Self {
        Binding {
            port,
            iface: iface.into(),
            applied: target.clone(),
            target,
            backend: None,
            bind_ip: None,
            allow: None,
            protocol: Protocol::Tcp,
            baseline: Baseline::default(),
            compensate: Compensate::Once,
            warnings: vec![],
            applied_at: String::new(),
            client: None,
            probe: None,
            legs: BTreeMap::new(),
            leg_status: BTreeMap::new(),
            last_adjust: String::new(),
            last_tick: String::new(),
        }
    }

    /// Work out `applied` and `warnings` from the target and the baseline.
    pub fn compute(mut self) -> Self {
        let none = Baseline::default();
        let b = if self.compensate == Compensate::Off { &none } else { &self.baseline };
        let (applied, warns) = apply_baseline(&self.target, b);
        self.applied = applied;
        self.warnings = profile::warnings(&self.target);
        self.warnings.extend(warns);
        if self.leg_status.get("backend").map(String::as_str) == Some("no reply") {
            self.warnings.push(crate::probe::BACKEND_UNANSWERED_WARNING.into());
        }
        if self.leg_status.get("client").map(String::as_str) == Some("no reply") {
            self.warnings.push(crate::probe::CLIENT_UNANSWERED_WARNING.into());
        }
        self
    }

    /// One line describing how this binding is being compensated right now.
    pub fn compensation_note(&self) -> String {
        if self.compensate != Compensate::Continuous {
            return self.compensate.to_string();
        }
        let seen = clock::age_seconds(if self.last_tick.is_empty() { &self.applied_at } else { &self.last_tick });
        match seen {
            None => return "continuous, CONTROLLER NOT RUNNING (holding the last settings)".into(),
            Some(s) if s > CONTROLLER_STALE_S => {
                return "continuous, CONTROLLER NOT RUNNING (holding the last settings)".into()
            }
            _ => {}
        }
        match clock::age_seconds(&self.last_adjust) {
            Some(a) => format!("continuous, last adjusted {a}s ago"),
            None => "continuous, no adjustment needed yet".into(),
        }
    }
}

/// Everything `wanabee apply` knows about a new binding, before it is computed.
#[derive(Debug, Clone, Default)]
pub struct Spec {
    pub backend: Option<String>,
    pub bind_ip: Option<String>,
    pub allow: Option<String>,
    pub protocol: Protocol,
    pub baseline: Option<Baseline>,
    pub compensate: Compensate,
    pub client: Option<String>,
    pub probe: Option<String>,
    pub legs: BTreeMap<String, [f64; 2]>,
    pub leg_status: BTreeMap<String, String>,
}

/// An address or CIDR block (`192.0.2.50`, `10.1.0.0/16`, `fd00::/64`), normalized; None if not one.
pub fn parse_allow(v: &str) -> Option<String> {
    let (ip, prefix) = match v.trim().split_once('/') {
        Some((ip, p)) => (ip, Some(p.parse::<u8>().ok()?)),
        None => (v.trim(), None),
    };
    let ip: std::net::IpAddr = ip.parse().ok()?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    match prefix {
        Some(p) if p > max => None,
        Some(p) => Some(format!("{ip}/{p}")),
        None => Some(ip.to_string()),
    }
}

pub fn make_binding(target: Profile, port: u16, iface: &str, spec: Spec) -> Binding {
    let mut b = Binding::new(target, port, iface);
    b.backend = spec.backend;
    b.bind_ip = spec.bind_ip;
    b.allow = spec.allow;
    b.protocol = spec.protocol;
    b.baseline = spec.baseline.unwrap_or_default();
    b.compensate = spec.compensate;
    b.client = spec.client;
    b.probe = spec.probe;
    b.legs = spec.legs;
    b.leg_status = spec.leg_status;
    b.compute()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::tests::binding;

    // test_controller.py::test_compensation_note
    #[test]
    fn compensation_note() {
        let mut b = binding(2.0, 0.0, None);
        assert_eq!(b.compensation_note(), "continuous, no adjustment needed yet");
        b.last_tick = clock::utcnow();
        b.last_adjust = b.last_tick.clone();
        assert!(b.compensation_note().starts_with("continuous, last adjusted"));
        b.last_tick = "2020-01-01T00:00:00+00:00".into();
        assert!(b.compensation_note().contains("NOT RUNNING"));
        b.compensate = Compensate::Once;
        assert_eq!(b.compensation_note(), "once");
    }

    #[test]
    fn off_ignores_the_baseline() {
        let p = profile::get("transatlantic-mpls").unwrap();
        let spec = Spec {
            baseline: Some(Baseline::rtt(10.0, 0.0, "manual")),
            compensate: Compensate::Off,
            ..Default::default()
        };
        assert_eq!(make_binding(p, 8443, "enp1s0", spec).applied.down.delay_ms, 40.0);
    }

    #[test]
    fn protocols_parse_and_older_state_is_tcp() {
        for p in [Protocol::Tcp, Protocol::Udp, Protocol::Both] {
            assert_eq!(Protocol::parse(p.as_str()), Some(p));
        }
        assert_eq!(Protocol::parse("sctp"), None);
        assert_eq!(Protocol::Both.ip_protos(), &["tcp", "udp"]);
        // a state file written before protocols existed has no "protocol": it's TCP
        let mut v = serde_json::to_value(binding(2.0, 0.0, None)).unwrap();
        v.as_object_mut().unwrap().remove("protocol");
        let b: Binding = serde_json::from_value(v).unwrap();
        assert_eq!(b.protocol, Protocol::Tcp);
    }

    #[test]
    fn allowed_clients_are_an_address_or_cidr() {
        assert_eq!(parse_allow("192.0.2.50").as_deref(), Some("192.0.2.50"));
        assert_eq!(parse_allow(" 10.1.0.0/16 ").as_deref(), Some("10.1.0.0/16"));
        assert_eq!(parse_allow("fd00::/64").as_deref(), Some("fd00::/64"));
        for bad in ["", "10.1.0.0/33", "host.example", "10.0.0.1/x", "fd00::/129"] {
            assert_eq!(parse_allow(bad), None, "{bad}");
        }
    }

}
