// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! `wanabee validate`: checks this host is ready, and that a reboot would return it to its default state.

use crate::engine::{Engine, Host, System, TUNE_SERVICE};
use std::fs;
use std::path::Path;
use std::process::Command;

/// (exit code, stdout + stderr trimmed); 127 if the program isn't there.
fn cmd(args: &[&str]) -> (i32, String) {
    match Command::new(args[0]).args(&args[1..]).output() {
        Ok(o) => {
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            (o.status.code().unwrap_or(1), text.trim().to_string())
        }
        Err(_) => (127, "not found".into()),
    }
}

fn which(tool: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
        .unwrap_or(false)
}

/// (cloud name, DMI description). Cloud paths are noisier.
pub fn cloud_vendor() -> (Option<&'static str>, String) {
    let read = |f: &str| fs::read_to_string(format!("/sys/class/dmi/id/{f}")).map(|s| s.trim().to_string());
    let (Ok(vendor), Ok(product)) = (read("sys_vendor"), read("product_name")) else {
        return (None, "unknown".into());
    };
    let v = format!("{vendor} {product}");
    for (key, name) in [
        ("Amazon", "AWS"),
        ("Google", "Google Cloud"),
        ("Microsoft Corporation Virtual Machine", "Azure or Hyper-V"),
        ("DigitalOcean", "DigitalOcean"),
        ("OpenStack", "OpenStack"),
    ] {
        if v.contains(key) {
            return (Some(name), v);
        }
    }
    (None, v)
}

fn cpu_steal_pct(interval: f64) -> f64 {
    let read = || -> (u64, u64) {
        let line = fs::read_to_string("/proc/stat").unwrap_or_default();
        let vals: Vec<u64> = line.lines().next().unwrap_or("").split_whitespace().skip(1).filter_map(|v| v.parse().ok()).collect();
        (vals.get(7).copied().unwrap_or(0), vals.iter().sum())
    };
    let (s1, t1) = read();
    std::thread::sleep(std::time::Duration::from_secs_f64(interval));
    let (s2, t2) = read();
    100.0 * s2.saturating_sub(s1) as f64 / (t2.saturating_sub(t1)).max(1) as f64
}

/// "HAProxy version 2.8.5-1 ..." -> (2, 8)
/// Can this host run proxy mode? `Err` says why not: HAProxy missing, or older than 2.4.
pub fn haproxy_support() -> Result<String, String> {
    match std::process::Command::new("haproxy").arg("-v").output() {
        Err(_) => Err("HAProxy isn't installed (Debian/Ubuntu: sudo apt install haproxy)".into()),
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
            haproxy_supported(&text)
        }
    }
}

/// `haproxy -v` output → the version if it's 2.4 or later, or why it can't be used.
pub fn haproxy_supported(text: &str) -> Result<String, String> {
    match haproxy_version(text) {
        Some((ma, mi)) if (ma, mi) >= (2, 4) => Ok(format!("{ma}.{mi}")),
        Some((ma, mi)) => Err(format!("HAProxy {ma}.{mi} is too old: proxy mode needs 2.4 or later")),
        None => Err("HAProxy's version couldn't be read (haproxy -v)".into()),
    }
}

pub fn haproxy_version(text: &str) -> Option<(u32, u32)> {
    let i = text.find("version ")? + 8;
    let mut parts = text[i..].split(|c: char| !c.is_ascii_digit());
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        }
    }
}

pub struct Check {
    pub level: Level,
    pub name: String,
    pub detail: String,
}

pub fn host(iface: &str) -> Vec<Check> {
    let mut out = vec![];
    let mut add = |level: Level, name: &str, detail: &str| out.push(Check { level, name: name.into(), detail: detail.into() });
    let ok_if = |b: bool, otherwise: Level| if b { Level::Ok } else { otherwise };

    let root = crate::service::is_root();
    add(ok_if(root, Level::Warn), "running as root", if root { "" } else { "apply and clear need sudo" });

    let profiles = crate::profile::list_profiles();
    let bad: Vec<&String> = profiles.iter().filter(|(_, p)| p.is_err()).map(|(k, _)| k).collect();
    let good = profiles.len() - bad.len();
    let dir = crate::profile::dir().display().to_string();
    let (level, detail) = if good == 0 {
        (Level::Fail, format!("none in {dir}"))
    } else if !bad.is_empty() {
        (Level::Warn, format!("{good} in {dir}; invalid: {} (wanabee validate <file>)", bad.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")))
    } else {
        (Level::Ok, format!("{good} in {dir}"))
    };
    add(level, "profiles", &detail);

    for tool in ["tc", "ip", "ethtool", "haproxy", "ping", "ss"] {
        add(ok_if(which(tool), Level::Fail), &format!("{tool} installed"), "");
    }

    for module in ["sch_netem", "sch_htb", "ifb", "cls_flower", "act_mirred"] {
        let (rc, _) = cmd(&["modinfo", "-n", module]);
        let loaded = Path::new("/sys/module").join(module).is_dir();
        let detail = if loaded {
            "loaded"
        } else if rc == 0 {
            "available"
        } else {
            "missing: install the kernel's extra modules package"
        };
        add(ok_if(rc == 0 || loaded, Level::Fail), &format!("kernel module {module}"), detail);
    }

    let (_, ver) = cmd(&["haproxy", "-v"]);
    if let Some((major, minor)) = haproxy_version(&ver) {
        add(ok_if((major, minor) >= (2, 4), Level::Fail), "HAProxy version", &format!("{major}.{minor} (need 2.4+)"));
    }
    // D-28: nothing WANabee runs is enabled at boot, so a reboot leaves the host in its default state
    for svc in ["haproxy", TUNE_SERVICE, "wanabee-web"] {
        let (_, en) = cmd(&["systemctl", "is-enabled", svc]);
        let (_, act) = cmd(&["systemctl", "is-active", svc]);
        let act = if act.is_empty() { "unknown".to_string() } else { act };
        let (level, detail) = match en.as_str() {
            "enabled" => (Level::Warn, format!("{act}, enabled at boot: a reboot won't leave it off (sudo systemctl disable {svc})")),
            "" => (Level::Warn, "not installed".into()),
            _ if svc == TUNE_SERVICE => (Level::Ok, format!("{act}; apply starts it when a binding is continuous, clear stops it")),
            _ if svc == "wanabee-web" => (Level::Ok, format!("{act}; optional GUI: sudo systemctl start wanabee-web (until reboot)")),
            _ => (Level::Ok, format!("{act}; apply starts it when a binding has --backend")),
        };
        add(level, &format!("{svc} service"), &detail);
    }
    if cmd(&["systemctl", "is-active", "wanabee-web"]).1 == "active" && !Path::new("/etc/pam.d/wanabee").exists() {
        add(Level::Warn, "wanabee-web sign-in", "/etc/pam.d/wanabee is missing: re-run install.sh");
    }
    let old: Vec<&str> = [
        "/etc/systemd/system/haproxy.service.d/wanabee.conf",
        "/etc/haproxy/wanabee.cfg",
        "/etc/modules-load.d/wanabee.conf",
        "/etc/systemd/system/wanabee-controller.service",
    ]
    .into_iter()
    .filter(|p| Path::new(p).exists())
    .collect();
    if !old.is_empty() {
        add(Level::Warn, "left by an older version", &format!("{} (survive reboots; install.sh removes them)", old.join(", ")));
    }

    if System.iface_exists(iface) {
        add(Level::Ok, &format!("interface {iface}"), "");
        let offs = Engine::system().offload_state(iface);
        let on: Vec<&str> = offs.iter().filter(|(_, v)| v.on).map(|(k, _)| k.as_str()).collect();
        let fixed: Vec<&str> = offs.iter().filter(|(_, v)| v.on && v.fixed).map(|(k, _)| k.as_str()).collect();
        if !fixed.is_empty() {
            add(
                Level::Warn,
                "NIC offloads",
                &format!("can't disable {} (fixed by driver); rates and loss may be less exact", fixed.join(", ")),
            );
        } else {
            let on = if on.is_empty() { "none".to_string() } else { on.join(", ") };
            add(Level::Ok, "NIC offloads", &format!("currently on: {on}; apply turns them off"));
        }
    } else {
        let (_, links) = cmd(&["ip", "-br", "link"]);
        let names: Vec<&str> =
            links.lines().filter(|l| !l.is_empty() && !l.starts_with("lo")).filter_map(|l| l.split_whitespace().next()).collect();
        add(Level::Fail, &format!("interface {iface}"), &format!("not found; available: {}", names.join(", ")));
    }

    let (cloud, desc) = cloud_vendor();
    match cloud {
        Some(c) => add(Level::Warn, "platform", &format!("{c} detected: expect a noisier baseline; re-measure before each run")),
        None => add(Level::Ok, "platform", &desc),
    }

    let steal = cpu_steal_pct(1.0);
    add(ok_if(steal <= 2.0, Level::Warn), "CPU steal", &format!("{steal:.1}% (high steal distorts netem timing)"));

    let (_, k) = cmd(&["uname", "-r"]);
    add(Level::Ok, "kernel", &format!("{k} (jitter ordering must be verified per kernel)"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haproxy_versions() {
        assert_eq!(haproxy_version("HAProxy version 2.8.5-1ubuntu3 2024/04/01 - https://haproxy.org/"), Some((2, 8)));
        assert_eq!(haproxy_version("HA-Proxy version 1.8.19 2019/02/11"), Some((1, 8)));
        assert_eq!(haproxy_version("not found"), None);
        assert_eq!(haproxy_supported("HAProxy version 3.0.11-1 2025/06/03"), Ok("3.0".into()));
        assert!(haproxy_supported("HA-Proxy version 1.8.19 2019/02/11").unwrap_err().contains("too old"));
        assert!(haproxy_supported("").is_err());
    }
}
