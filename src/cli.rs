// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! What the three programs (`wanabee`, `wanabee-tune`, `wanabee-web`) share: argument parsing,
//! a few host helpers, and the glibc stand-ins every binary needs.

use std::collections::BTreeMap;

pub type Res<T = ()> = Result<T, String>;


/// Parsed command-line options: positionals, `--name value` options and `--flag` switches.
pub struct Args {
    pub pos: Vec<String>,
    pub opts: BTreeMap<String, String>,
    pub flags: Vec<String>,
}

impl Args {
    pub fn parse(raw: &[String], valued: &[&str], switches: &[&str]) -> Res<Self> {
        let mut a = Args { pos: vec![], opts: BTreeMap::new(), flags: vec![] };
        let mut it = raw.iter();
        while let Some(arg) = it.next() {
            if arg == "-h" || arg == "--help" {
                return Err("help".into());
            }
            if !arg.starts_with('-') || arg == "-" {
                a.pos.push(arg.clone());
                continue;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (arg.as_str(), None),
            };
            if valued.contains(&name) {
                let v = match inline {
                    Some(v) => v,
                    None => it.next().cloned().ok_or(format!("{name} needs a value"))?,
                };
                a.opts.insert(name.to_string(), v);
            } else if switches.contains(&name) && inline.is_none() {
                a.flags.push(name.to_string());
            } else {
                return Err(format!("unknown option '{arg}'"));
            }
        }
        Ok(a)
    }
    pub fn get(&self, k: &str) -> Option<&str> {
        self.opts.get(k).map(String::as_str)
    }
    pub fn has(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }
    /// `--frontend 192.0.2.10:80` or `--frontend [fd00::5]:80`: an address of this host and a port.
    pub fn frontend(&self, k: &str) -> Res<Option<(String, u16)>> {
        let Some(v) = self.get(k) else { return Ok(None) };
        let bad = || format!("{k} must be address:port, an address of this host (e.g. 192.0.2.10:80), got '{v}'");
        let (ip, port) = v.rsplit_once(':').ok_or_else(bad)?;
        let ip = ip.trim_start_matches('[').trim_end_matches(']');
        let port = port.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(bad)?;
        ip.parse::<std::net::IpAddr>().map_err(|_| bad())?;
        Ok(Some((ip.to_string(), port)))
    }
    /// apply/render's master switch: -p (proxy: --frontend and --backend) or -l (local listener:
    /// --listener). Returns the address and port on this host, and the backend (proxy mode only).
    pub fn endpoint(&self, cmd: &str) -> Res<(String, u16, Option<String>)> {
        let (p, l) = (self.has("-p") || self.has("--proxy"), self.has("-l") || self.has("--local"));
        let need = format!(
            "{cmd} needs a mode: -p (proxy: --frontend ADDRESS:PORT --backend HOST:PORT) or -l (local listener: --listener ADDRESS:PORT)"
        );
        match (p, l) {
            (true, false) => {
                for k in ["--listener", "--probe"] {
                    if self.get(k).is_some() {
                        return Err(format!("{k} is for -l (local listener); with -p the backend is what gets measured"));
                    }
                }
                let (ip, port) = self.frontend("--frontend")?.ok_or("-p needs --frontend ADDRESS:PORT (what clients connect to: an address of this host)")?;
                let backend = self.get("--backend").ok_or("-p needs --backend HOST:PORT (what clients are proxied to)")?;
                crate::probe::split_host_port(backend).ok_or(format!("--backend must be host:port, got '{backend}'"))?;
                Ok((ip, port, Some(backend.to_string())))
            }
            (false, true) => {
                for k in ["--frontend", "--backend"] {
                    if self.get(k).is_some() {
                        return Err(format!("{k} is for -p (proxy); with -l there is no frontend or backend, only --listener"));
                    }
                }
                let (ip, port) = self.frontend("--listener")?.ok_or("-l needs --listener ADDRESS:PORT (the service on this host to impair)")?;
                Ok((ip, port, None))
            }
            (true, true) => Err(format!("-p and -l can't be combined. {need}")),
            (false, false) => Err(need),
        }
    }
    pub fn port(&self, k: &str) -> Res<Option<u16>> {
        self.get(k)
            .map(|v| v.parse::<u16>().ok().filter(|p| *p > 0).ok_or(format!("{k} must be a port number, 1-65535")))
            .transpose()
    }
    pub fn num(&self, k: &str, default: usize) -> Res<usize> {
        self.get(k).map(|v| v.parse().map_err(|_| format!("{k} must be a number"))).unwrap_or(Ok(default))
    }
    pub fn one_pos(&self, what: &str) -> Res<&str> {
        match self.pos.as_slice() {
            [one] => Ok(one),
            [] => Err(format!("missing {what}")),
            _ => Err(format!("unexpected argument '{}'", self.pos[1])),
        }
    }
    pub fn no_pos(&self) -> Res {
        match self.pos.first() {
            Some(p) => Err(format!("unexpected argument '{p}'")),
            None => Ok(()),
        }
    }
}

/// tc, ip and ethtool live in sbin, which ordinary users' PATH often lacks.
pub fn add_sbin_to_path() {
    let path = std::env::var("PATH").unwrap_or_default();
    let missing: Vec<&str> = ["/usr/sbin", "/sbin"].into_iter().filter(|d| !path.split(':').any(|p| p == *d)).collect();
    if !missing.is_empty() {
        std::env::set_var("PATH", format!("{path}:{}", missing.join(":")));
    }
}

pub fn default_iface() -> String {
    let out = std::process::Command::new("ip")
        .args(["route", "show", "default"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let parts: Vec<&str> = out.split_whitespace().collect();
    parts.iter().position(|w| *w == "dev").and_then(|i| parts.get(i + 1)).unwrap_or(&"eth0").to_string()
}

pub fn need_root() -> Res {
    if crate::service::is_root() {
        Ok(())
    } else {
        Err("This command changes the network configuration: run it with sudo.".into())
    }
}


/// std refers to these glibc 2.39 functions weakly, but building on a 2.39 host makes the
/// binary demand glibc 2.39 outright. WANabee never asks std for pidfds, so std never
/// calls them; these stand-ins keep the binary running on glibc 2.35+ (Debian 12, Ubuntu 22.04).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod glibc_compat {
    use std::ffi::{c_char, c_int, c_void};

    #[no_mangle]
    pub extern "C" fn pidfd_spawnp(
        _pidfd: *mut c_int,
        _path: *const c_char,
        _file_actions: *const c_void,
        _attrp: *const c_void,
        _argv: *const *const c_char,
        _envp: *const *const c_char,
    ) -> c_int {
        38 // ENOSYS
    }

    #[no_mangle]
    pub extern "C" fn pidfd_getpid(_pidfd: c_int) -> c_int {
        -1
    }
}

/// `wanabee --help`: also served to the web GUI's Help page.
pub const USAGE: &str = "usage: wanabee <command> [options]

  profiles                    list profiles
  show <profile> [--json]     show one profile
  validate [--iface IF]       check this host is ready for WANabee
  validate <file>...          check profile files instead
  baseline                    measure the real path (changes nothing)
      [--backend HOST:PORT] [--samples N]
  apply <profile> -p --frontend ADDRESS:PORT --backend HOST:PORT
                              proxy mode: WANabee creates an HAProxy frontend on this host
                              (ADDRESS:PORT, what clients connect to) proxied to the backend
  apply <profile> -l --listener ADDRESS:PORT [--probe HOST:PORT] [--protocol tcp|udp|both]
                              local mode: no proxy; impair the service already listening on
                              this host at ADDRESS:PORT. --probe measures a real path beyond it
                              (a TCP port). --protocol picks the traffic (default tcp)
                              In both, the interface is the one with that address.
      [--placement split|ingress|egress]
      [--compensate continuous|once|off]   (default continuous)
      [--client ADDRESS|CIDR] only these clients get through; tc drops everyone else's
                              packets to the port (default: anyone)
      [--samples N]
      [--baseline-rtt MS] [--baseline-jitter MS] [--baseline-loss PCT]
      [--baseline-up MS] [--baseline-down MS]
      [--strict]              refuse to apply if there are warnings
      [--dry-run]             print what would happen; change nothing
  render <profile> -p --frontend ADDRESS:PORT --backend HOST:PORT
  render <profile> -l --listener ADDRESS:PORT [--protocol tcp|udp|both]
                              print the tc commands and HAProxy config for one binding alone
  status [--watch]            active bindings and counters
  clear [--port N]            remove one binding, or everything
  log [--port N] [-n N]       conditions log
  --version

apply starts what it needs (HAProxy, wanabee-tune) and clear stops it; nothing is enabled at boot,\nso a reboot returns the host to its default state. The optional web GUI is wanabee-web.\n\nDocumentation and issues: https://github.com/sector7g/WANabee";

/// A progress line for slow steps: on a terminal, a spinner and the seconds so far, redrawn in
/// place and erased when the step ends; otherwise (a pipe or a log) the message once.
pub struct Spinner {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Spinner {
    pub fn start(msg: &str) -> Spinner {
        use std::io::{IsTerminal, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        if !std::io::stdout().is_terminal() {
            println!("{msg}");
            return Spinner { stop, thread: None };
        }
        let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .is_some_and(|v| v.to_ascii_uppercase().replace('-', "").contains("UTF8"));
        let frames: Vec<char> = if utf8 { "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars().collect() } else { "|/-\\".chars().collect() };
        let (s2, msg) = (stop.clone(), msg.to_string());
        let thread = std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let mut i = 0;
            while !s2.load(Ordering::Relaxed) {
                let mut out = std::io::stdout().lock();
                let _ = write!(out, "\r{} {msg} {}s", frames[i % frames.len()], t0.elapsed().as_secs());
                let _ = out.flush();
                drop(out);
                i += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let mut out = std::io::stdout().lock();
            let _ = write!(out, "\r\x1b[K");
            let _ = out.flush();
        });
        Spinner { stop, thread: Some(thread) }
    }
}

impl Drop for Spinner {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Res<Args> {
        let raw: Vec<String> = s.split_whitespace().map(String::from).collect();
        Args::parse(&raw, &["--frontend", "--backend", "--listener", "--probe"], &["-p", "--proxy", "-l", "--local"])
    }

    #[test]
    fn apply_needs_one_mode_and_its_own_options() {
        let ok = |s: &str| args(s).unwrap().endpoint("apply");
        assert_eq!(ok("-p --frontend 10.0.0.5:80 --backend 10.0.0.9:8080").unwrap(), ("10.0.0.5".into(), 80, Some("10.0.0.9:8080".into())));
        assert_eq!(ok("--local --listener [fd00::5]:22").unwrap(), ("fd00::5".into(), 22, None));
        assert!(ok("--frontend 10.0.0.5:80 --backend 10.0.0.9:80").unwrap_err().contains("needs a mode"));
        assert!(ok("-p -l --listener 10.0.0.5:22").unwrap_err().contains("can't be combined"));
        assert!(ok("-p --frontend 10.0.0.5:80").unwrap_err().contains("-p needs --backend"));
        assert!(ok("-p --frontend 10.0.0.5:80 --backend 10.0.0.9:80 --probe 1.2.3.4:5").unwrap_err().contains("--probe is for -l"));
        assert!(ok("-l --frontend 10.0.0.5:22").unwrap_err().contains("--frontend is for -p"));
        assert!(ok("-l").unwrap_err().contains("-l needs --listener"));
        assert!(ok("-l --listener host:22").unwrap_err().contains("must be address:port"));
    }
}
