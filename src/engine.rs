// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! The engine shared by the CLI, the controller and the web GUI: state, apply, clear, status.
//!
//! Every change re-renders the whole tc tree and HAProxy file from the full set of
//! bindings, so apply, clear and rollback are one operation. Everything that touches
//! the host goes through the `Host` trait, so the engine can be tested without root.

use crate::binding::{Binding, Compensate};
use crate::clock;
use crate::haproxy;
use crate::profile::Profile;
use crate::tc::{self, Cmd};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const TUNE_SERVICE: &str = "wanabee-tune";
pub const OFFLOADS: [(&str, &str); 4] = [
    ("tso", "tcp-segmentation-offload"),
    ("gso", "generic-segmentation-offload"),
    ("gro", "generic-receive-offload"),
    ("lro", "large-receive-offload"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct EngineError(pub String);

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EngineError {}

impl From<io::Error> for EngineError {
    fn from(e: io::Error) -> Self {
        EngineError(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;

// ---------------------------------------------------------------- the host

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Everything the engine needs from the machine it runs on.
pub trait Host {
    /// Run a command to completion. Err only if it couldn't be started.
    fn run(&mut self, cmd: &[String]) -> io::Result<Output>;
    fn iface_exists(&self, iface: &str) -> bool;
    /// The interface's IP addresses (v4 then v6, link-local v6 left out).
    fn iface_addrs(&self, iface: &str) -> Vec<String>;
    /// True if a running HAProxy was started with `-f own_cfg`.
    fn haproxy_loads(&self, own_cfg: &str) -> bool;
    /// Every TCP listener on this host right now (address, port), from `ss -Hltn`.
    fn tcp_listeners(&self) -> Vec<(String, u16)>;
}

/// True if the two addresses can take the same connections: equal, or either is a wildcard.
fn addrs_overlap(a: &str, b: &str) -> bool {
    let wild = |x: &str| matches!(x, "" | "*" | "0.0.0.0" | "::");
    wild(a) || wild(b) || a == b
}

/// Listening addresses from `ss -Hltn` (local address is the 4th column: `0.0.0.0:22`, `[::]:22`,
/// `*:22`, `127.0.0.53%lo:53`).
pub fn parse_ss_listeners(text: &str) -> Vec<(String, u16)> {
    text.lines()
        .filter_map(|l| {
            let (addr, port) = l.split_whitespace().nth(3)?.rsplit_once(':')?;
            let addr = addr.split('%').next()?.trim_start_matches('[').trim_end_matches(']');
            Some((addr.to_string(), port.parse().ok()?))
        })
        .collect()
}

/// The TCP `bind` lines of an HAProxy configuration: (line number, address, lowest port, highest
/// port). Handles `:8443`, `*:8443`, `192.0.2.10:8443`, `[::]:8443`, `ipv4@…`, ranges (`:8000-8010`)
/// and comma lists; UNIX sockets and QUIC (UDP) binds are left out.
pub fn haproxy_cfg_binds(cfg: &str) -> Vec<(usize, String, u16, u16)> {
    let mut out = vec![];
    for (n, line) in cfg.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut words = line.split_whitespace();
        if words.next() != Some("bind") {
            continue;
        }
        let Some(spec) = words.next() else { continue };
        for part in spec.split(',') {
            let part = ["ipv4@", "ipv6@", "tcp@", "tcp4@", "tcp6@"].iter().fold(part, |p, pre| p.strip_prefix(pre).unwrap_or(p));
            if part.contains('@') || part.starts_with('/') {
                continue; // unix@, abns@, fd@, sockpair@, quic4@ / quic6@ (UDP), or a socket path
            }
            let Some((addr, ports)) = part.rsplit_once(':') else { continue };
            let addr = addr.trim_start_matches('[').trim_end_matches(']').to_string();
            let (lo, hi) = ports.split_once('-').unwrap_or((ports, ports));
            if let (Ok(lo), Ok(hi)) = (lo.parse::<u16>(), hi.parse::<u16>()) {
                out.push((n + 1, addr, lo, hi));
            }
        }
    }
    out
}

/// Every interface with its addresses, from `ip -o addr show` (v4 first; IPv6 link-local and
/// tunnel/loopback-only entries left out). Interfaces without an address are listed empty.
pub fn iface_addresses() -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Ok(o) = std::process::Command::new("ip").args(["-o", "link", "show"]).output() {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            if let Some(name) = line.split(": ").nth(1) {
                out.entry(name.split('@').next().unwrap_or(name).to_string()).or_default();
            }
        }
    }
    if let Ok(o) = std::process::Command::new("ip").args(["-o", "addr", "show"]).output() {
        out.extend(parse_ip_addr(&String::from_utf8_lossy(&o.stdout)).into_iter().filter(|(_, v)| !v.is_empty()));
    }
    out
}

/// The interface that has this address, if any.
pub fn iface_for(addrs: &BTreeMap<String, Vec<String>>, ip: &str) -> Option<String> {
    addrs.iter().find(|(_, a)| a.iter().any(|x| x == ip)).map(|(n, _)| n.clone())
}

/// The interface of this host that has this address.
pub fn iface_of_ip(ip: &str) -> Option<String> {
    iface_for(&iface_addresses(), ip)
}

/// `2: enp1s0    inet 192.0.2.10/24 brd ... scope global enp1s0` -> {"enp1s0": ["192.0.2.10"]}
pub fn parse_ip_addr(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut v4: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut v6: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let (Some(name), Some(fam), Some(cidr)) = (w.get(1), w.get(2), w.get(3)) else { continue };
        let ip = cidr.split('/').next().unwrap_or(cidr).to_string();
        match *fam {
            "inet" => v4.entry(name.to_string()).or_default().push(ip),
            "inet6" if !line.contains("scope link") => v6.entry(name.to_string()).or_default().push(ip),
            _ => {}
        }
    }
    for (k, mut v) in v6 {
        v4.entry(k).or_default().append(&mut v);
    }
    v4
}

/// The real machine.
pub struct System;

impl Host for System {
    fn run(&mut self, cmd: &[String]) -> io::Result<Output> {
        let out = std::process::Command::new(&cmd[0]).args(&cmd[1..]).output()?;
        Ok(Output {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn iface_exists(&self, iface: &str) -> bool {
        !iface.contains('/') && Path::new("/sys/class/net").join(iface).exists()
    }

    fn iface_addrs(&self, iface: &str) -> Vec<String> {
        iface_addresses().remove(iface).unwrap_or_default()
    }

    fn tcp_listeners(&self) -> Vec<(String, u16)> {
        match std::process::Command::new("ss").args(["-Hltn"]).output() {
            Ok(o) if o.status.success() => parse_ss_listeners(&String::from_utf8_lossy(&o.stdout)),
            _ => vec![],
        }
    }

    fn haproxy_loads(&self, own_cfg: &str) -> bool {
        let Ok(procs) = fs::read_dir("/proc") else { return false };
        procs.flatten().any(|p| {
            let Ok(raw) = fs::read(p.path().join("cmdline")) else { return false };
            let argv: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
            argv.first().is_some_and(|a0| a0.ends_with(b"haproxy")) && argv.contains(&own_cfg.as_bytes())
        })
    }
}

// ---------------------------------------------------------------- paths and state

#[derive(Debug, Clone)]
/// Everything WANabee sets up while emulating lives in /run, which a reboot empties (D-28);
/// only the conditions log, an audit record, persists.
pub struct Paths {
    /// state.json and the lock
    pub run_dir: PathBuf,
    /// conditions.log
    pub log_dir: PathBuf,
    pub main_cfg: PathBuf,
    pub own_cfg: PathBuf,
    /// systemd drop-in that makes HAProxy load own_cfg
    pub dropin: PathBuf,
}

impl Paths {
    pub fn system() -> Self {
        let env = |k: &str, d: &str| std::env::var_os(k).map(PathBuf::from).unwrap_or_else(|| d.into());
        Paths {
            run_dir: env("WANABEE_RUN", "/run/wanabee"),
            log_dir: env("WANABEE_STATE", "/var/lib/wanabee"),
            main_cfg: haproxy::MAIN_CFG.into(),
            own_cfg: haproxy::OWN_CFG.into(),
            dropin: haproxy::DROPIN.into(),
        }
    }
    pub fn state_file(&self) -> PathBuf {
        self.run_dir.join("state.json")
    }
    pub fn log_file(&self) -> PathBuf {
        self.log_dir.join("conditions.log")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offload {
    pub on: bool,
    pub fixed: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub bindings: Vec<Binding>,
    /// iface -> offload settings found before WANabee's first apply there (trap 5)
    #[serde(default)]
    pub offloads: BTreeMap<String, BTreeMap<String, Offload>>,
    /// HAProxy was stopped when WANabee needed it, so WANabee started it and stops it again
    #[serde(default)]
    pub haproxy_started: bool,
}

/// One WANabee change at a time (CLI, controller and GUI share the host).
pub struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Counters {
    pub bytes: u64,
    pub packets: u64,
    pub dropped: u64,
    pub overlimits: u64,
    pub backlog_pkts: u64,
}

#[derive(Debug, Clone)]
pub struct StatusRow {
    pub binding: Binding,
    pub down: Option<Counters>,
    pub up: Option<Counters>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub teardown: Vec<Cmd>,
    pub build: Vec<Cmd>,
    pub haproxy: String,
    pub preflight: Vec<String>,
}

/// Write `text` to `path` by way of a temporary file and a rename, so readers
/// never see half a file. `mode` applies on Unix.
fn write_atomic(path: &Path, text: &str, mode: u32) -> io::Result<PathBuf> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    set_mode(&tmp, mode)?;
    Ok(tmp)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}
#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> io::Result<()> {
    Ok(())
}

fn join(cmd: &[String]) -> String {
    cmd.join(" ")
}

/// Who is running the CLI: the sudo-invoking user if any.
pub fn actor() -> String {
    ["SUDO_USER", "USER"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "root".into())
}

/// `ethtool -k` output -> the offload settings WANabee cares about.
pub fn parse_offloads(out: &str) -> BTreeMap<String, Offload> {
    let mut found = BTreeMap::new();
    for line in out.lines() {
        for (short, long) in OFFLOADS {
            let Some(rest) = line.strip_prefix(long).and_then(|r| r.strip_prefix(':')) else { continue };
            let mut words = rest.split_whitespace();
            let on = match words.next() {
                Some("on") => true,
                Some("off") => false,
                _ => continue,
            };
            found.insert(short.to_string(), Offload { on, fixed: words.next() == Some("[fixed]") });
        }
    }
    found
}

/// `tc -s qdisc show dev X` output -> the counters of the netem qdisc with `handle`.
pub fn parse_counters(out: &str, handle: &str) -> Option<Counters> {
    let head = format!("qdisc netem {handle} ");
    let mut lines = out.lines().peekable();
    while let Some(line) = lines.next() {
        if !line.starts_with(&head) {
            continue;
        }
        let mut block = Vec::new();
        while let Some(next) = lines.peek() {
            if next.starts_with("qdisc ") {
                break;
            }
            block.push(lines.next().unwrap());
        }
        let text = block.join("\n");
        let after = |key: &str| -> Option<u64> {
            let i = text.find(key)? + key.len();
            text[i..].trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
        };
        let backlog = text.find("backlog ").and_then(|i| {
            let mut w = text[i + 8..].split_whitespace();
            w.next()?;
            w.next()?.strip_suffix('p')?.parse().ok()
        });
        return Some(Counters {
            bytes: after("Sent ")?,
            packets: after("bytes ")?,
            dropped: after("(dropped ")?,
            overlimits: after("overlimits ")?,
            backlog_pkts: backlog.unwrap_or(0),
        });
    }
    None
}

/// Everything needed to realise `bindings`: teardown and build per interface, and the HAProxy file.
pub fn plan(bindings: &[Binding]) -> (Vec<Cmd>, Vec<Cmd>, String) {
    let ifaces: BTreeSet<&str> = bindings.iter().map(|b| b.iface.as_str()).collect();
    let (mut teardown, mut build) = (vec![], vec![]);
    for iface in ifaces {
        teardown.extend(tc::teardown(iface));
        let on: Vec<&Binding> = bindings.iter().filter(|b| b.iface == iface).collect();
        build.extend(tc::build(iface, &on));
    }
    let all: Vec<&Binding> = bindings.iter().collect();
    (teardown, build, haproxy::render(&all))
}

// ---------------------------------------------------------------- the engine

pub struct Engine<H: Host> {
    pub host: H,
    pub paths: Paths,
}

impl Engine<System> {
    pub fn system() -> Self {
        Engine { host: System, paths: Paths::system() }
    }
}

impl<H: Host> Engine<H> {
    pub fn new(host: H, paths: Paths) -> Self {
        Engine { host, paths }
    }

    /// Run a command. With `check`, a failure is an error carrying its output.
    pub fn run(&mut self, cmd: &[String], check: bool) -> Result<Output> {
        let out = match self.host.run(cmd) {
            Ok(o) => o,
            Err(e) if check => return Err(EngineError(format!("command failed: {}\n{e}", join(cmd)))),
            Err(e) => Output { ok: false, stdout: String::new(), stderr: e.to_string() },
        };
        if check && !out.ok {
            let why = if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr };
            return Err(EngineError(format!("command failed: {}\n{}", join(cmd), why.trim())));
        }
        Ok(out)
    }

    pub fn lock(&self) -> Result<Lock> {
        fs::create_dir_all(&self.paths.run_dir)?;
        let f = OpenOptions::new().create(true).truncate(false).write(true).open(self.paths.run_dir.join(".lock"))?;
        f.lock()?;
        Ok(Lock(f))
    }

    /// The lock if it's free now; None if another WANabee process holds it.
    pub fn try_lock(&self) -> Result<Option<Lock>> {
        fs::create_dir_all(&self.paths.run_dir)?;
        let f = OpenOptions::new().create(true).truncate(false).write(true).open(self.paths.run_dir.join(".lock"))?;
        match f.try_lock() {
            Ok(()) => Ok(Some(Lock(f))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub fn load_state(&self) -> Result<State> {
        match fs::read_to_string(self.paths.state_file()) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| EngineError(format!("{}: {e}", self.paths.state_file().display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save_state(&self, state: &State) -> Result<()> {
        let text = serde_json::to_string_pretty(state).map_err(|e| EngineError(e.to_string()))?;
        // 0644: `wanabee status` works without sudo
        let tmp = write_atomic(&self.paths.state_file(), &(text + "\n"), 0o644)?;
        fs::rename(tmp, self.paths.state_file())?;
        Ok(())
    }

    /// Append one record to the conditions log.
    pub fn log_event(&self, event: &str, fields: Value) -> Result<()> {
        let mut rec = Map::new();
        rec.insert("ts".into(), clock::utcnow().into());
        rec.insert("event".into(), event.into());
        if let Value::Object(f) = fields {
            rec.extend(f);
        }
        fs::create_dir_all(&self.paths.log_dir)?;
        let mut f = OpenOptions::new().create(true).append(true).open(self.paths.log_file())?;
        writeln!(f, "{}", Value::Object(rec))?;
        Ok(())
    }

    pub fn offload_state(&mut self, iface: &str) -> BTreeMap<String, Offload> {
        let cmd: Cmd = ["ethtool", "-k", iface].map(String::from).to_vec();
        self.run(&cmd, false).map(|o| parse_offloads(&o.stdout)).unwrap_or_default()
    }

    /// Set several offloads in one `ethtool -K` call: some drivers reset the link on every call.
    fn set_offloads(&mut self, iface: &str, settings: &[(String, bool)]) {
        if settings.is_empty() {
            return;
        }
        let mut cmd: Cmd = vec!["ethtool".into(), "-K".into(), iface.into()];
        for (key, on) in settings {
            cmd.push(key.clone());
            cmd.push(if *on { "on" } else { "off" }.into());
        }
        let _ = self.run(&cmd, false);
    }

    fn teardown_all(&mut self, ifaces: &BTreeSet<String>) {
        for iface in ifaces {
            for cmd in tc::teardown(iface) {
                let _ = self.run(&cmd, false);
            }
        }
    }

    /// Apply `bindings`; on any failure, rebuild `old` and return the error.
    pub fn realise(&mut self, bindings: &[Binding], old: &[Binding], ifaces: &BTreeSet<String>) -> Result<()> {
        let (_, build, cfg) = plan(bindings);
        self.teardown_all(ifaces); // also clears interfaces that no longer have bindings
        let attempt = (|| {
            for cmd in &build {
                self.run(cmd, true)?;
            }
            self.write_haproxy(&cfg, true)
        })();
        if let Err(e) = attempt {
            self.teardown_all(ifaces);
            let (_, old_build, old_cfg) = plan(old);
            for cmd in &old_build {
                let _ = self.run(cmd, false);
            }
            let _ = self.write_haproxy(&old_cfg, false);
            return Err(EngineError(format!("{e}\n(rolled back to the previous state)")));
        }
        Ok(())
    }

    /// Write WANabee's HAProxy file if it changed, checked by HAProxy first, then reload.
    pub fn write_haproxy(&mut self, text: &str, validate: bool) -> Result<()> {
        let own = self.paths.own_cfg.clone();
        let current = fs::read_to_string(&own).ok();
        if current.is_none() && text.trim() == haproxy::HEADER.trim() {
            return Ok(());
        }
        if current.as_deref() == Some(text) {
            return Ok(());
        }
        let has_frontends = text.trim() != haproxy::HEADER.trim();
        let tmp = write_atomic(&own, text, 0o644)?;
        // a file with no frontends left has nothing to check (and HAProxy refuses a config with
        // nothing to listen on); no -q, so a rejection says why
        if validate && has_frontends {
            let check: Cmd = ["haproxy", "-c", "-f"].map(String::from).into_iter().chain([tmp.display().to_string()]).collect();
            let out = self.run(&check, false)?;
            if !out.ok {
                let _ = fs::remove_file(&tmp);
                let why = format!("{}{}", out.stdout, out.stderr);
                return Err(EngineError(format!("HAProxy rejected the generated config:\n{}", why.trim())));
            }
        }
        fs::rename(&tmp, &own)?;
        let own_s = own.display().to_string();
        let loaded = self.host.haproxy_loads(&own_s);
        if has_frontends {
            // attach: the runtime drop-in makes HAProxy load our file (gone again after a reboot)
            let want = haproxy::dropin_text(&self.paths.main_cfg.display().to_string(), &own_s);
            if fs::read_to_string(&self.paths.dropin).ok().as_deref() != Some(want.as_str()) {
                write_atomic(&self.paths.dropin, &want, 0o644).and_then(|t| fs::rename(t, &self.paths.dropin))?;
                self.run(&["systemctl", "daemon-reload"].map(String::from), true)?;
            }
            let verb = if loaded {
                "reload" // already loads our file: pick up the new frontends gracefully
            } else if self.service_active("haproxy") {
                "restart" // running on its own config only; a reload keeps the old command line
            } else {
                "start"
            };
            self.run(&["systemctl", verb, "haproxy"].map(String::from), true)?;
        } else {
            // detach: drop our frontends now; without the drop-in, HAProxy's next start is its own config alone
            if loaded {
                self.run(&["systemctl", "reload", "haproxy"].map(String::from), true)?;
            }
            if self.paths.dropin.exists() {
                fs::remove_file(&self.paths.dropin)?;
                self.run(&["systemctl", "daemon-reload"].map(String::from), true)?;
            }
        }
        Ok(())
    }

    pub fn service_active(&mut self, name: &str) -> bool {
        self.run(&["systemctl", "is-active", "--quiet", name].map(String::from), false).is_ok_and(|o| o.ok)
    }

    /// Push b.applied to the live netem qdiscs; on failure put `previous` back.
    pub fn retune(&mut self, bindings: &[Binding], b: &Binding, previous: &Profile) -> Result<()> {
        let index = bindings
            .iter()
            .filter(|x| x.iface == b.iface)
            .position(|x| x.port == b.port)
            .ok_or_else(|| EngineError(format!("no binding on port {}", b.port)))?;
        let attempt = (|| {
            for cmd in tc::change(&b.iface, index, b) {
                self.run(&cmd, true)?;
            }
            Ok(())
        })();
        if attempt.is_err() {
            let mut old = b.clone();
            old.applied = previous.clone();
            for cmd in tc::change(&b.iface, index, &old) {
                let _ = self.run(&cmd, false);
            }
        }
        attempt
    }

    /// Start the wanabee-tune service (continuous compensation) if needed. False if it couldn't be started.
    pub fn ensure_controller(&mut self) -> bool {
        let active = ["systemctl", "is-active", "--quiet", TUNE_SERVICE].map(String::from);
        if self.run(&active, false).is_ok_and(|o| o.ok) {
            return true;
        }
        self.run(&["systemctl", "start", TUNE_SERVICE].map(String::from), false).is_ok_and(|o| o.ok)
    }

    pub fn preflight(&self, b: &Binding) -> Vec<String> {
        let mut problems = vec![];
        if !self.host.iface_exists(&b.iface) {
            problems.push(format!("no network interface '{}' (see: ip -br link)", b.iface));
        }
        // a backend goes into HAProxy's configuration: only a well-formed host:port may
        if let Some(be) = &b.backend {
            if crate::probe::split_host_port(be).is_none() {
                problems.push(format!("backend must be host:port (an IP address or host name), got {be:?}"));
            }
        }
        // HAProxy proxies TCP only: UDP is for a local listener
        if b.backend.is_some() && b.protocol != crate::binding::Protocol::Tcp {
            problems.push(format!("protocol {} needs local mode (-l, no proxy): HAProxy proxies TCP only", b.protocol));
        }
        // proxy mode: something already listening on the frontend's port and address is a clash
        // (WANabee's own frontend on that port is the one being replaced, so it doesn't count)
        if b.backend.is_some() {
            let ours = self.load_state().map(|s| s.bindings.iter().any(|x| x.port == b.port && x.backend.is_some())).unwrap_or(false);
            let want = b.bind_ip.as_deref().unwrap_or("");
            if !ours {
                if let Some((addr, _)) = self.host.tcp_listeners().into_iter().find(|(a, p)| *p == b.port && addrs_overlap(a, want)) {
                    let at = if addr.contains(':') { format!("[{addr}]:{}", b.port) } else { format!("{addr}:{}", b.port) };
                    problems.push(format!(
                        "port {} is already in use on this host (something is listening on {at}): choose another frontend port, or impair the service listening there instead (-l, or No proxy in the GUI)",
                        b.port
                    ));
                }
            }
        }
        // the frontend address (or, with no proxy, the local listener's) picks the interface; with
        // or without --backend it must be one of that interface's addresses
        if let Some(ip) = &b.bind_ip {
            if !self.host.iface_addrs(&b.iface).contains(ip) {
                problems.push(format!("{ip} isn't an address of {} (see: ip -br addr)", b.iface));
            }
        }
        problems
    }

    /// Proxy mode: a `bind` in haproxy.cfg on the frontend's port that nothing listens on yet is a
    /// possible clash, not an actual one, so it's a warning. (An active listener is a preflight error.)
    pub fn port_warnings(&self, b: &Binding) -> Vec<String> {
        if b.backend.is_none() {
            return vec![];
        }
        let cfg = fs::read_to_string(&self.paths.main_cfg).unwrap_or_default();
        let want = b.bind_ip.as_deref().unwrap_or("");
        let listening = self.host.tcp_listeners();
        haproxy_cfg_binds(&cfg)
            .into_iter()
            .filter(|(_, addr, lo, hi)| (*lo..=*hi).contains(&b.port) && addrs_overlap(addr, want))
            .filter(|_| !listening.iter().any(|(a, p)| *p == b.port && addrs_overlap(a, want)))
            .take(1)
            .map(|(line, _, _, _)| {
                format!(
                    "{} line {line} also binds port {}, though nothing listens there now: if that frontend starts, it will clash with this one",
                    self.paths.main_cfg.display(),
                    b.port
                )
            })
            .collect()
    }

    pub fn dry_run(&self, b: &Binding) -> Result<Plan> {
        let state = self.load_state()?;
        let mut new: Vec<Binding> = state.bindings.into_iter().filter(|x| x.port != b.port).collect();
        new.push(b.clone());
        let (teardown, build, haproxy) = plan(&new);
        Ok(Plan { teardown, build, haproxy, preflight: self.preflight(b) })
    }

    pub fn apply(&mut self, mut binding: Binding, actor: &str) -> Result<Binding> {
        let _lock = self.lock()?;
        let mut state = self.load_state()?;
        let problems = self.preflight(&binding);
        if !problems.is_empty() {
            return Err(EngineError(problems.join("\n")));
        }
        // trap 5: remember the settings found before the first apply, then turn off what is on
        let now = self.offload_state(&binding.iface);
        state.offloads.entry(binding.iface.clone()).or_insert_with(|| now.clone());
        let off: Vec<(String, bool)> = OFFLOADS
            .iter()
            .filter(|(key, _)| now.get(*key).is_some_and(|o| o.on && !o.fixed))
            .map(|(key, _)| (key.to_string(), false))
            .collect();
        self.set_offloads(&binding.iface.clone(), &off);
        let old = state.bindings.clone();
        binding.applied_at = clock::utcnow();
        let mut new: Vec<Binding> = old.iter().filter(|b| b.port != binding.port).cloned().collect();
        new.push(binding.clone());
        let ifaces: BTreeSet<String> = old.iter().chain(&new).map(|b| b.iface.clone()).collect();
        let haproxy_was_up = binding.backend.is_none() || self.service_active("haproxy");
        self.realise(&new, &old, &ifaces)?;
        if !haproxy_was_up {
            state.haproxy_started = true;
        }
        if binding.compensate == Compensate::Continuous && !self.ensure_controller() {
            binding.warnings.push(format!("couldn't start {TUNE_SERVICE}: settings will stay as applied"));
            *new.last_mut().unwrap() = binding.clone();
        }
        state.bindings = new;
        self.save_state(&state)?;
        self.log_event(
            "apply",
            json!({"actor": actor, "port": binding.port, "profile": binding.target.name,
                   "baseline": binding.baseline, "applied": binding.applied, "warnings": binding.warnings}),
        )?;
        Ok(binding)
    }

    /// Remove one binding, or all of them. Returns the ports cleared.
    pub fn clear(&mut self, port: Option<u16>, actor: &str) -> Result<Vec<u16>> {
        let lock = self.lock()?;
        let mut state = self.load_state()?;
        let old = state.bindings.clone();
        let new: Vec<Binding> = match port {
            None => vec![],
            Some(p) => old.iter().filter(|b| b.port != p).cloned().collect(),
        };
        if let Some(p) = port {
            if new.len() == old.len() {
                return Err(EngineError(format!("no WANabee binding on port {p}")));
            }
        }
        let ifaces: BTreeSet<String> = old.iter().map(|b| b.iface.clone()).collect();
        // stop what WANabee started and no longer needs: nothing it runs is enabled at boot (D-28).
        // HAProxy first, when WANabee started it: then there's no reload of a config that's going away.
        if state.haproxy_started && !new.iter().any(|b| b.backend.is_some()) {
            let _ = self.run(&["systemctl", "stop", "haproxy"].map(String::from), false);
            state.haproxy_started = false;
        }
        self.realise(&new, &old, &ifaces)?;
        if new.is_empty() {
            // restore the offload settings found before WANabee's first apply (what was on; the
            // rest is still off), one call per interface
            for (iface, settings) in std::mem::take(&mut state.offloads) {
                let on: Vec<(String, bool)> = settings.iter().filter(|(_, v)| v.on && !v.fixed).map(|(k, _)| (k.clone(), true)).collect();
                self.set_offloads(&iface, &on);
            }
        }
        state.bindings = new.clone();
        self.save_state(&state)?;
        self.log_event("clear", json!({"actor": actor, "port": port}))?;
        // wanabee-tune is stopped only after the lock is released: its control step takes the
        // lock, and holding it here would leave systemd waiting for its stop timeout
        drop(lock);
        if !new.iter().any(|b| b.compensate == Compensate::Continuous) {
            let _ = self.run(&["systemctl", "stop", TUNE_SERVICE].map(String::from), false);
        }
        Ok(old.iter().filter(|b| !new.iter().any(|n| n.port == b.port)).map(|b| b.port).collect())
    }

    pub fn counters(&mut self, iface: &str, handle: &str) -> Option<Counters> {
        let cmd: Cmd = ["tc", "-s", "qdisc", "show", "dev", iface].map(String::from).to_vec();
        self.run(&cmd, false).ok().and_then(|o| parse_counters(&o.stdout, handle))
    }

    pub fn status(&mut self) -> Result<Vec<StatusRow>> {
        let state = self.load_state()?;
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut rows = vec![];
        for b in state.bindings {
            let i = seen.entry(b.iface.clone()).or_insert(0);
            let handle = tc::handle_for(*i);
            *i += 1;
            let down = self.counters(&b.iface, &handle);
            let up = self.counters(tc::IFB, &handle);
            rows.push(StatusRow { binding: b, down, up });
        }
        Ok(rows)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::binding::{make_binding, Spec};
    use crate::compensate::Baseline;
    use crate::profile::get;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Records every command; fails any command containing `fail_on`.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub ran: Vec<String>,
        pub fail_on: Option<String>,
        pub haproxy_rejects: bool,
        pub ethtool: String,
        pub tc_stats: String,
        /// HAProxy not running (as after a reboot with haproxy disabled)
        pub haproxy_down: bool,
        /// wanabee-tune not running
        pub tune_down: bool,
        /// TCP listeners `ss` would report
        pub listeners: Vec<(String, u16)>,
    }

    impl Host for Fake {
        fn run(&mut self, cmd: &[String]) -> io::Result<Output> {
            let line = cmd.join(" ");
            self.ran.push(line.clone());
            match line.as_str() {
                "systemctl stop haproxy" => self.haproxy_down = true,
                "systemctl start haproxy" | "systemctl restart haproxy" => self.haproxy_down = false,
                _ => {}
            }
            let failed = self.fail_on.as_ref().is_some_and(|f| line.contains(f.as_str()))
                || (self.haproxy_rejects && line.starts_with("haproxy -c"))
                || (line.starts_with("haproxy -c") && !fs::read_to_string(&cmd[cmd.len() - 1]).unwrap_or_default().contains("frontend"))
                || (self.haproxy_down && line == "systemctl is-active --quiet haproxy")
                || (self.tune_down && line == "systemctl is-active --quiet wanabee-tune");
            let stdout = match cmd[0].as_str() {
                "ethtool" if cmd[1] == "-k" => self.ethtool.clone(),
                "tc" if cmd[1] == "-s" => self.tc_stats.clone(),
                _ => String::new(),
            };
            Ok(Output { ok: !failed, stdout, stderr: if failed { "said no".into() } else { String::new() } })
        }
        fn iface_exists(&self, iface: &str) -> bool {
            iface != "nope0"
        }
        fn iface_addrs(&self, _: &str) -> Vec<String> {
            vec!["192.0.2.10".into(), "fd00::5".into()]
        }
        fn haproxy_loads(&self, _: &str) -> bool {
            !self.haproxy_down
        }
        fn tcp_listeners(&self) -> Vec<(String, u16)> {
            self.listeners.clone()
        }
    }

    pub(crate) fn engine() -> Engine<Fake> {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("wanabee-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = Paths {
            run_dir: dir.join("run"),
            log_dir: dir.join("log"),
            main_cfg: dir.join("haproxy.cfg"),
            own_cfg: dir.join("run/haproxy.cfg"),
            dropin: dir.join("systemd/haproxy.service.d/wanabee.conf"),
        };
        Engine::new(Fake { ethtool: ETHTOOL.into(), ..Default::default() }, paths)
    }

    pub(crate) fn binding(port: u16, backend: Option<&str>, compensate: Compensate) -> Binding {
        let spec = Spec {
            backend: backend.map(String::from),
            baseline: Some(Baseline::rtt(2.0, 0.0, "manual")),
            compensate,
            ..Default::default()
        };
        make_binding(get("transatlantic-mpls").unwrap(), port, "enp1s0", spec)
    }

    const ETHTOOL: &str = "Features for enp1s0:\nrx-checksumming: on\ntcp-segmentation-offload: on\n\ttx-tcp-segmentation: on\ngeneric-segmentation-offload: on\ngeneric-receive-offload: off\nlarge-receive-offload: off [fixed]\n";

    #[test]
    fn state_roundtrip() {
        let e = engine();
        assert_eq!(e.load_state().unwrap(), State::default());
        let mut b = binding(8443, Some("10.0.0.20:443"), Compensate::Continuous);
        b.legs.insert("client".into(), [1.5, 0.25]);
        b.leg_status.insert("client".into(), "icmp".into());
        let state = State { bindings: vec![b], offloads: BTreeMap::from([("enp1s0".into(), parse_offloads(ETHTOOL))]), haproxy_started: false };
        e.save_state(&state).unwrap();
        assert_eq!(e.load_state().unwrap(), state);
        let text = fs::read_to_string(e.paths.state_file()).unwrap();
        assert!(text.contains("\"compensate\": \"continuous\"") && text.contains("\"model\": \"gemodel\""));
    }

    #[test]
    fn reads_a_state_file_written_by_the_python_version() {
        let e = engine();
        let py = r#"{"bindings": [{"port": 8443, "iface": "enp1s0", "backend": null,
          "target": {"name": "t", "description": "", "down": {"delay_ms": 40.0, "jitter_ms": 4.0,
            "distribution": "normal", "rate_bps": 50000000, "loss": {"model": "gemodel", "pct": 0.0, "p": 0.03, "r": 30.0},
            "duplicate_pct": 0.0, "corrupt_pct": 0.0, "reorder_pct": 0.0},
            "up": {"delay_ms": 40.0, "jitter_ms": 4.0, "distribution": "normal", "rate_bps": null,
            "loss": {"model": "none", "pct": 0.0, "p": 0.0, "r": 100.0}, "duplicate_pct": 0.0, "corrupt_pct": 0.0, "reorder_pct": 0.0},
            "reorder_on_jitter": false, "placement": "split", "source": "builtin"},
          "baseline": {"rtt_ms": 2.0, "jitter_ms": 0.0, "loss_pct": 0.0, "up_ms": null, "down_ms": null, "source": "manual"},
          "compensate": "once", "warnings": [], "applied_at": "2026-11-21T14:03:07+00:00",
          "applied": {"name": "t", "down": {"delay_ms": 39.0}, "up": {"delay_ms": 39.0}},
          "client": null, "probe": null, "legs": {}, "leg_status": {}, "last_adjust": "", "last_tick": ""}],
          "offloads": {"enp1s0": {"tso": {"on": true, "fixed": false}}}}"#;
        fs::create_dir_all(&e.paths.run_dir).unwrap();
        fs::write(e.paths.state_file(), py).unwrap();
        let s = e.load_state().unwrap();
        assert_eq!(s.bindings[0].target.down.rate_bps, Some(50_000_000));
        assert_eq!(s.bindings[0].applied.up.delay_ms, 39.0);
        assert!(s.offloads["enp1s0"]["tso"].on);
    }

    #[test]
    fn apply_builds_writes_reloads_and_records() {
        let mut e = engine();
        let b = e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Once), "alice").unwrap();
        assert!(!b.applied_at.is_empty());
        let ran = e.host.ran.join("\n");
        // one call, only what is on and changeable (lro is fixed off in the fixture)
        assert!(ran.contains("ethtool -K enp1s0 tso off gso off\n") || ran.ends_with("ethtool -K enp1s0 tso off gso off"), "{ran}");
        assert_eq!(ran.matches("ethtool -K").count(), 1);
        assert!(ran.contains("tc qdisc add dev enp1s0 parent 1:10 handle 10: netem delay 39ms"));
        assert!(ran.contains("haproxy -c -f") && ran.contains("systemctl reload haproxy"));
        assert!(!ran.contains("systemctl start")); // 'once' needs no controller
        assert!(fs::read_to_string(&e.paths.own_cfg).unwrap().contains("bind :8443"));
        let s = e.load_state().unwrap();
        assert_eq!(s.bindings, vec![b]);
        assert_eq!(s.offloads["enp1s0"]["tso"], Offload { on: true, fixed: false });
        let log = fs::read_to_string(e.paths.log_file()).unwrap();
        assert!(log.contains("\"event\":\"apply\"") && log.contains("\"actor\":\"alice\""));
    }

    #[test]
    fn reapplying_a_port_replaces_it_and_keeps_the_first_offloads() {
        let mut e = engine();
        e.apply(binding(8443, None, Compensate::Once), "t").unwrap();
        e.host.ethtool = ETHTOOL.replace(": on", ": off");
        e.apply(binding(9443, None, Compensate::Once), "t").unwrap();
        e.apply(binding(8443, None, Compensate::Off), "t").unwrap();
        let s = e.load_state().unwrap();
        assert_eq!(s.bindings.iter().map(|b| b.port).collect::<Vec<_>>(), vec![9443, 8443]);
        assert!(s.offloads["enp1s0"]["tso"].on);
        assert!(!e.paths.own_cfg.exists()); // impair-only bindings need no HAProxy file
    }

    #[test]
    fn failed_build_rolls_back_to_the_previous_tree() {
        let mut e = engine();
        e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Once), "t").unwrap();
        let before = e.load_state().unwrap();
        let cfg_before = fs::read_to_string(&e.paths.own_cfg).unwrap();
        e.host.ran.clear();
        e.host.fail_on = Some("dst_port 9443".into());
        let err = e.apply(binding(9443, Some("10.0.0.21:443"), Compensate::Once), "t").unwrap_err();
        assert!(err.0.contains("rolled back"), "{err}");
        assert_eq!(e.load_state().unwrap(), before);
        assert_eq!(fs::read_to_string(&e.paths.own_cfg).unwrap(), cfg_before);
        // after the failure: teardown, then the old single-binding tree again
        let last_build = e.host.ran.iter().rposition(|c| c.contains("root handle 1: htb")).unwrap();
        assert!(e.host.ran[last_build..].iter().any(|c| c.contains("src_port 8443")));
        assert!(!e.host.ran[last_build..].iter().any(|c| c.contains("9443")));
    }

    #[test]
    fn haproxy_rejection_rolls_back_and_says_why() {
        let mut e = engine();
        e.host.haproxy_rejects = true;
        let err = e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Once), "t").unwrap_err();
        assert!(err.0.starts_with("HAProxy rejected the generated config"), "{err}");
        assert!(!e.paths.own_cfg.exists());
        assert!(e.load_state().unwrap().bindings.is_empty());
    }

    #[test]
    fn preflight_refuses_missing_interfaces() {
        let mut e = engine();
        let mut b = binding(8443, None, Compensate::Once);
        b.iface = "nope0".into();
        assert!(e.apply(b, "t").unwrap_err().0.contains("no network interface 'nope0'"));
        assert!(e.host.ran.is_empty()); // nothing touched
    }

    #[test]
    fn continuous_starts_the_controller_or_warns() {
        let mut e = engine();
        e.host.fail_on = Some("systemctl is-active".into());
        e.apply(binding(8443, None, Compensate::Continuous), "t").unwrap();
        assert!(e.host.ran.iter().any(|c| c == "systemctl start wanabee-tune"));
        e.host.fail_on = Some("wanabee-tune".into());
        let b = e.apply(binding(9443, None, Compensate::Continuous), "t").unwrap();
        assert!(b.warnings.iter().any(|w| w.contains("couldn't start wanabee-tune")));
        assert_eq!(e.load_state().unwrap().bindings[1].warnings, b.warnings);
    }

    #[test]
    fn clear_one_then_all_restores_offloads() {
        let mut e = engine();
        e.apply(binding(8443, None, Compensate::Once), "t").unwrap();
        e.apply(binding(9443, None, Compensate::Once), "t").unwrap();
        assert_eq!(e.clear(Some(8443), "t").unwrap(), vec![8443]);
        assert_eq!(e.load_state().unwrap().bindings[0].port, 9443);
        assert!(e.clear(Some(1), "t").unwrap_err().0.contains("no WANabee binding on port 1"));
        e.host.ran.clear();
        assert_eq!(e.clear(None, "t").unwrap(), vec![9443]);
        let ran = e.host.ran.join("\n");
        assert!(ran.contains("ethtool -K enp1s0 gso on tso on"), "{ran}"); // what was on, in one call
        assert_eq!(ran.matches("ethtool -K").count(), 1);
        assert!(!ran.contains("gro") && !ran.contains("lro")); // off before (and lro fixed): left alone
        assert!(!ran.contains("qdisc add"));
        assert_eq!(e.load_state().unwrap(), State::default());
    }

    #[test]
    fn retune_restores_the_previous_settings_on_failure() {
        let mut e = engine();
        let (a, mut b) = (binding(80, None, Compensate::Once), binding(8443, None, Compensate::Continuous));
        let previous = b.applied.clone();
        b.applied.down.delay_ms = 38.0;
        b.applied.up.delay_ms = 38.0;
        e.retune(&[a.clone(), b.clone()], &b, &previous).unwrap();
        assert_eq!(e.host.ran.len(), 2);
        assert!(e.host.ran[0].starts_with("tc qdisc change dev enp1s0 parent 1:11 handle 11: netem delay 38ms"));
        e.host.ran.clear();
        e.host.fail_on = Some("dev ifb0".into());
        assert!(e.retune(&[a, b.clone()], &b, &previous).is_err());
        assert_eq!(e.host.ran.len(), 4);
        assert!(e.host.ran[2].contains("delay 39ms") && e.host.ran[3].contains("delay 39ms"));
    }

    #[test]
    fn dry_run_shows_the_whole_tree_and_problems() {
        let mut e = engine();
        e.apply(binding(8443, None, Compensate::Once), "t").unwrap();
        let p = e.dry_run(&binding(5201, Some("10.0.0.20:443"), Compensate::Once)).unwrap();
        let build = p.build.iter().map(|c| c.join(" ")).collect::<Vec<_>>().join("\n");
        assert!(build.contains("src_port 8443 classid 1:10") && build.contains("src_port 5201 classid 1:11"));
        assert!(p.haproxy.contains("bind :5201"));
        assert!(p.preflight.is_empty());
        let mut bad = binding(5201, None, Compensate::Once);
        bad.iface = "nope0".into();
        assert_eq!(e.dry_run(&bad).unwrap().preflight.len(), 1); // what would fail is reported, not raised
    }

    const TC_STATS: &str = "qdisc htb 1: root refcnt 2 r2q 1000 default 0x99 direct_packets_stat 0
 Sent 9000 bytes 90 pkt (dropped 0, overlimits 0 requeues 0)
 backlog 0b 0p requeues 0
qdisc netem 10: parent 1:10 limit 1000 delay 39ms  4ms
 Sent 123456 bytes 789 pkt (dropped 12, overlimits 3 requeues 0)
 backlog 3028b 2p requeues 0
qdisc netem 11: parent 1:11 limit 1000 delay 10ms
 Sent 5 bytes 1 pkt (dropped 0, overlimits 0 requeues 0)
 backlog 0b 0p requeues 0
";

    #[test]
    fn counters_and_status() {
        assert_eq!(
            parse_counters(TC_STATS, "10:"),
            Some(Counters { bytes: 123456, packets: 789, dropped: 12, overlimits: 3, backlog_pkts: 2 })
        );
        assert_eq!(parse_counters(TC_STATS, "11:").unwrap().packets, 1);
        assert_eq!(parse_counters(TC_STATS, "12:"), None);
        assert_eq!(parse_counters(TC_STATS, "1:"), None); // the HTB root is not a netem
        let mut e = engine();
        e.apply(binding(8443, None, Compensate::Once), "t").unwrap();
        e.host.tc_stats = TC_STATS.into();
        let rows = e.status().unwrap();
        assert_eq!(rows[0].down.as_ref().unwrap().dropped, 12);
    }

    #[test]
    fn offload_parsing() {
        let o = parse_offloads(ETHTOOL);
        assert_eq!(o.len(), 4);
        assert_eq!(o["lro"], Offload { on: false, fixed: true });
        assert_eq!(o["tso"], Offload { on: true, fixed: false });
    }

    #[test]
    fn lock_is_exclusive() {
        let e = engine();
        let held = e.lock().unwrap();
        let other = OpenOptions::new().write(true).open(e.paths.run_dir.join(".lock")).unwrap();
        assert!(matches!(other.try_lock(), Err(fs::TryLockError::WouldBlock)));
        drop(held);
        assert!(other.try_lock().is_ok());
    }

    // D-28: apply starts only what it needs, at run time; clear stops it; nothing persists in /etc
    #[test]
    fn apply_starts_haproxy_and_tune_for_this_boot_and_clear_stops_them() {
        let mut e = engine();
        e.host.haproxy_down = true;
        e.host.tune_down = true;
        e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Continuous), "alice").unwrap();
        let ran = e.host.ran.join("\n");
        assert!(ran.contains("systemctl start haproxy") && ran.contains("systemctl start wanabee-tune"));
        assert!(!ran.contains("enable"));
        let dropin = fs::read_to_string(&e.paths.dropin).unwrap();
        assert!(dropin.contains(&format!("-f {}", e.paths.own_cfg.display())));
        assert!(e.load_state().unwrap().haproxy_started);

        e.host.ran.clear();
        e.clear(None, "alice").unwrap();
        let ran = e.host.ran.join("\n");
        assert!(ran.contains("systemctl stop wanabee-tune") && ran.contains("systemctl stop haproxy"));
        assert!(!e.paths.dropin.exists());
        assert!(!e.load_state().unwrap().haproxy_started);
    }

    // clear must not hold the lock while stopping wanabee-tune (whose step waits on it), and a
    // HAProxy that WANabee started is stopped, not reloaded first
    #[test]
    fn clear_stops_haproxy_before_reloading_and_tune_after_unlocking() {
        let mut e = engine();
        e.host.haproxy_down = true;
        e.host.tune_down = true;
        e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Continuous), "alice").unwrap();
        e.host.haproxy_down = false;
        e.host.ran.clear();
        e.clear(None, "alice").unwrap();
        let ran = e.host.ran.clone();
        let at = |s: &str| ran.iter().position(|c| c.contains(s)).unwrap_or_else(|| panic!("{s} not run: {ran:?}"));
        assert!(at("systemctl stop haproxy") < at("tc qdisc del"));
        assert!(!ran.iter().any(|c| c.contains("systemctl reload haproxy")), "{ran:?}");
        assert_eq!(at("systemctl stop wanabee-tune"), ran.len() - 1);
        assert!(e.try_lock().unwrap().is_some());
    }

    #[test]
    fn try_lock_says_when_the_lock_is_taken() {
        let e = engine();
        let held = e.lock().unwrap();
        assert!(e.try_lock().unwrap().is_none());
        drop(held);
        assert!(e.try_lock().unwrap().is_some());
    }

    #[test]
    fn haproxy_that_was_already_running_is_reloaded_never_stopped() {
        let mut e = engine();
        e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Once), "alice").unwrap();
        assert!(!e.load_state().unwrap().haproxy_started);
        e.host.ran.clear();
        e.clear(None, "alice").unwrap();
        let ran = e.host.ran.join("\n");
        assert!(!ran.contains("systemctl stop haproxy"), "{ran}");
        assert!(ran.contains("systemctl reload haproxy"));
    }


    #[test]
    fn ip_addr_output_parses_per_interface() {
        let text = "1: lo    inet 127.0.0.1/8 scope host lo\n2: enp1s0    inet 192.0.2.10/24 brd 192.0.2.255 scope global enp1s0\n2: enp1s0    inet6 fd00::5/64 scope global\n2: enp1s0    inet6 fe80::1/64 scope link\n";
        let m = parse_ip_addr(text);
        assert_eq!(m["enp1s0"], vec!["192.0.2.10", "fd00::5"]);
        assert_eq!(m["lo"], vec!["127.0.0.1"]);
    }

    #[test]
    fn a_frontend_address_must_belong_to_the_interface() {
        let mut e = engine();
        let mut b = binding(8443, Some("10.0.0.20:443"), Compensate::Once);
        b.bind_ip = Some("10.9.9.9".into());
        assert!(e.apply(b.clone(), "t").unwrap_err().0.contains("isn't an address of enp1s0"));
        b.bind_ip = Some("192.0.2.10".into());
        e.apply(b, "t").unwrap();
        assert!(fs::read_to_string(&e.paths.own_cfg).unwrap().contains("bind 192.0.2.10:8443"));
    }

    // 0.3.0-0.3.2: "No proxy" (apply without --backend) was refused, because --frontend always
    // carries an address and the check still expected one only with --backend
    #[test]
    fn no_proxy_takes_the_local_listener_address() {
        let mut e = engine();
        let mut b = binding(22, None, Compensate::Off);
        b.bind_ip = Some("192.0.2.10".into());
        e.apply(b.clone(), "t").unwrap();
        assert!(!fs::read_to_string(&e.paths.own_cfg).unwrap_or_default().contains("bind"));
        b.bind_ip = Some("10.9.9.9".into());
        assert!(e.apply(b, "t").unwrap_err().0.contains("isn't an address of enp1s0"));
    }

    #[test]
    fn a_listening_port_is_a_clash_and_a_configured_one_a_warning() {
        let mut e = engine();
        let b = || {
            let mut b = binding(8443, Some("10.0.0.20:443"), Compensate::Once);
            b.bind_ip = Some("192.0.2.10".into());
            b
        };
        // something listens on every address: refused, nothing changed
        e.host.listeners = vec![("0.0.0.0".into(), 8443), ("127.0.0.1".into(), 9443)];
        let err = e.apply(b(), "t").unwrap_err().0;
        assert!(err.contains("port 8443 is already in use") && err.contains("0.0.0.0:8443"), "{err}");
        assert!(e.load_state().unwrap().bindings.is_empty());
        // a listener on another address doesn't overlap
        e.host.listeners = vec![("127.0.0.1".into(), 8443)];
        assert!(e.preflight(&b()).is_empty());
        // only configured in haproxy.cfg (a range, here): a warning, and the apply goes ahead
        fs::write(&e.paths.main_cfg, "frontend web\n    bind :8000-8500 # test range\n").unwrap();
        let w = e.port_warnings(&b());
        assert!(w.len() == 1 && w[0].contains("line 2 also binds port 8443"), "{w:?}");
        e.apply(b(), "t").unwrap();
        // re-applying over WANabee's own frontend isn't a clash with itself
        e.host.listeners = vec![("192.0.2.10".into(), 8443)];
        assert!(e.preflight(&b()).is_empty());
        assert!(e.port_warnings(&b()).is_empty(), "listening now, so it's not just configured");
        // local mode is about a listener being there: neither applies
        let mut l = binding(22, None, Compensate::Off);
        l.bind_ip = Some("192.0.2.10".into());
        e.host.listeners = vec![("0.0.0.0".into(), 22)];
        assert!(e.preflight(&l).is_empty() && e.port_warnings(&l).is_empty());
    }

    #[test]
    fn listeners_and_binds_parse() {
        let ss = "LISTEN 0 4096 0.0.0.0:22 0.0.0.0:*\nLISTEN 0 4096 [::]:8443 [::]:*\nLISTEN 0 4096 127.0.0.53%lo:53 0.0.0.0:*\nLISTEN 0 511 *:80 *:*\n";
        assert_eq!(
            parse_ss_listeners(ss),
            vec![("0.0.0.0".into(), 22), ("::".into(), 8443), ("127.0.0.53".into(), 53), ("*".into(), 80)]
        );
        let cfg = "global\n  # bind :1\nfrontend a\n  bind 192.0.2.10:443,ipv6@[::]:8443 ssl crt x\n  bind :8000-8010\n  bind unix@/run/x.sock\n  bind quic4@:443\n";
        assert_eq!(
            haproxy_cfg_binds(cfg),
            vec![(4, "192.0.2.10".into(), 443, 443), (4, "::".into(), 8443, 8443), (5, "".into(), 8000, 8010)]
        );
        assert!(addrs_overlap("", "192.0.2.10") && addrs_overlap("::", "fd00::5") && !addrs_overlap("127.0.0.1", "192.0.2.10"));
    }

    #[test]
    fn udp_is_local_mode_only() {
        use crate::binding::Protocol;
        let mut e = engine();
        let mut b = binding(5004, None, Compensate::Off);
        b.bind_ip = Some("192.0.2.10".into());
        b.protocol = Protocol::Udp;
        e.apply(b.clone(), "t").unwrap();
        assert!(e.host.ran.iter().any(|c| c.contains("ip_proto udp src_port 5004")));
        assert_eq!(e.load_state().unwrap().bindings[0].protocol, Protocol::Udp);
        let mut p = binding(8443, Some("10.0.0.20:443"), Compensate::Once);
        p.protocol = Protocol::Both;
        assert!(e.apply(p, "t").unwrap_err().0.contains("HAProxy proxies TCP only"));
    }

    // 0.2.4-0.2.6: clearing the last link failed, because the frontend-less file was checked
    #[test]
    fn clearing_the_last_link_needs_no_haproxy_check() {
        let mut e = engine();
        e.apply(binding(8443, Some("10.0.0.20:443"), Compensate::Once), "t").unwrap();
        e.apply(binding(9443, Some("10.0.0.21:443"), Compensate::Once), "t").unwrap();
        e.clear(Some(8443), "t").unwrap();
        e.host.ran.clear();
        e.clear(None, "t").unwrap();
        assert!(!e.host.ran.iter().any(|c| c.starts_with("haproxy -c")));
        assert!(e.load_state().unwrap().bindings.is_empty());
        assert!(!fs::read_to_string(&e.paths.own_cfg).unwrap().contains("frontend"));
    }


    #[test]
    fn the_interface_follows_from_the_frontend_address() {
        let m = parse_ip_addr("2: enp1s0    inet 192.0.2.10/24 scope global enp1s0\n3: ens19    inet 10.0.0.2/24 scope global ens19\n3: ens19    inet6 fd00::5/64 scope global\n");
        assert_eq!(iface_for(&m, "10.0.0.2").as_deref(), Some("ens19"));
        assert_eq!(iface_for(&m, "fd00::5").as_deref(), Some("ens19"));
        assert_eq!(iface_for(&m, "192.0.2.10").as_deref(), Some("enp1s0"));
        assert_eq!(iface_for(&m, "10.9.9.9"), None);
    }

}
