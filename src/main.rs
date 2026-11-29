// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! `wanabee`: the command line. Continuous compensation (`wanabee-tune`) and the optional web GUI
//! (`wanabee-web`) are separate programs built from the same library.

use std::io::IsTerminal;
use std::process::ExitCode;
use wanabee::binding::{self, make_binding, Binding, Compensate, Protocol, Spec};
use wanabee::compensate::{one_way_delay, one_way_jitter, Baseline, Dir};
use wanabee::engine::{self, Engine};
use wanabee::fmt_g as g;
use wanabee::profile::{self, Direction, Loss, LossModel, Placement};
use wanabee::units::{fmt_rate, parse_ms_str, parse_pct_str};
use wanabee::cli::{default_iface, need_root, Args, Res, Spinner, USAGE};
use wanabee::{haproxy, probe, service, tc, validate, VERSION};

struct Style {
    reset: &'static str,
    bold: &'static str,
    dim: &'static str,
    red: &'static str,
    yel: &'static str,
    grn: &'static str,
}

fn style() -> Style {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        Style { reset: "\x1b[0m", bold: "\x1b[1m", dim: "\x1b[2m", red: "\x1b[31m", yel: "\x1b[33m", grn: "\x1b[32m" }
    } else {
        Style { reset: "", bold: "", dim: "", red: "", yel: "", grn: "" }
    }
}

fn main() -> ExitCode {
    service::default_sigpipe();
    wanabee::cli::add_sbin_to_path();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let s = style();
    let rest = raw.get(1..).unwrap_or(&[]);
    let result = match raw.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("wanabee {VERSION}\n{}", wanabee::about_text());
            Ok(())
        }
        Some("profiles") => Args::parse(rest, &[], &[]).and_then(|a| a.no_pos()).and_then(|_| cmd_profiles(&s)),
        Some("show") => Args::parse(rest, &[], &["--json"]).and_then(|a| cmd_show(&s, &a)),
        Some("validate") => return cmd_validate(&s, rest),
        Some("baseline") => {
            Args::parse(rest, &["--backend", "--samples"], &[]).and_then(|a| cmd_baseline(&s, &a))
        }
        Some("apply") => Args::parse(
            rest,
            &[
                "--frontend", "--backend", "--listener", "--probe", "--protocol", "--placement", "--compensate", "--client", "--samples",
                "--baseline-rtt", "--baseline-jitter", "--baseline-loss", "--baseline-up", "--baseline-down",
            ],
            &["--strict", "--dry-run", "-p", "--proxy", "-l", "--local"],
        )
        .and_then(|a| cmd_apply(&s, &a)),
        Some("render") => Args::parse(rest, &["--frontend", "--backend", "--listener", "--protocol", "--rtt", "--jitter", "--loss", "--compensate"], &["-p", "--proxy", "-l", "--local"])
            .and_then(|a| cmd_render(&s, &a)),
        Some("status") => Args::parse(rest, &[], &["--watch"]).and_then(|a| cmd_status(&s, &a)),
        Some("clear") => Args::parse(rest, &["--port"], &[]).and_then(|a| cmd_clear(&a)),
        Some("log") => Args::parse(rest, &["--port", "-n"], &[]).and_then(|a| cmd_log(&a)),
        Some("-h" | "--help" | "help") | None => {
            println!("{USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command '{other}'\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e == "help" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}error:{} {e}", s.red, s.reset);
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------- helpers

fn fmt_loss(l: &Loss) -> String {
    match l.model {
        LossModel::Random if l.pct != 0.0 => format!("{}%", g(l.pct)),
        LossModel::Gemodel if l.p != 0.0 => format!("GE p={}% r={}% (≈{:.2}%)", g(l.p), g(l.r), l.mean_pct()),
        _ => "none".into(),
    }
}

fn fmt_dir(d: &Direction) -> String {
    let mut bits = vec![format!("delay {}ms", g(d.delay_ms))];
    if d.jitter_ms != 0.0 {
        bits.push(format!("±{}ms σ", g(d.jitter_ms)));
    }
    if let Some(r) = d.rate_bps {
        bits.push(fmt_rate(r));
    }
    match d.loss.model {
        LossModel::Random if d.loss.pct != 0.0 => bits.push(format!("loss {}%", g(d.loss.pct))),
        LossModel::Gemodel if d.loss.p != 0.0 => bits.push(format!(
            "GE loss p={}% r={}% (≈{:.2}% avg)",
            g(d.loss.p),
            g(d.loss.r),
            d.loss.mean_pct()
        )),
        _ => {}
    }
    bits.join(", ")
}

fn print_binding(s: &Style, b: &Binding) {
    let (t, a, base) = (&b.target, &b.applied, &b.baseline);
    let mut hdr = format!("{}port {}{}  {}  on {}", s.bold, b.port, s.reset, t.name, b.iface);
    match &b.backend {
        Some(be) => hdr += &format!("  {}→ {be}", b.bind_ip.as_ref().map(|ip| format!("on {ip} ")).unwrap_or_default()),
        None => match &b.bind_ip {
            Some(ip) if ip.contains(':') => hdr += &format!("  no proxy, local listener [{ip}]:{}{}", b.port, b.protocol.suffix()),
            Some(ip) => hdr += &format!("  no proxy, local listener {ip}:{}{}", b.port, b.protocol.suffix()),
            None => hdr += &format!("  no proxy, local listener{}", b.protocol.suffix()),
        },
    }
    if let Some(al) = &b.allow {
        hdr += &format!("  (only {al})");
    }
    println!("{hdr}");
    let note = if b.applied_at.is_empty() { b.compensate.to_string() } else { b.compensation_note() };
    let rtt = if base.source != "none" {
        format!(" (RTT {:.2}ms, σ {:.2}ms)", base.rtt_ms, base.jitter_ms)
    } else {
        String::new()
    };
    println!("  compensate: {note}   baseline: {}{rtt}", base.source);
    for (leg, [median, spread]) in &b.legs {
        let how = b.leg_status.get(leg).map(|h| format!(" ({h})")).unwrap_or_default();
        // with no proxy, the "backend" leg is the path to the --probe host
        let name = match (leg.as_str(), &b.backend, &b.probe) {
            ("backend", None, Some(p)) => format!("path to {p}"),
            _ => format!("{leg} leg"),
        };
        println!("  {name}: {median:.2}ms, σ {spread:.2}ms{how}");
    }
    println!("  {:10}{:>12}{:>12}{:>12}", "", "target", "baseline", "applied");
    for dir in [Dir::Down, Dir::Up] {
        let (td, ad) = match dir {
            Dir::Down => (&t.down, &a.down),
            Dir::Up => (&t.up, &a.up),
        };
        let arrow = if dir == Dir::Down { "↓" } else { "↑" };
        let off = b.compensate == Compensate::Off;
        let bd = if off { 0.0 } else { one_way_delay(base, dir, t.placement) };
        let bj = if off { 0.0 } else { one_way_jitter(base, dir, t.placement) };
        println!("  delay {arrow}   {:>10.2}ms{bd:>10.2}ms{:>10.2}ms", td.delay_ms, ad.delay_ms);
        println!("  jitter {arrow}  {:>10.2}ms{bj:>10.2}ms{:>10.2}ms", td.jitter_ms, ad.jitter_ms);
    }
    let rate = |d: &Direction| d.rate_bps.map(fmt_rate).unwrap_or_else(|| "-".into());
    println!("  rate ↓/↑   {} / {}", rate(&t.down), rate(&t.up));
    println!("  loss ↓/↑   {} / {}", fmt_loss(&t.down.loss), fmt_loss(&t.up.loss));
    for w in &b.warnings {
        println!("  {}warning:{} {w}", s.yel, s.reset);
    }
}

fn ms(v: Option<&str>) -> Res<f64> {
    v.map(|x| parse_ms_str(x).map_err(|e| e.to_string())).unwrap_or(Ok(0.0))
}


const BEE: [&str; 13] = [
    "                 o             o",
    "                  \\           /",
    "                   \\   ___   /",
    "             .--.   \\ /   \\ /   .--.",
    "            /    `-. ( o o ) .-'    \\",
    "           |        `-\\___/-'        |",
    "            \\     .-' /███\\ `-.     /",
    "             `---'   |     |   `---'",
    "                     |█████|",
    "                     |     |",
    "                      \\███/",
    "                       \\ /",
    "                        V",
];

const WORDMARK: [&str; 5] = [
    r" __        __ _    _   _       _",
    r" \ \      / // \  | \ | | __ _| |__   ___  ___  ™",
    r"  \ \ /\ / // _ \ |  \| |/ _` | '_ \ / _ \/ _ \",
    r"   \ V  V // ___ \| |\  | (_| | |_) |  __/  __/",
    r"    \_/\_//_/   \_\_| \_|\__,_|_.__/ \___|\___|",
];

/// The banner shown after a successful apply, on a terminal only (scripts get plain output).
fn banner(s: &Style) {
    if !std::io::stdout().is_terminal() {
        return;
    }
    println!();
    for line in BEE {
        println!("{}{line}{}", s.yel, s.reset);
    }
    println!();
    for line in WORDMARK {
        let (wan, abee) = line.split_at(line.len().min(25));
        println!("{}{}{wan}{}{}{abee}{}", s.bold, s.yel, s.reset, s.bold, s.reset);
    }
    println!("{:31}{}network emulation{}", "", s.dim, s.reset);
    println!("{}{}{}", s.dim, wanabee::COPYRIGHT, s.reset);
    println!("{}{}{}", s.dim, wanabee::TRADEMARK, s.reset);
    println!("{}LinkedIn: {}{}", s.dim, wanabee::AUTHOR_URL, s.reset);
    println!("{}GitHub:   {}{}\n", s.dim, wanabee::REPO_URL, s.reset);
}

// ---------------------------------------------------------------- commands

fn cmd_profiles(s: &Style) -> Res {
    let all = profile::list_profiles();
    println!("{}profiles in {}{}", s.dim, profile::dir().display(), s.reset);
    if all.is_empty() {
        println!("none: put profile files (.yaml) there; install.sh adds the standard set");
    }
    for (name, p) in all {
        match p {
            Err(e) => println!("{}{name:22}{} invalid: {e}", s.red, s.reset),
            Ok(p) => {
                println!("{}{name:22}{} {}", s.bold, s.reset, p.description);
                println!("{:22} {}↓ {}{}", "", s.dim, fmt_dir(&p.down), s.reset);
                println!("{:22} {}↑ {}{}", "", s.dim, fmt_dir(&p.up), s.reset);
            }
        }
    }
    Ok(())
}

fn cmd_show(s: &Style, a: &Args) -> Res {
    let p = profile::get(a.one_pos("profile")?).map_err(|e| e.to_string())?;
    if a.has("--json") {
        println!("{}", serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?);
        return Ok(());
    }
    println!("{}{}{}  {}\n  source: {}\n  placement: {}", s.bold, p.name, s.reset, p.description, p.source, p.placement);
    println!("  ↓ down (proxy → client): {}", fmt_dir(&p.down));
    println!("  ↑ up   (client → proxy): {}", fmt_dir(&p.up));
    for w in profile::warnings(&p) {
        println!("  {}warning:{} {w}", s.yel, s.reset);
    }
    Ok(())
}

fn cmd_validate(s: &Style, raw: &[String]) -> ExitCode {
    if raw.is_empty() || raw[0].starts_with('-') {
        return validate_host(s, raw);
    }
    validate_files(s, raw)
}

fn validate_files(s: &Style, files: &[String]) -> ExitCode {
    let mut bad = 0;
    for path in files {
        match profile::load_file(std::path::Path::new(path)) {
            Ok(p) => {
                println!("{}ok{}    {path} ({})", s.grn, s.reset, p.name);
                for w in profile::warnings(&p) {
                    println!("      {}warning:{} {w}", s.yel, s.reset);
                }
            }
            Err(e) => {
                bad += 1;
                println!("{}error{} {path}: {e}", s.red, s.reset);
            }
        }
    }
    if bad > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn validate_host(s: &Style, raw: &[String]) -> ExitCode {
    let a = match Args::parse(raw, &["--iface"], &[]).and_then(|a| a.no_pos().map(|_| a)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{}error:{} {e}", s.red, s.reset);
            return ExitCode::FAILURE;
        }
    };
    let iface = a.get("--iface").map(String::from).unwrap_or_else(default_iface);
    let mut fails = 0;
    for c in validate::host(&iface) {
        let col = match c.level {
            validate::Level::Ok => s.grn,
            validate::Level::Warn => s.yel,
            validate::Level::Fail => s.red,
        };
        fails += (c.level == validate::Level::Fail) as u32;
        let detail = if c.detail.is_empty() { String::new() } else { format!("  {}{}{}", s.dim, c.detail, s.reset) };
        println!("{col}{:5}{} {}{detail}", c.level.as_str(), s.reset, c.name);
    }
    if fails > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn cmd_baseline(s: &Style, a: &Args) -> Res {
    a.no_pos()?;
    let (b, report) = probe::measure(a.get("--backend"), None, a.num("--samples", 50)?, &|m| println!("{m}"))?;
    if let Some(r) = report.legs.get("backend") {
        println!("backend  median {:.3}ms  jitter σ {:.3}ms  ({})", r.median_ms, r.jitter_ms, r.method);
    }
    println!(
        "{}path    RTT {:.3}ms  jitter σ {:.3}ms{}  observed loss {:.1}% (not compensated)",
        s.bold, b.rtt_ms, b.jitter_ms, s.reset, report.observed_loss_pct
    );
    Ok(())
}

/// What `apply` knows about compensation: the baseline and where it came from.
fn build_baseline(s: &Style, a: &Args, compensate: Compensate, backend_probe: Option<&str>) -> Res<Spec> {
    if compensate == Compensate::Off {
        return Ok(Spec { compensate, ..Default::default() });
    }
    let pct = |k: &str| a.get(k).map(|v| parse_pct_str(v).map_err(|e| e.to_string())).unwrap_or(Ok(0.0));
    if let Some(rtt) = a.get("--baseline-rtt") {
        if compensate == Compensate::Continuous {
            println!("{}manual baseline: it stays fixed, so compensation is 'once'{}", s.dim, s.reset);
        }
        let opt_ms = |k: &str| a.get(k).map(|v| parse_ms_str(v).map_err(|e| e.to_string())).transpose();
        let baseline = Baseline {
            rtt_ms: ms(Some(rtt))?,
            jitter_ms: ms(a.get("--baseline-jitter"))?,
            loss_pct: pct("--baseline-loss")?,
            up_ms: opt_ms("--baseline-up")?,
            down_ms: opt_ms("--baseline-down")?,
            source: "manual".into(),
        };
        return Ok(Spec { baseline: Some(baseline), compensate: Compensate::Once, ..Default::default() });
    }
    if backend_probe.is_none() {
        println!("{}nothing to measure (no backend): applying without compensation{}", s.yel, s.reset);
        return Ok(Spec { compensate: Compensate::Once, ..Default::default() });
    }
    let log = |m: &str| println!("{}{m}{}", s.dim, s.reset);
    let (mut b, report) = probe::measure(backend_probe, None, a.num("--samples", 50)?, &log)?;
    if a.get("--baseline-loss").is_some() {
        b.loss_pct = pct("--baseline-loss")?;
    }
    Ok(Spec {
        baseline: Some(b),
        compensate,
        client: None,
        probe: backend_probe.map(String::from),
        legs: report.legs(),
        leg_status: report.methods(),
        backend: None,
        bind_ip: None,
        allow: None,
        protocol: Protocol::Tcp,
    })
}

/// --protocol: tcp (default), udp or both; anything but tcp is local mode only (HAProxy proxies TCP).
fn protocol_arg(a: &Args, backend: &Option<String>) -> Res<Protocol> {
    let p = match a.get("--protocol") {
        None => Protocol::Tcp,
        Some(v) => Protocol::parse(v).ok_or(format!("--protocol must be tcp, udp or both, got '{v}'"))?,
    };
    if backend.is_some() && p != Protocol::Tcp {
        return Err(format!("--protocol {p} is for -l (local listener); HAProxy proxies TCP only"));
    }
    Ok(p)
}

fn cmd_apply(s: &Style, a: &Args) -> Res {
    let mut p = profile::get(a.one_pos("profile")?).map_err(|e| e.to_string())?;
    if let Some(pl) = a.get("--placement") {
        p.placement = Placement::parse(pl).map_err(|e| e.to_string())?;
    }
    let (fe_ip, port, backend) = a.endpoint("apply")?;
    let iface = engine::iface_of_ip(&fe_ip).ok_or(format!("{fe_ip} isn't an address of this host (see: ip -br addr)"))?;
    let bind_ip = Some(fe_ip);
    let protocol = protocol_arg(a, &backend)?;
    let allow = match a.get("--client") {
        None => None,
        Some(v) => Some(binding::parse_allow(v).ok_or(format!("--client must be an address or CIDR block (e.g. 10.1.0.0/16), got '{v}'"))?),
    };
    let compensate = match a.get("--compensate") {
        None => Compensate::Continuous,
        Some(c) => Compensate::parse(c).ok_or(format!("--compensate must be continuous, once or off, got '{c}'"))?,
    };
    if let Some(v) = a.get("--probe") {
        probe::split_host_port(v).ok_or(format!("--probe must be host:port, got '{v}'"))?;
    }
    if a.has("--dry-run") {
        let manual = a.get("--baseline-rtt");
        let baseline = match manual {
            Some(r) => Some(Baseline::rtt(ms(Some(r))?, ms(a.get("--baseline-jitter"))?, "manual")),
            None => None,
        };
        let comp = if manual.is_some() && compensate != Compensate::Off { Compensate::Once } else { compensate };
        let mut b = make_binding(p, port, &iface, Spec { backend, bind_ip, allow, protocol, baseline, compensate: comp, ..Default::default() });
        let engine = Engine::system();
        b.warnings.extend(engine.port_warnings(&b));
        let plan = engine.dry_run(&b).map_err(|e| e.to_string())?;
        print_binding(s, &b);
        if manual.is_none() && compensate != Compensate::Off {
            println!("  {}(dry run: baseline not measured; pass --baseline-rtt to preview compensation){}", s.dim, s.reset);
        }
        println!("\n{}# tc commands{}", s.bold, s.reset);
        for cmd in &plan.teardown {
            println!("{}{}  # errors ignored{}", s.dim, tc::shell_join(cmd), s.reset);
        }
        for cmd in &plan.build {
            println!("{}", tc::shell_join(cmd));
        }
        println!("\n{}# {}{}\n{}", s.bold, haproxy::OWN_CFG, s.reset, plan.haproxy);
        for pr in &plan.preflight {
            println!("{}would fail:{} {pr}", s.red, s.reset);
        }
        return Ok(());
    }
    need_root()?;
    if backend.is_some() {
        wanabee::validate::haproxy_support().map_err(|why| format!("{why}; -l (local listener) works without it"))?;
    }
    let probe_target = backend.clone().or_else(|| a.get("--probe").map(String::from));
    let mut spec = build_baseline(s, a, compensate, probe_target.as_deref())?;
    spec.backend = backend;
    spec.bind_ip = bind_ip;
    spec.allow = allow;
    spec.protocol = protocol;
    let mut b = make_binding(p, port, &iface, spec);
    b.warnings.extend(Engine::system().port_warnings(&b));
    if a.has("--strict") && !b.warnings.is_empty() {
        print_binding(s, &b);
        return Err("refusing to apply with warnings (--strict)".into());
    }
    let spin = Spinner::start(&format!("Applying {} on port {}...", b.target.name, b.port));
    let b = Engine::system().apply(b, &engine::actor()).map_err(|e| e.to_string());
    drop(spin);
    let b = b?;
    banner(s);
    println!("{}applied{}", s.grn, s.reset);
    print_binding(s, &b);
    Ok(())
}

fn cmd_render(s: &Style, a: &Args) -> Res {
    let p = profile::get(a.one_pos("profile")?).map_err(|e| e.to_string())?;
    let (fe_ip, port, backend) = a.endpoint("render")?;
    let iface = engine::iface_of_ip(&fe_ip).unwrap_or_else(|| "eth0".into());
    let iface = iface.as_str();
    let protocol = protocol_arg(a, &backend)?;
    let mut spec = Spec { backend, bind_ip: Some(fe_ip), protocol, ..Default::default() };
    spec.compensate = match a.get("--compensate") {
        None | Some("once") => Compensate::Once,
        Some("off") => Compensate::Off,
        Some(o) => return Err(format!("--compensate must be once or off here, got '{o}'")),
    };
    if let Some(rtt) = a.get("--rtt") {
        let loss = a.get("--loss").map(|v| parse_pct_str(v).map_err(|e| e.to_string())).unwrap_or(Ok(0.0))?;
        spec.baseline = Some(Baseline { loss_pct: loss, ..Baseline::rtt(ms(Some(rtt))?, ms(a.get("--jitter"))?, "manual") });
    }
    let b = make_binding(p, port, iface, spec);
    for w in &b.warnings {
        println!("{}# warning:{} {w}", s.yel, s.reset);
    }
    println!("# teardown");
    for c in tc::teardown(iface) {
        println!("{}", c.join(" "));
    }
    println!("# build");
    for c in tc::build(iface, &[&b]) {
        println!("{}", c.join(" "));
    }
    println!("# haproxy ({})", haproxy::OWN_CFG);
    print!("{}", haproxy::render(&[&b]));
    Ok(())
}

fn show_status(s: &Style) -> Res {
    let rows = Engine::system().status().map_err(|e| e.to_string())?;
    if rows.is_empty() {
        println!("no active bindings");
        return Ok(());
    }
    for r in rows {
        print_binding(s, &r.binding);
        for (c, arrow) in [(&r.down, "↓"), (&r.up, "↑")] {
            match c {
                Some(c) => println!("  counters {arrow}  {} pkts  dropped {}  backlog {}p", c.packets, c.dropped, c.backlog_pkts),
                None => println!("  counters {arrow}  {}qdisc missing: run `sudo wanabee clear` and re-apply{}", s.red, s.reset),
            }
        }
        println!();
    }
    Ok(())
}

fn cmd_status(s: &Style, a: &Args) -> Res {
    a.no_pos()?;
    if !a.has("--watch") {
        return show_status(s);
    }
    service::catch_termination();
    while !service::signalled() {
        print!("\x1b[2J\x1b[H");
        let now = wanabee::clock::format_unix(wanabee::clock::now_unix());
        println!("{}{} UTC  refreshing every 2s, Ctrl-C to stop{}\n", s.dim, &now[11..19], s.reset);
        show_status(s)?;
        for _ in 0..20 {
            if service::signalled() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    Ok(())
}

fn cmd_clear(a: &Args) -> Res {
    a.no_pos()?;
    need_root()?;
    let port = a.port("--port")?;
    let spin = Spinner::start(&match port {
        Some(p) => format!("Clearing port {p}..."),
        None => "Clearing all emulations...".to_string(),
    });
    let ports = Engine::system().clear(port, &engine::actor()).map_err(|e| e.to_string());
    drop(spin);
    let ports = ports?;
    if ports.is_empty() {
        println!("cleared nothing (no bindings)");
    } else {
        println!("cleared {}", ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", "));
    }
    Ok(())
}

fn cmd_log(a: &Args) -> Res {
    a.no_pos()?;
    let n = a.num("-n", 50)?;
    let port = a.port("--port")?;
    let text = match std::fs::read_to_string(engine::Paths::system().log_file()) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("no log yet");
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
    };
    let lines: Vec<&str> = text.lines().collect();
    for line in &lines[lines.len().saturating_sub(n)..] {
        let Ok(rec) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let rec_port = rec.get("port").and_then(|p| p.as_u64());
        if port.is_some_and(|p| rec_port != Some(p as u64)) {
            continue;
        }
        let f = |path: &[&str]| -> f64 {
            path.iter().try_fold(&rec, |v, k| v.get(k)).and_then(|v| v.as_f64()).unwrap_or(0.0)
        };
        let event = rec.get("event").and_then(|v| v.as_str()).unwrap_or("");
        let mut detail = rec.get("profile").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if event == "adjust" {
            detail += &format!(
                " RTT baseline {:.2}ms -> delay ↓{}ms ↑{}ms",
                f(&["baseline", "rtt_ms"]),
                g(f(&["delay_ms", "down"])),
                g(f(&["delay_ms", "up"]))
            );
        } else if event == "baseline" {
            detail = format!("RTT {:.2}ms σ {:.2}ms", f(&["baseline", "rtt_ms"]), f(&["baseline", "jitter_ms"]));
        }
        let port_txt = rec_port.map(|p| p.to_string()).unwrap_or_else(|| "None".into());
        println!(
            "{}  {:13} {:12} port={port_txt} {detail}",
            rec.get("ts").and_then(|v| v.as_str()).unwrap_or(""),
            event,
            rec.get("actor").and_then(|v| v.as_str()).unwrap_or("-")
        );
    }
    Ok(())
}
