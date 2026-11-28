// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Continuous compensation: the controller's maths (design doc §6.4).
//!
//! Samplers measure each leg of the real path several times a second. Every control
//! interval the controller turns the recent samples into a smoothed baseline, works out
//! what netem should apply so the client still gets the profile's target, and moves the
//! live netem settings there in small steps with `tc qdisc change` (no teardown).
//!
//! The maths (windows, smoothing, the control step) comes first; the samplers and the
//! service loop that run commands and touch state follow.

use crate::binding::{Binding, Compensate};
use crate::clock;
use crate::compensate::{apply_baseline, place, Baseline};
use crate::engine::{Engine, Host, Result};
use crate::profile;
use crate::service::Stop;
use crate::stats;
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

/// time between samples on a leg
pub const SAMPLE_S: f64 = 0.2;
/// time between control steps
pub const CONTROL_S: f64 = 2.0;
/// ignore changes smaller than this ...
pub const DEADBAND_MS: f64 = 0.2;
/// ... or this share of the target
pub const DEADBAND_FRAC: f64 = 0.02;
/// largest change per control step
pub const SLEW_MS: f64 = 1.0;
/// a leg needs this many samples in the window to count
pub const MIN_SAMPLES: usize = 10;
/// no good sample for this long: hold the leg's last value
pub const STALE_S: f64 = 10.0;
/// how often the baseline estimate goes to the conditions log
pub const SUMMARY_S: f64 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// W: a median reacts after about half of this
    pub window_s: f64,
    /// EWMA weight per control step (time constant about 7 s)
    pub alpha: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { window_s: 20.0, alpha: 0.25 }
    }
}

impl Settings {
    /// Cloud paths are noisier: a longer window and gentler smoothing.
    pub fn cloud() -> Self {
        Settings { window_s: 60.0, alpha: 0.15 }
    }
}

/// Samples from the last `seconds`. Shared between a sampler thread and the controller.
pub struct Window {
    seconds: f64,
    items: Mutex<VecDeque<(f64, f64)>>,
}

impl Window {
    pub fn new(seconds: f64) -> Self {
        Window { seconds, items: Mutex::new(VecDeque::new()) }
    }

    fn prune(&self, items: &mut VecDeque<(f64, f64)>, now: f64) {
        while items.front().is_some_and(|(t, _)| *t < now - self.seconds) {
            items.pop_front();
        }
    }

    pub fn add(&self, value: f64, now: f64) {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items.push_back((now, value));
        self.prune(&mut items, now);
    }

    pub fn values(&self, now: f64) -> Vec<f64> {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        self.prune(&mut items, now);
        items.iter().map(|(_, v)| *v).collect()
    }
}

/// EWMA of the delay and jitter statistics, started from the apply-time baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct Smoother {
    pub delay: f64,
    pub jitter: f64,
    pub alpha: f64,
}

impl Smoother {
    pub fn new(delay: f64, jitter: f64, alpha: f64) -> Self {
        Smoother { delay, jitter, alpha }
    }

    pub fn update(&mut self, delay: f64, jitter: f64) -> (f64, f64) {
        self.delay += self.alpha * (delay - self.delay);
        self.jitter += self.alpha * (jitter - self.jitter);
        (self.delay, self.jitter)
    }
}

/// Round trips add; independent spreads add in quadrature.
pub fn combine_legs<'a>(legs: impl IntoIterator<Item = &'a [f64; 2]>) -> (f64, f64) {
    let (mut median, mut var) = (0.0, 0.0);
    for [m, s] in legs {
        median += m;
        var += s * s;
    }
    (median, f64::sqrt(var))
}

/// One control step: deadband first, then the slew limit.
pub fn step_toward(current: f64, want: f64, target: f64) -> f64 {
    let diff = want - current;
    if diff.abs() < DEADBAND_MS.max(DEADBAND_FRAC * target) {
        return current;
    }
    crate::round3(current + diff.clamp(-SLEW_MS, SLEW_MS))
}

/// Move binding.applied one step toward what `baseline` calls for. True if it moved.
pub fn retarget(b: &mut Binding, baseline: Baseline) -> bool {
    let (wanted, warns) = apply_baseline(&b.target, &baseline);
    let placed = place(&b.target);
    let mut moved = false;
    for (cur, want, tgt) in [
        (&mut b.applied.down, &wanted.down, &placed.down),
        (&mut b.applied.up, &wanted.up, &placed.up),
    ] {
        let delay = step_toward(cur.delay_ms, want.delay_ms, tgt.delay_ms);
        let jitter = step_toward(cur.jitter_ms, want.jitter_ms, tgt.jitter_ms);
        moved = moved || delay != cur.delay_ms || jitter != cur.jitter_ms;
        cur.delay_ms = delay;
        cur.jitter_ms = jitter;
    }
    b.baseline = baseline;
    b.warnings = profile::warnings(&b.target);
    b.warnings.extend(warns);
    moved
}

/// One leg's fresh measurement: (median, spread) or None, and how it was measured.
#[derive(Debug, Clone, PartialEq)]
pub struct LegReading {
    pub leg: String,
    pub stats: Option<(f64, f64)>,
    pub method: String,
}

impl LegReading {
    pub fn new(leg: &str, stats: Option<(f64, f64)>, method: &str) -> Self {
        LegReading { leg: leg.into(), stats, method: method.into() }
    }
}

/// Feed one round of leg measurements into `b`. True if netem must change.
///
/// A leg with nothing fresh keeps its last value (from apply time at first) and is
/// reported as held. A leg that has never been measured blocks any adjustment.
pub fn control_step(b: &mut Binding, live: &[LegReading], smoother: &mut Smoother) -> bool {
    let mut held = Vec::new();
    for r in live {
        match r.stats {
            Some((m, s)) => {
                b.legs.insert(r.leg.clone(), [m, s]);
                b.leg_status.insert(r.leg.clone(), r.method.clone());
            }
            // a backend that never answered stays "no reply" (its own warning) until it does
            None if b.leg_status.get(&r.leg).map(String::as_str) == Some("no reply") && !b.legs.contains_key(&r.leg) => {}
            None => {
                b.leg_status.insert(r.leg.clone(), "held".into());
                held.push(r.leg.clone());
            }
        }
    }
    if live.is_empty() || live.iter().any(|r| !b.legs.contains_key(&r.leg)) {
        return false;
    }
    let (m, s) = combine_legs(live.iter().map(|r| &b.legs[&r.leg]));
    let (delay, jitter) = smoother.update(m, s);
    let baseline = Baseline {
        rtt_ms: crate::round3(delay),
        jitter_ms: crate::round3(jitter),
        source: "continuous".into(),
        ..b.baseline.clone()
    };
    let moved = retarget(b, baseline);
    for leg in held {
        b.warnings.push(format!("{leg} leg: no fresh samples, holding its last value"));
    }
    if b.leg_status.get("client").map(String::as_str) == Some("no reply") {
        b.warnings.push(crate::probe::CLIENT_UNANSWERED_WARNING.into());
    }
    if b.leg_status.get("backend").map(String::as_str) == Some("no reply") {
        b.warnings.push(crate::probe::BACKEND_UNANSWERED_WARNING.into());
    }
    moved
}

/// What a sampler reports for the current window, or None if it is too thin or stale.
pub fn window_stats(values: &[f64], now: f64, last_ok: f64) -> Option<(f64, f64)> {
    if values.len() < MIN_SAMPLES || now - last_ok > STALE_S {
        return None;
    }
    Some(stats::summarize(values))
}

// ---------------------------------------------------------------- samplers

/// Seconds on a monotonic clock, shared by the samplers and the controller.
pub fn mono() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() + 1.0
}

/// One leg's measurements, running in the background.
pub trait Sampler: Send + Sync {
    /// (median, spread) of the current window, or None if too thin or stale.
    fn stats(&self, now: f64) -> Option<(f64, f64)>;
    /// tcp | icmp
    fn method(&self) -> String;
    fn stop(&self);
}

pub type Samplers = BTreeMap<String, Arc<dyn Sampler>>;

/// What every sampler keeps: the window, when it last got a good sample, the stop signal.
struct Core {
    window: Window,
    last_ok: Mutex<f64>,
    stop: Stop,
}

impl Core {
    fn new(window_s: f64) -> Self {
        Core { window: Window::new(window_s), last_ok: Mutex::new(0.0), stop: Stop::default() }
    }

    fn record(&self, rtt: f64) {
        let now = mono();
        self.window.add(rtt, now);
        *self.last_ok.lock().unwrap_or_else(|e| e.into_inner()) = now;
    }

    fn values(&self, now: f64) -> Option<Vec<f64>> {
        let values = self.window.values(now);
        let last_ok = *self.last_ok.lock().unwrap_or_else(|e| e.into_inner());
        window_stats(&values, now, last_ok).map(|_| values)
    }
}

/// Timed TCP connects to the backend.
pub struct BackendSampler {
    core: Core,
    host: String,
    port: u16,
}

impl BackendSampler {
    pub fn start(target: &str, window_s: f64) -> Option<Arc<Self>> {
        let (host, port) = crate::probe::split_host_port(target)?;
        let s = Arc::new(BackendSampler { core: Core::new(window_s), host, port });
        let me = s.clone();
        std::thread::spawn(move || {
            while !me.core.stop.is_set() {
                if let Some(rtt) = crate::probe::tcp_connect_rtt(&me.host, me.port, std::time::Duration::from_secs(2)) {
                    me.core.record(rtt);
                }
                me.core.stop.wait(SAMPLE_S);
            }
        });
        Some(s)
    }
}

impl Sampler for BackendSampler {
    fn stats(&self, now: f64) -> Option<(f64, f64)> {
        self.core.values(now).map(|v| stats::summarize(&v))
    }
    fn method(&self) -> String {
        "tcp".into()
    }
    fn stop(&self) {
        self.core.stop.set();
    }
}

/// A long-running ping to the client.
pub struct ClientSampler {
    core: Core,
    client: String,
    child: Mutex<Option<std::process::Child>>,
}

impl ClientSampler {
    pub fn start(client: &str, window_s: f64) -> Arc<Self> {
        let s = Arc::new(ClientSampler { core: Core::new(window_s), client: client.into(), child: Mutex::new(None) });
        let me = s.clone();
        std::thread::spawn(move || me.run_ping());
        s
    }

    fn run_ping(&self) {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        while !self.core.stop.is_set() {
            let spawned = Command::new("ping")
                .args(["-n", "-i", &SAMPLE_S.to_string(), "-W", "1", &self.client])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            if let Ok(mut child) = spawned {
                let out = child.stdout.take();
                *self.child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
                if self.core.stop.is_set() {
                    self.kill();
                }
                if let Some(out) = out {
                    for line in std::io::BufReader::new(out).lines().map_while(|l| l.ok()) {
                        if let Some(rtt) = stats::parse_ping_rtt(&line) {
                            self.core.record(rtt);
                        }
                    }
                }
                if let Some(mut c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = c.wait();
                }
            }
            self.core.stop.wait(CONTROL_S);
        }
    }

    fn kill(&self) {
        if let Some(c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = c.kill();
        }
    }
}

impl Sampler for ClientSampler {
    fn stats(&self, now: f64) -> Option<(f64, f64)> {
        self.core.values(now).map(|v| stats::summarize(&v))
    }
    fn method(&self) -> String {
        "icmp".into()
    }
    fn stop(&self) {
        self.core.stop.set();
        self.kill();
    }
}

pub fn start_samplers(b: &Binding, settings: &Settings) -> Samplers {
    let mut s: Samplers = BTreeMap::new();
    if let Some(probe) = &b.probe {
        if let Some(bs) = BackendSampler::start(probe, settings.window_s) {
            s.insert("backend".into(), bs);
        }
    }
    if let Some(client) = &b.client {
        s.insert("client".into(), ClientSampler::start(client, settings.window_s));
    }
    s
}

pub fn default_settings() -> Settings {
    match crate::validate::cloud_vendor().0 {
        Some(_) => Settings::cloud(),
        None => Settings::default(),
    }
}

// ---------------------------------------------------------------- the service

type TrackerKey = (u16, Option<String>, Option<String>, String);

fn tracker_key(b: &Binding) -> TrackerKey {
    (b.port, b.probe.clone(), b.client.clone(), b.applied_at.clone())
}

/// The running samplers and smoothed estimate for one binding.
pub struct Tracker {
    key: TrackerKey,
    pub samplers: Samplers,
    smoother: Smoother,
    last_summary: f64,
}

impl Tracker {
    fn update(&mut self, b: &mut Binding, now: f64) -> bool {
        let live: Vec<LegReading> =
            self.samplers.iter().map(|(leg, s)| LegReading::new(leg, s.stats(now), &s.method())).collect();
        control_step(b, &live, &mut self.smoother)
    }

    fn stop(&self) {
        for s in self.samplers.values() {
            s.stop();
        }
    }
}

pub type SamplerFactory = Box<dyn Fn(&Binding, &Settings) -> Samplers + Send>;

pub struct Controller<H: Host> {
    pub engine: Engine<H>,
    pub settings: Settings,
    pub trackers: BTreeMap<u16, Tracker>,
    factory: SamplerFactory,
    clock: fn() -> f64,
}

impl<H: Host> Controller<H> {
    pub fn new(engine: Engine<H>, settings: Settings, factory: SamplerFactory) -> Self {
        Controller { engine, settings, trackers: BTreeMap::new(), factory, clock: mono }
    }

    /// Start samplers for new bindings and stop them for changed or removed ones.
    pub fn sync(&mut self, bindings: &BTreeMap<u16, Binding>) {
        let stale: Vec<u16> = self
            .trackers
            .iter()
            .filter(|(port, t)| bindings.get(port).is_none_or(|b| tracker_key(b) != t.key))
            .map(|(p, _)| *p)
            .collect();
        for port in stale {
            self.trackers.remove(&port).unwrap().stop();
        }
        for (port, b) in bindings {
            if !self.trackers.contains_key(port) {
                let t = Tracker {
                    key: tracker_key(b),
                    samplers: (self.factory)(b, &self.settings),
                    smoother: Smoother::new(b.baseline.rtt_ms, b.baseline.jitter_ms, self.settings.alpha),
                    last_summary: 0.0,
                };
                self.trackers.insert(*port, t);
            }
        }
    }

    fn control(&mut self, all: &[Binding], b: &mut Binding, now: f64) -> Result<()> {
        let tracker = self.trackers.get_mut(&b.port).expect("tracked");
        let before = b.applied.clone();
        let moved = tracker.update(b, now);
        b.last_tick = clock::utcnow();
        if moved {
            match self.engine.retune(all, b, &before) {
                Err(e) => {
                    b.applied = before;
                    self.engine.log_event("adjust-failed", json!({"port": b.port, "error": e.0}))?;
                }
                Ok(()) => {
                    b.last_adjust = b.last_tick.clone();
                    self.engine.log_event(
                        "adjust",
                        json!({"port": b.port, "profile": b.target.name, "baseline": b.baseline, "legs": b.legs,
                               "delay_ms": {"down": b.applied.down.delay_ms, "up": b.applied.up.delay_ms},
                               "jitter_ms": {"down": b.applied.down.jitter_ms, "up": b.applied.up.jitter_ms}}),
                    )?;
                }
            }
        }
        let tracker = self.trackers.get_mut(&b.port).expect("tracked");
        if now - tracker.last_summary >= SUMMARY_S || tracker.last_summary == 0.0 {
            tracker.last_summary = now;
            self.engine.log_event(
                "baseline",
                json!({"port": b.port, "baseline": b.baseline, "legs": b.legs, "leg_status": b.leg_status}),
            )?;
        }
        Ok(())
    }

    pub fn tick(&mut self) -> Result<()> {
        let active: BTreeMap<u16, Binding> = self
            .engine
            .load_state()?
            .bindings
            .into_iter()
            .filter(|b| b.compensate == Compensate::Continuous)
            .map(|b| (b.port, b))
            .collect();
        self.sync(&active);
        if active.is_empty() {
            return Ok(());
        }
        let now = (self.clock)();
        // the state may have changed; decide from what is current. If apply or clear holds the
        // lock, skip this step rather than wait: clear stops this service, and a step blocked on
        // the lock couldn't notice the stop signal
        let Some(_lock) = self.engine.try_lock()? else { return Ok(()) };
        let mut state = self.engine.load_state()?;
        for i in 0..state.bindings.len() {
            let mut b = state.bindings[i].clone();
            let tracked = self.trackers.get(&b.port).is_some_and(|t| t.key == tracker_key(&b));
            if b.compensate == Compensate::Continuous && tracked {
                let all = state.bindings.clone();
                self.control(&all, &mut b, now)?;
                state.bindings[i] = b;
            }
        }
        self.engine.save_state(&state)
    }

    pub fn run(&mut self, stop: &Stop) {
        println!(
            "WANabee controller running (window {}s, smoothing {})",
            crate::fmt_g(self.settings.window_s),
            crate::fmt_g(self.settings.alpha)
        );
        crate::service::notify("READY=1");
        while !stop.wait(CONTROL_S) {
            if let Err(e) = self.tick() {
                // stay up: the next tick starts from the saved state
                println!("control step failed: {e}");
            }
        }
        self.sync(&BTreeMap::new());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::binding::{make_binding, Compensate, Spec};
    use crate::clock;
    use crate::profile::get;
    use std::collections::BTreeMap;

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    pub(crate) fn binding(rtt: f64, jitter: f64, legs: Option<&[(&str, [f64; 2])]>) -> Binding {
        let legs: BTreeMap<String, [f64; 2]> = legs
            .unwrap_or(&[("backend", [1.0, 0.0]), ("client", [1.0, 0.0])])
            .iter()
            .map(|(k, v)| (k.to_string(), *v))
            .collect();
        let spec = Spec {
            backend: Some("10.0.0.20:443".into()),
            baseline: Some(Baseline::rtt(rtt, jitter, "measured")),
            compensate: Compensate::Continuous,
            client: Some("10.0.0.9".into()),
            probe: Some("10.0.0.20:443".into()),
            legs,
            ..Default::default()
        };
        let mut b = make_binding(get("transatlantic-mpls").unwrap(), 8443, "enp1s0", spec);
        b.applied_at = clock::utcnow();
        b
    }

    fn fresh(backend: Option<(f64, f64)>, client: Option<(f64, f64)>) -> Vec<LegReading> {
        vec![LegReading::new("backend", backend, "tcp"), LegReading::new("client", client, "icmp")]
    }

    #[test]
    fn window_keeps_only_recent_samples() {
        let w = Window::new(60.0);
        for t in [0.0, 30.0, 61.0] {
            w.add(t, t);
        }
        assert_eq!(w.values(61.0), vec![30.0, 61.0]);
        assert!(w.values(200.0).is_empty());
    }

    #[test]
    fn window_percentiles_reject_a_spike() {
        let w = Window::new(60.0);
        for i in 0..99 {
            w.add(5.0, i as f64 * 0.2);
        }
        w.add(500.0, 20.0);
        assert_eq!(stats::summarize(&w.values(20.0)), (5.0, 0.0));
    }

    #[test]
    fn ewma_moves_by_alpha_and_converges() {
        let mut s = Smoother::new(10.0, 0.0, 0.2);
        let (d, j) = s.update(20.0, 5.0);
        assert!(approx(d, 12.0, 1e-9) && approx(j, 1.0, 1e-9));
        for _ in 0..100 {
            s.update(20.0, 5.0);
        }
        assert!(approx(s.delay, 20.0, 1e-6) && approx(s.jitter, 5.0, 1e-6));
    }

    #[test]
    fn legs_add_medians_and_spreads_in_quadrature() {
        assert_eq!(combine_legs(&[[1.0, 3.0], [2.0, 4.0]]), (3.0, 5.0));
    }

    #[test]
    fn deadband() {
        assert_eq!(step_toward(10.0, 10.1, 5.0), 10.0); // under the 0.2ms floor
        assert_eq!(step_toward(10.0, 10.5, 40.0), 10.0); // under 2% of 40ms = 0.8ms
        assert_eq!(step_toward(10.0, 10.9, 40.0), 10.9);
    }

    #[test]
    fn slew_limit_both_ways() {
        assert_eq!(step_toward(10.0, 20.0, 40.0), 11.0);
        assert_eq!(step_toward(10.0, 0.0, 40.0), 9.0);
    }

    #[test]
    fn step_settles_without_overshoot() {
        let (mut cur, mut seen) = (39.0, vec![]);
        for _ in 0..10 {
            cur = step_toward(cur, 34.0, 40.0);
            seen.push(cur);
        }
        assert!(seen.iter().all(|v| *v >= 34.0) && *seen.last().unwrap() == 34.0);
        let mut prev = 39.0;
        for v in &seen {
            assert!(prev - v <= 1.0 + 1e-9);
            prev = *v;
        }
    }

    #[test]
    fn control_step_moves_one_slew_step_toward_new_baseline() {
        let mut b = binding(2.0, 0.0, None);
        let start = b.applied.down.delay_ms; // 40 - 1 = 39
        let mut s = Smoother::new(2.0, 0.0, 1.0); // no smoothing, to see the step clearly
        assert!(control_step(&mut b, &fresh(Some((11.0, 0.0)), Some((1.0, 0.0))), &mut s));
        assert_eq!(b.baseline.rtt_ms, 12.0);
        assert_eq!(b.baseline.source, "continuous");
        assert_eq!(b.applied.down.delay_ms, start - 1.0);
        assert_eq!(b.applied.up.delay_ms, start - 1.0);
        assert_eq!(b.target.down.delay_ms, 40.0); // the target never changes
        let want: BTreeMap<String, String> =
            [("backend", "tcp"), ("client", "icmp")].iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        assert_eq!(b.leg_status, want);
    }

    #[test]
    fn control_step_converges_on_target_minus_baseline() {
        let mut b = binding(2.0, 0.0, None);
        let mut s = Smoother::new(2.0, 0.0, 0.2);
        for _ in 0..100 {
            control_step(&mut b, &fresh(Some((11.0, 0.0)), Some((1.0, 0.0))), &mut s);
        }
        assert!(approx(b.applied.down.delay_ms, 34.0, 0.8)); // 40 - 12/2, within the deadband
    }

    #[test]
    fn steady_network_causes_no_changes() {
        let mut b = binding(2.0, 0.0, None);
        let mut s = Smoother::new(2.0, 0.0, 0.2);
        for _ in 0..20 {
            assert!(!control_step(&mut b, &fresh(Some((1.0, 0.0)), Some((1.0, 0.0))), &mut s));
        }
    }

    #[test]
    fn silent_leg_is_held_and_reported() {
        let mut b = binding(2.0, 0.0, Some(&[("backend", [1.0, 0.0]), ("client", [4.0, 0.0])]));
        let mut s = Smoother::new(5.0, 0.0, 1.0);
        control_step(&mut b, &fresh(Some((1.0, 0.0)), None), &mut s);
        assert_eq!(b.baseline.rtt_ms, 5.0); // client leg kept at 4
        assert_eq!(b.leg_status["client"], "held");
        assert!(b.warnings.iter().any(|w| w.contains("client leg")));
    }

    #[test]
    fn unanswered_client_leaves_backend_only_and_is_flagged() {
        let mut b = binding(2.0, 0.0, Some(&[("backend", [1.0, 0.0])]));
        b.client = None;
        b.leg_status.insert("client".into(), "no reply".into());
        let mut s = Smoother::new(1.0, 0.0, 1.0);
        let live = vec![LegReading::new("backend", Some((1.2, 0.1)), "tcp")];
        control_step(&mut b, &live, &mut s);
        assert_eq!(b.baseline.rtt_ms, 1.2);
        assert!(b.warnings.iter().any(|w| w.contains("client leg not measured")));
    }

    #[test]
    fn leg_never_measured_blocks_adjustment() {
        let mut b = binding(2.0, 0.0, Some(&[("backend", [1.0, 0.0])]));
        let before = b.applied.down.delay_ms;
        assert!(!control_step(&mut b, &fresh(Some((30.0, 0.0)), None), &mut Smoother::new(2.0, 0.0, 1.0)));
        assert_eq!(b.applied.down.delay_ms, before);
    }

    #[test]
    fn jitter_is_compensated_in_quadrature() {
        let mut b = binding(2.0, 0.0, None);
        let mut s = Smoother::new(2.0, 0.0, 1.0);
        for _ in 0..10 {
            control_step(&mut b, &fresh(Some((1.0, 2f64.sqrt() * 2.0)), Some((1.0, 0.0))), &mut s);
        }
        assert!(approx(b.applied.down.jitter_ms, 12f64.sqrt(), 0.1));
    }

    #[test]
    fn window_stats_needs_enough_fresh_samples() {
        let few = vec![1.0; MIN_SAMPLES - 1];
        let enough = vec![1.0; MIN_SAMPLES];
        assert_eq!(window_stats(&few, 100.0, 100.0), None);
        assert_eq!(window_stats(&enough, 100.0, 100.0), Some((1.0, 0.0)));
        assert_eq!(window_stats(&enough, 100.0, 100.0 - STALE_S - 0.1), None);
    }

    // ------------------------------------------------------------ the service

    use crate::engine::tests::{engine, Fake};
    use crate::engine::State;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct FakeSampler {
        stats: Option<(f64, f64)>,
        stopped: AtomicBool,
    }

    impl Sampler for FakeSampler {
        fn stats(&self, _: f64) -> Option<(f64, f64)> {
            self.stats
        }
        fn method(&self) -> String {
            "tcp".into()
        }
        fn stop(&self) {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    fn fake(stats: (f64, f64)) -> Arc<FakeSampler> {
        Arc::new(FakeSampler { stats: Some(stats), stopped: AtomicBool::new(false) })
    }

    fn legs_factory() -> SamplerFactory {
        Box::new(|_, _| {
            let mut s: Samplers = BTreeMap::new();
            s.insert("backend".into(), fake((11.0, 0.0)));
            s.insert("client".into(), fake((1.0, 0.0)));
            s
        })
    }

    fn controller(e: Engine<Fake>, factory: SamplerFactory) -> Controller<Fake> {
        Controller::new(e, Settings { alpha: 1.0, ..Settings::default() }, factory)
    }

    #[test]
    fn tick_adjusts_live_netem_saves_and_logs() {
        let e = engine();
        let spec = Spec {
            backend: Some("10.0.0.5:80".into()),
            baseline: Some(Baseline::rtt(1.0, 0.0, "manual")),
            compensate: Compensate::Once,
            ..Default::default()
        };
        let fixed = make_binding(get("metro-fiber").unwrap(), 80, "enp1s0", spec);
        let mut b = binding(2.0, 0.0, None);
        b.port = 8443;
        e.save_state(&State { bindings: vec![fixed.clone(), b], ..Default::default() }).unwrap();
        let mut c = controller(e, legs_factory());
        c.tick().unwrap();
        assert_eq!(c.trackers.keys().copied().collect::<Vec<_>>(), vec![8443]); // 'once' is left alone
        let ran = &c.engine.host.ran;
        assert_eq!(ran.iter().map(|r| r.split(' ').nth(4).unwrap()).collect::<Vec<_>>(), vec!["enp1s0", "ifb0"]);
        assert!(ran.iter().all(|r| r.split(' ').nth(6) == Some("1:11"))); // second binding on the interface
        let state = c.engine.load_state().unwrap();
        assert_eq!(state.bindings[0], fixed);
        let got = &state.bindings[1];
        assert!(got.applied.down.delay_ms == 38.0 && !got.last_adjust.is_empty() && !got.last_tick.is_empty());
        let log = std::fs::read_to_string(c.engine.paths.log_file()).unwrap();
        assert!(log.contains("\"event\":\"adjust\"") && log.contains("\"event\":\"baseline\""));
    }

    #[test]
    fn failed_change_keeps_old_values_and_restores_netem() {
        let mut e = engine();
        e.save_state(&State { bindings: vec![binding(2.0, 0.0, None)], ..Default::default() }).unwrap();
        e.host.fail_on = Some("dev ifb0".into());
        let mut c = controller(e, legs_factory());
        c.tick().unwrap();
        let got = &c.engine.load_state().unwrap().bindings[0];
        assert!(got.applied.down.delay_ms == 39.0 && got.last_adjust.is_empty());
        let ran = &c.engine.host.ran;
        assert!(ran.len() == 4 && ran[2].contains("39ms")); // old settings pushed back
        assert!(std::fs::read_to_string(c.engine.paths.log_file()).unwrap().contains("\"adjust-failed\""));
    }

    #[test]
    fn cleared_or_reapplied_binding_stops_its_samplers() {
        let e = engine();
        let mut b = binding(2.0, 0.0, None);
        e.save_state(&State { bindings: vec![b.clone()], ..Default::default() }).unwrap();
        let made: Arc<Mutex<Vec<Arc<FakeSampler>>>> = Arc::default();
        let m2 = made.clone();
        let factory: SamplerFactory = Box::new(move |_, _| {
            let s = fake((1.0, 0.0));
            m2.lock().unwrap().push(s.clone());
            let mut out: Samplers = BTreeMap::new();
            out.insert("backend".into(), s);
            out
        });
        let mut c = controller(e, factory);
        c.tick().unwrap();
        b.applied_at = "2030-01-01T00:00:00+00:00".into(); // same port, new apply
        c.engine.save_state(&State { bindings: vec![b], ..Default::default() }).unwrap();
        c.tick().unwrap();
        {
            let made = made.lock().unwrap();
            assert!(made[0].stopped.load(Ordering::SeqCst) && made.len() == 2 && !made[1].stopped.load(Ordering::SeqCst));
        }
        c.engine.save_state(&State::default()).unwrap();
        c.tick().unwrap();
        assert!(made.lock().unwrap()[1].stopped.load(Ordering::SeqCst) && c.trackers.is_empty());
    }
}
