//! `wanabee init` (one-time host setup) and `wanabee doctor` (environment checks).

use crate::engine::{Engine, EngineError, Host, Result, System, CONTROLLER_SERVICE};
use crate::haproxy;
use std::fs;
use std::path::Path;
use std::process::Command;

pub fn init(log: &dyn Fn(&str)) -> Result<()> {
    let engine = Engine::system();
    fs::create_dir_all("/etc/wanabee/profiles")?;
    fs::create_dir_all(&engine.paths.state_dir)?;
    if !Path::new(haproxy::OWN_CFG).exists() {
        fs::write(haproxy::OWN_CFG, haproxy::HEADER)?;
        log(&format!("created {}", haproxy::OWN_CFG));
    }
    fs::create_dir_all(haproxy::DROPIN_DIR)?;
    let want = haproxy::dropin_text();
    if fs::read_to_string(haproxy::DROPIN).unwrap_or_default() != want {
        fs::write(haproxy::DROPIN, &want)?;
        log(&format!("wrote {}", haproxy::DROPIN));
        let (rc, out) = cmd(&["systemctl", "daemon-reload"]);
        if rc != 0 {
            return Err(EngineError(format!("systemctl daemon-reload failed: {out}")));
        }
        let (rc, out) = cmd(&["systemctl", "restart", "haproxy"]);
        if rc != 0 {
            return Err(EngineError(format!(
                "HAProxy failed to restart with the drop-in; see: journalctl -u haproxy\n{out}"
            )));
        }
        log("restarted haproxy");
    }
    fs::write("/etc/modules-load.d/wanabee.conf", "sch_netem\nifb\n")?;
    if System.haproxy_loads(haproxy::OWN_CFG) {
        log("OK: HAProxy is loading WANabee's config");
        Ok(())
    } else {
        Err(EngineError(
            "HAProxy is running without WANabee's config. Check /etc/default/haproxy: if it sets CONFIG, add ' -f /etc/haproxy/wanabee.cfg' to it, then restart haproxy.".into(),
        ))
    }
}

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

pub fn doctor(iface: &str) -> Vec<Check> {
    let mut out = vec![];
    let mut add = |level: Level, name: &str, detail: &str| out.push(Check { level, name: name.into(), detail: detail.into() });
    let ok_if = |b: bool, otherwise: Level| if b { Level::Ok } else { otherwise };

    let root = crate::service::is_root();
    add(ok_if(root, Level::Warn), "running as root", if root { "" } else { "apply/clear/init need sudo" });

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
    let loads = System.haproxy_loads(haproxy::OWN_CFG);
    add(
        ok_if(loads, Level::Warn),
        "HAProxy loads WANabee's config",
        if loads { "" } else { "run: sudo wanabee init (needed for --backend bindings)" },
    );

    let pam_ok = Path::new("/etc/pam.d/wanabee").exists();
    add(ok_if(pam_ok, Level::Warn), "web GUI sign-in (PAM)", if pam_ok { "" } else { "/etc/pam.d/wanabee missing: re-run install.sh" });
    let (_, st) = cmd(&["systemctl", "is-active", "wanabee-web"]);
    add(ok_if(st == "active", Level::Warn), "web GUI service", if st.is_empty() { "unknown" } else { &st });
    let (_, st) = cmd(&["systemctl", "is-active", CONTROLLER_SERVICE]);
    let detail = if st == "active" {
        st.clone()
    } else {
        format!("{}: continuous compensation won't adjust", if st.is_empty() { "unknown" } else { &st })
    };
    add(ok_if(st == "active", Level::Warn), "controller service", &detail);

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
    }
}
