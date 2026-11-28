// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Baseline compensation: target (profile) - baseline (real network) = applied (netem).
//!
//! Design doc §6.2. All baselines are measured as round trips and split per direction:
//! delay splits evenly; jitter (a standard deviation) splits as sigma_rtt / sqrt(2),
//! because the variances of the two directions add.

use crate::profile::{LossModel, Placement, Profile};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Baseline {
    /// typical (median) round trip of the real path
    pub rtt_ms: f64,
    /// spread of the round trip, as a standard deviation
    pub jitter_ms: f64,
    /// end-to-end loss of the real path
    pub loss_pct: f64,
    /// optional one-way overrides
    pub up_ms: Option<f64>,
    pub down_ms: Option<f64>,
    /// none | manual | measured | continuous
    pub source: String,
}

impl Default for Baseline {
    fn default() -> Self {
        Baseline { rtt_ms: 0.0, jitter_ms: 0.0, loss_pct: 0.0, up_ms: None, down_ms: None, source: "none".into() }
    }
}

impl Baseline {
    pub fn rtt(rtt_ms: f64, jitter_ms: f64, source: &str) -> Self {
        Baseline { rtt_ms, jitter_ms, source: source.into(), ..Default::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Down,
    Up,
}

impl Dir {
    pub fn name(self) -> &'static str {
        match self {
            Dir::Down => "down",
            Dir::Up => "up",
        }
    }
}

/// Baseline delay to subtract from one direction.
pub fn one_way_delay(b: &Baseline, dir: Dir, placement: Placement) -> f64 {
    match placement {
        Placement::Ingress => if dir == Dir::Up { b.rtt_ms } else { 0.0 },
        Placement::Egress => if dir == Dir::Down { b.rtt_ms } else { 0.0 },
        Placement::Split => {
            let over = if dir == Dir::Up { b.up_ms } else { b.down_ms };
            over.unwrap_or(b.rtt_ms / 2.0)
        }
    }
}

pub fn one_way_jitter(b: &Baseline, dir: Dir, placement: Placement) -> f64 {
    match placement {
        Placement::Ingress => if dir == Dir::Up { b.jitter_ms } else { 0.0 },
        Placement::Egress => if dir == Dir::Down { b.jitter_ms } else { 0.0 },
        Placement::Split => b.jitter_ms / std::f64::consts::SQRT_2,
    }
}

pub fn sub_delay(target: f64, base: f64) -> f64 {
    (target - base).max(0.0)
}

/// Independent variation: variances add, so subtract in quadrature.
pub fn sub_jitter(target: f64, base: f64) -> f64 {
    (target * target - base * base).max(0.0).sqrt()
}

/// Independent drops: 1 - (1-a)(1-b) = target  =>  a = (t - b) / (1 - b).
pub fn sub_loss(target_pct: f64, base_pct: f64) -> f64 {
    let (t, b) = (target_pct / 100.0, base_pct / 100.0);
    if b >= 1.0 {
        return 0.0;
    }
    ((t - b) / (1.0 - b)).max(0.0) * 100.0
}

/// Move delay/jitter to one direction for ingress/egress placement modes.
///
/// Profile delays are one-way per direction. In ingress mode the whole round
/// trip goes on 'up' (client -> proxy, i.e. traffic coming IN to the proxy).
pub fn place(profile: &Profile) -> Profile {
    let mut p = profile.clone();
    if p.placement == Placement::Split {
        return p;
    }
    let total_delay = p.down.delay_ms + p.up.delay_ms;
    let total_jitter = p.down.jitter_ms.hypot(p.up.jitter_ms);
    let (on, off) = if p.placement == Placement::Ingress { (&mut p.up, &mut p.down) } else { (&mut p.down, &mut p.up) };
    on.delay_ms = total_delay;
    on.jitter_ms = total_jitter;
    off.delay_ms = 0.0;
    off.jitter_ms = 0.0;
    p
}

/// Returns (applied profile, warnings).
pub fn apply_baseline(profile: &Profile, b: &Baseline) -> (Profile, Vec<String>) {
    let mut p = place(profile);
    let placement = p.placement;
    let mut warns = Vec::new();
    for dir in [Dir::Down, Dir::Up] {
        let d = if dir == Dir::Down { &mut p.down } else { &mut p.up };
        let name = dir.name();
        let bd = one_way_delay(b, dir, placement);
        let bj = one_way_jitter(b, dir, placement);
        if bd > d.delay_ms && d.delay_ms > 0.0 {
            warns.push(format!(
                "{name}: real path already {bd:.2}ms one-way, above the {}ms target; delay can't be removed, applying 0",
                crate::fmt_g(d.delay_ms)
            ));
        }
        if bj > d.jitter_ms && d.jitter_ms > 0.0 {
            warns.push(format!(
                "{name}: real path jitter {bj:.2}ms exceeds the {}ms target; netem can't make a path smoother, applying 0",
                crate::fmt_g(d.jitter_ms)
            ));
        }
        d.delay_ms = sub_delay(d.delay_ms, bd);
        d.jitter_ms = sub_jitter(d.jitter_ms, bj);
        // Loss: spread the baseline loss evenly over both directions
        if b.loss_pct > 0.0 && d.loss.model == LossModel::Random {
            d.loss.pct = sub_loss(d.loss.pct, b.loss_pct / 2.0);
        }
    }
    (p, warns)
}

/// Design doc §6.1: packets = max(1000, 2 x BDP / MTU), capped at 500000.
pub fn queue_limit(rate_bps: Option<u64>, delay_ms: f64, jitter_ms: f64) -> u64 {
    queue_limit_with(rate_bps, delay_ms, jitter_ms, 1500, 10_000_000_000)
}

pub fn queue_limit_with(rate_bps: Option<u64>, delay_ms: f64, jitter_ms: f64, mtu: u64, line_rate_bps: u64) -> u64 {
    let rate = rate_bps.filter(|r| *r > 0).unwrap_or(line_rate_bps) as f64;
    let bdp_bytes = rate / 8.0 * (delay_ms + 3.0 * jitter_ms) / 1000.0;
    let packets = (2.0 * bdp_bytes / mtu as f64).ceil().max(0.0) as u64;
    packets.clamp(1000, 500_000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::get;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * a.abs().max(b.abs())
    }

    // test_core.py::test_doc_examples
    #[test]
    fn doc_examples() {
        assert_eq!(sub_delay(50.0, 5.0), 45.0);
        assert!(close(sub_jitter(10.0, 2.0), 96f64.sqrt()));
        assert!(close(sub_loss(1.0, 0.2), 0.8 / 0.998));
    }

    // test_core.py::test_split_compensation
    #[test]
    fn split_compensation() {
        let p = get("transatlantic-mpls").unwrap();
        let (applied, warns) = apply_baseline(&p, &Baseline::rtt(5.0, 2f64.sqrt(), "manual"));
        assert!(close(applied.down.delay_ms, 37.5) && close(applied.up.delay_ms, 37.5));
        assert!(close(applied.down.jitter_ms, 15f64.sqrt()));
        assert!(warns.is_empty());
        assert_eq!(p.down.delay_ms, 40.0);
    }

    // test_core.py::test_baseline_above_target_warns_and_floors
    #[test]
    fn baseline_above_target_warns_and_floors() {
        let p = get("metro-fiber").unwrap();
        let (applied, warns) = apply_baseline(&p, &Baseline::rtt(14.0, 0.0, "manual"));
        assert_eq!(applied.down.delay_ms, 0.0);
        assert_eq!(warns[0], "down: real path already 7.00ms one-way, above the 2ms target; delay can't be removed, applying 0");
    }

    // test_core.py::test_ingress_placement_moves_round_trip
    #[test]
    fn ingress_placement_moves_round_trip() {
        let mut p = get("transatlantic-mpls").unwrap();
        p.placement = Placement::Ingress;
        let (applied, _) = apply_baseline(&p, &Baseline::rtt(4.0, 0.0, "manual"));
        assert_eq!(applied.down.delay_ms, 0.0);
        assert!(close(applied.up.delay_ms, 76.0));
    }

    // test_core.py::test_queue_limit
    #[test]
    fn queue_limit_bounds() {
        assert_eq!(queue_limit(Some(50_000_000), 40.0, 4.0), 1000);
        assert!(queue_limit(Some(1_000_000_000), 300.0, 20.0) > 1000);
        assert_eq!(queue_limit(None, 300.0, 20.0), 500_000);
    }

    #[test]
    fn random_loss_shares_the_baseline() {
        let p = get("cross-country-us").unwrap(); // random 0.02%
        let b = Baseline { loss_pct: 0.01, ..Baseline::rtt(0.0, 0.0, "manual") };
        let (applied, _) = apply_baseline(&p, &b);
        assert!(close(applied.down.loss.pct, sub_loss(0.02, 0.005)));
    }
}
