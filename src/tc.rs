// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Render the tc ruleset for a set of bindings (design doc §5).
//!
//! The whole tree is rendered from the full list of active bindings every time,
//! so apply, clear and rollback are all the same operation: tear down, rebuild.
//!
//! Per interface:
//!   downstream: HTB root on IFACE, default class 1:99 unshaped (SSH etc. untouched),
//!               one class + netem leaf per binding, flower filter on the port as source
//!               (TCP, or UDP too in local mode).
//!   upstream:   ingress qdisc on IFACE redirects the port as destination to the IFB device,
//!               which carries its own HTB tree + netem leaf per binding.

use crate::binding::Binding;
use crate::compensate::queue_limit;
use crate::profile::{Direction, LossModel};
use crate::units::{fmt_ms, fmt_pct, fmt_rate};

pub const IFB: &str = "ifb0";
/// trap 3: any rate makes netem keep packets in order
pub const ORDER_KEEPING_RATE: u64 = 10_000_000_000;

pub type Cmd = Vec<String>;

fn cmd(parts: &[&str]) -> Cmd {
    parts.iter().map(|s| s.to_string()).collect()
}

pub fn netem_args(d: &Direction, reorder_on_jitter: bool) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    if d.delay_ms > 0.0 || d.jitter_ms > 0.0 {
        a.extend(["delay".into(), fmt_ms(d.delay_ms)]);
        if d.jitter_ms > 0.0 {
            // trap 10: always name a distribution; bare jitter is uniform
            a.extend([fmt_ms(d.jitter_ms), "distribution".into(), d.distribution.to_string()]);
        }
    }
    let loss = &d.loss;
    if loss.model == LossModel::Random && loss.pct > 0.0 {
        a.extend(["loss".into(), "random".into(), fmt_pct(loss.pct)]);
    } else if loss.model == LossModel::Gemodel && loss.p > 0.0 {
        // trap 4: Gilbert-Elliott, never the broken correlation syntax
        a.extend(["loss".into(), "gemodel".into(), fmt_pct(loss.p), fmt_pct(loss.r)]);
    }
    if d.duplicate_pct > 0.0 {
        a.extend(["duplicate".into(), fmt_pct(d.duplicate_pct)]);
    }
    if d.corrupt_pct > 0.0 {
        a.extend(["corrupt".into(), fmt_pct(d.corrupt_pct)]);
    }
    if d.reorder_pct > 0.0 && d.delay_ms > 0.0 {
        a.extend(["reorder".into(), fmt_pct(d.reorder_pct)]);
    }
    let mut rate = d.rate_bps;
    if rate.is_none() && d.jitter_ms > 0.0 && !reorder_on_jitter {
        rate = Some(ORDER_KEEPING_RATE);
    }
    if let Some(r) = rate.filter(|r| *r > 0) {
        a.extend(["rate".into(), fmt_rate(r)]);
    }
    // trap 2: never the default limit of 1000
    a.extend(["limit".into(), queue_limit(d.rate_bps, d.delay_ms, d.jitter_ms).to_string()]);
    a
}

/// tc class minors and handles are hex.
fn cid(i: usize) -> usize {
    0x10 + i
}

pub fn handle_for(index: usize) -> String {
    format!("{:x}:", cid(index))
}

/// Commands that remove everything WANabee puts on an interface. Errors ignored.
pub fn teardown(iface: &str) -> Vec<Cmd> {
    vec![
        cmd(&["tc", "qdisc", "del", "dev", iface, "root"]),
        cmd(&["tc", "qdisc", "del", "dev", iface, "ingress"]),
        cmd(&["tc", "qdisc", "del", "dev", IFB, "root"]),
    ]
}

/// Commands to build the tree for `bindings`.
/// Ingress filter priorities from here on drop the packets of clients a binding doesn't allow.
const DROP_PRIO: usize = 1000;

pub fn build(iface: &str, bindings: &[&Binding]) -> Vec<Cmd> {
    if bindings.is_empty() {
        return vec![];
    }
    let mut cmds = vec![
        cmd(&["modprobe", "sch_netem"]),
        cmd(&["modprobe", "ifb"]),
        cmd(&["sh", "-c", &format!("ip link show {IFB} >/dev/null 2>&1 || ip link add {IFB} type ifb")]),
        cmd(&["ip", "link", "set", IFB, "up"]),
    ];
    for dev in [iface, IFB] {
        cmds.push(cmd(&["tc", "qdisc", "add", "dev", dev, "root", "handle", "1:", "htb", "default", "99", "r2q", "1000"]));
        cmds.push(cmd(&["tc", "class", "add", "dev", dev, "parent", "1:", "classid", "1:1", "htb", "rate", "10gbit"]));
        cmds.push(cmd(&["tc", "class", "add", "dev", dev, "parent", "1:1", "classid", "1:99", "htb", "rate", "10gbit"]));
    }
    cmds.push(cmd(&["tc", "qdisc", "add", "dev", iface, "handle", "ffff:", "ingress"]));

    for (i, b) in bindings.iter().enumerate() {
        let c = cid(i);
        let (cls, handle) = (format!("1:{c:x}"), format!("{c:x}:"));
        let port = b.port.to_string();
        let p = &b.applied;
        for (dev, d, port_key) in [(iface, &p.down, "src_port"), (IFB, &p.up, "dst_port")] {
            cmds.push(cmd(&["tc", "class", "add", "dev", dev, "parent", "1:1", "classid", &cls, "htb", "rate", "10gbit"]));
            let mut q = cmd(&["tc", "qdisc", "add", "dev", dev, "parent", &cls, "handle", &handle, "netem"]);
            q.extend(netem_args(d, p.reorder_on_jitter));
            cmds.push(q);
            for (proto, prio) in [("ip", 1 + 2 * i), ("ipv6", 2 + 2 * i)] {
                for ip_proto in b.protocol.ip_protos() {
                    cmds.push(cmd(&[
                        "tc", "filter", "add", "dev", dev, "parent", "1:", "protocol", proto, "prio", &prio.to_string(),
                        "flower", "ip_proto", ip_proto, port_key, &port, "classid", &cls,
                    ]));
                }
            }
        }
        // incoming: redirect to the IFB (to be impaired); with allowed clients, only theirs
        for (proto, prio) in [("ip", 1 + 2 * i), ("ipv6", 2 + 2 * i)] {
            let src = match &b.allow {
                None => None,
                Some(a) if a.contains(':') == (proto == "ipv6") => Some(a.as_str()),
                Some(_) => continue, // the other address family: nothing is allowed
            };
            for ip_proto in b.protocol.ip_protos() {
                let mut f = cmd(&["tc", "filter", "add", "dev", iface, "parent", "ffff:", "protocol", proto, "prio", &prio.to_string()]);
                f.extend(cmd(&["flower", "ip_proto", ip_proto, "dst_port", &port]));
                if let Some(src) = src {
                    f.extend(cmd(&["src_ip", src]));
                }
                f.extend(cmd(&["action", "mirred", "egress", "redirect", "dev", IFB]));
                cmds.push(f);
            }
        }
        // everyone else's packets to the port are dropped before they reach anything (checked
        // after every redirect filter, so allowed clients never meet it)
        if b.allow.is_some() {
            for (proto, prio) in [("ip", DROP_PRIO + 2 * i), ("ipv6", DROP_PRIO + 1 + 2 * i)] {
                for ip_proto in b.protocol.ip_protos() {
                    cmds.push(cmd(&[
                        "tc", "filter", "add", "dev", iface, "parent", "ffff:", "protocol", proto, "prio", &prio.to_string(),
                        "flower", "ip_proto", ip_proto, "dst_port", &port, "action", "drop",
                    ]));
                }
            }
        }
    }
    cmds
}

/// Commands that retune a live binding in place. netem resets anything not restated,
/// so these always carry the full parameter set (design doc §5.2).
pub fn change(iface: &str, index: usize, b: &Binding) -> Vec<Cmd> {
    let c = cid(index);
    let (cls, handle) = (format!("1:{c:x}"), format!("{c:x}:"));
    let p = &b.applied;
    [(iface, &p.down), (IFB, &p.up)]
        .into_iter()
        .map(|(dev, d)| {
            let mut q = cmd(&["tc", "qdisc", "change", "dev", dev, "parent", &cls, "handle", &handle, "netem"]);
            q.extend(netem_args(d, p.reorder_on_jitter));
            q
        })
        .collect()
}

/// Quote like Python's shlex.join, so the printed commands can be pasted into a shell.
pub fn shell_join(cmd: &[String]) -> String {
    let safe = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c));
    cmd.iter()
        .map(|w| if safe(w) { w.clone() } else { format!("'{}'", w.replace('\'', "'\"'\"'")) })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binding::{make_binding, Spec};
    use crate::compensate::Baseline;
    use crate::profile::get;

    fn binding(name: &str, port: u16) -> Binding {
        let spec = Spec {
            backend: Some("10.0.0.20:443".into()),
            baseline: Some(Baseline::rtt(2.0, 0.0, "manual")),
            ..Default::default()
        };
        make_binding(get(name).unwrap(), port, "enp1s0", spec)
    }

    // test_core.py::test_netem_args_avoid_traps
    #[test]
    fn netem_args_avoid_traps() {
        let b = binding("transatlantic-mpls", 8443);
        let args = netem_args(&b.applied.down, false);
        let s = args.join(" ");
        assert!(s.contains("distribution normal"));
        assert!(s.contains("loss gemodel"));
        assert!(args.contains(&"limit".to_string()));
        assert!(s.contains("rate 50mbit"));
        assert_eq!(s, "delay 39ms 4ms distribution normal loss gemodel 0.03% 30% rate 50mbit limit 1000");
    }

    // test_core.py::test_jitter_without_rate_gets_order_keeping_rate
    #[test]
    fn jitter_without_rate_gets_order_keeping_rate() {
        let mut p = get("transatlantic-mpls").unwrap();
        p.down.rate_bps = None;
        assert!(netem_args(&p.down, false).join(" ").contains("rate 10gbit"));
        assert!(!netem_args(&p.down, true).contains(&"rate".to_string()));
    }

    // test_core.py::test_build_tree_shape
    #[test]
    fn build_tree_shape() {
        let (b1, b2) = (binding("transatlantic-mpls", 8443), binding("satellite-geo", 9443));
        let cmds: Vec<String> = build("enp1s0", &[&b1, &b2]).iter().map(|c| c.join(" ")).collect();
        let joined = cmds.join("\n");
        assert!(joined.contains("dev enp1s0 root handle 1: htb default 99"));
        assert!(joined.contains("dev ifb0 root handle 1: htb default 99"));
        assert!(joined.contains("src_port 8443 classid 1:10") && joined.contains("src_port 9443 classid 1:11"));
        assert!(joined.contains("dst_port 8443 action mirred egress redirect dev ifb0"));
        assert!(joined.contains("dev ifb0 parent 1: protocol ip prio 1 flower ip_proto tcp dst_port 8443 classid 1:10"));
        let prios: Vec<&str> = cmds
            .iter()
            .filter(|c| c.contains("dev enp1s0 parent 1: ") && c.contains("filter"))
            .map(|c| c.split(" prio ").nth(1).unwrap().split(' ').next().unwrap())
            .collect();
        let mut uniq = prios.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(prios.len(), uniq.len());
        assert!(build("enp1s0", &[]).is_empty());
    }

    // test_controller.py::test_change_command_restates_everything
    #[test]
    fn change_command_restates_everything() {
        let b = binding("transatlantic-mpls", 8443);
        let cmds = change("enp1s0", 1, &b);
        let (down, up) = (&cmds[0], &cmds[1]);
        assert_eq!(down[..10], cmd(&["tc", "qdisc", "change", "dev", "enp1s0", "parent", "1:11", "handle", "11:", "netem"]));
        assert_eq!(up[..10], cmd(&["tc", "qdisc", "change", "dev", "ifb0", "parent", "1:11", "handle", "11:", "netem"]));
        assert_eq!(down[10..], netem_args(&b.applied.down, false));
        for word in ["limit", "rate", "gemodel"] {
            assert!(up.contains(&word.to_string()));
        }
        assert_eq!(handle_for(1), "11:");
    }

    #[test]
    fn only_allowed_clients_reach_the_port() {
        let mut b = binding("transatlantic-mpls", 8443);
        b.allow = Some("192.0.2.0/24".into());
        let cmds: Vec<String> = build("enp1s0", &[&b]).iter().map(|c| c.join(" ")).collect();
        let ingress: Vec<&String> = cmds.iter().filter(|c| c.contains("parent ffff:")).collect();
        assert!(ingress.iter().any(|c| c.contains("protocol ip prio 1 flower ip_proto tcp dst_port 8443 src_ip 192.0.2.0/24 action mirred egress redirect dev ifb0")));
        assert!(!ingress.iter().any(|c| c.contains("protocol ipv6") && c.contains("mirred")));
        assert!(ingress.iter().any(|c| c.contains("protocol ip prio 1000 flower ip_proto tcp dst_port 8443 action drop")));
        assert!(ingress.iter().any(|c| c.contains("protocol ipv6 prio 1001 flower ip_proto tcp dst_port 8443 action drop")));
        b.allow = None;
        assert!(!build("enp1s0", &[&b]).iter().any(|c| c.join(" ").contains("drop")));
    }

    #[test]
    fn udp_and_both_match_their_protocols() {
        use crate::binding::Protocol;
        let mut b = binding("transatlantic-mpls", 5004);
        b.backend = None;
        let filters = |b: &Binding| -> Vec<String> {
            build("enp1s0", &[b]).iter().map(|c| c.join(" ")).filter(|c| c.contains(" filter ")).collect()
        };
        b.protocol = Protocol::Udp;
        let udp = filters(&b);
        assert!(udp.iter().all(|c| c.contains("ip_proto udp")));
        assert!(udp.iter().any(|c| c.contains("dev enp1s0 parent 1: protocol ip prio 1 flower ip_proto udp src_port 5004 classid 1:10")));
        assert!(udp.iter().any(|c| c.contains("ip_proto udp dst_port 5004 action mirred egress redirect dev ifb0")));
        assert!(udp.iter().any(|c| c.contains("dev ifb0 parent 1: protocol ipv6 prio 2 flower ip_proto udp dst_port 5004 classid 1:10")));
        b.protocol = Protocol::Both;
        b.allow = Some("192.0.2.0/24".into());
        let both = filters(&b);
        for proto in ["tcp", "udp"] {
            for f in [
                format!("enp1s0 parent 1: protocol ip prio 1 flower ip_proto {proto} src_port 5004"),
                format!("ffff: protocol ip prio 1 flower ip_proto {proto} dst_port 5004 src_ip 192.0.2.0/24 action mirred"),
                format!("ffff: protocol ip prio 1000 flower ip_proto {proto} dst_port 5004 action drop"),
            ] {
                assert!(both.iter().any(|c| c.contains(&f)), "{f}");
            }
        }
        // per protocol: 4 classifying, 1 redirect (IPv4 only: the allowed block is IPv4), 2 drops
        assert_eq!((udp.len(), both.len()), (6, 14));
    }

}
