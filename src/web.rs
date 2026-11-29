// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! The web GUI: one page plus a small JSON API, over HTTPS.
//!
//! Each connection gets its own thread, and its TLS handshake happens there, so a client
//! that connects and stalls can't hold up anyone else. One request per connection.

use crate::auth::{self, Sessions};
use crate::binding::{make_binding, Binding, Compensate, Spec};
use crate::compensate::{one_way_delay, one_way_jitter, Baseline, Dir};
use crate::engine::{Counters, Engine, Host, Paths, System};
use crate::profile::{self, Direction, Placement, Profile};
use crate::units::{parse_ms, parse_pct};
use crate::{probe, service, tc, validate, VERSION};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TLS_DIR: &str = "/etc/wanabee/tls";
pub const COOKIE: &str = "wanabee_session";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_HEADER: usize = 16 * 1024;
/// A whole request must arrive within this, however slowly it trickles in (slow-client DoS).
const REQUEST_DEADLINE: Duration = Duration::from_secs(20);
const MAX_BODY: usize = 65536;
const MAX_CONNECTIONS: usize = 256;
const NOTICE: &str = include_str!("../NOTICE");
const INDEX_HTML: &str = include_str!("../static/index.html");

/// What every request handler shares.
/// Sign-in is always a Linux account with sudo rights, checked through PAM: the conditions log
/// names the person behind every change.
pub struct Ctx {
    pub sessions: Sessions,
    pub default_iface: String,
    pub port: u16,
    pub tls: bool,
    pub paths: Paths,
    /// one measurement/apply at a time from the GUI
    pub busy: Mutex<()>,
    /// PAM check and sudo check, replaceable for tests
    pub check: fn(&str, &str) -> bool,
    pub sudoer: fn(&str) -> bool,
}

impl Ctx {
    pub fn new(default_iface: String, port: u16, tls: bool, paths: Paths) -> Self {
        Ctx {
            sessions: Sessions::default(),
            default_iface,
            port,
            tls,
            paths,
            busy: Mutex::new(()),
            check: |u, p| auth::pam_check(u, p, auth::PAM_SERVICE),
            sudoer: auth::is_sudoer,
        }
    }

    fn engine(&self) -> Engine<System> {
        Engine::new(System, self.paths.clone())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub ip: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .flat_map(|(_, v)| v.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.trim_matches('"').to_string())
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub code: u16,
    pub body: Vec<u8>,
    pub ctype: &'static str,
    pub headers: Vec<(String, String)>,
}

impl Response {
    fn json(code: u16, v: Value) -> Self {
        Response { code, body: v.to_string().into_bytes(), ctype: "application/json", headers: vec![] }
    }
    fn error(code: u16, msg: impl std::fmt::Display) -> Self {
        Self::json(code, json!({"error": msg.to_string()}))
    }
    fn with(mut self, k: &str, v: String) -> Self {
        self.headers.push((k.into(), v));
        self
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        301 => "Moved Permanently",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        _ => "",
    }
}


// ---------------------------------------------------------------- pages for people
// Anything outside /api/ is for a browser: errors there get a small page in WANabee's look,
// not JSON. The API keeps its JSON errors for the GUI's own code.

const BEE_LIGHT: &str = r##"<svg width="72" height="79" viewBox="0 -6 64 70" aria-hidden="true">
    <path d="M27.5 -0.5 Q32 -3.5 36.5 -0.5 M23.5 -3.5 Q32 -9 40.5 -3.5" fill="none" stroke="#F5A524" stroke-width="2.6" stroke-linecap="round"></path>
    <ellipse cx="19" cy="30" rx="11" ry="7.5" fill="#E3E9F2" stroke="#0B1F3A" stroke-width="3.4" transform="rotate(-25 19 30)"></ellipse>
    <ellipse cx="45" cy="30" rx="11" ry="7.5" fill="#E3E9F2" stroke="#0B1F3A" stroke-width="3.4" transform="rotate(25 45 30)"></ellipse>
    <ellipse cx="32" cy="39" rx="13" ry="16" fill="#F5A524" stroke="#0B1F3A" stroke-width="3.4"></ellipse>
    <path d="M20 35 H44 M19.6 43 H44.4" stroke="#0B1F3A" stroke-width="4.4"></path>
    <path d="M32 55 V60" stroke="#0B1F3A" stroke-width="3.4" stroke-linecap="round"></path>
    <circle cx="32" cy="18" r="6.5" fill="#0B1F3A"></circle>
    <path d="M29 13 L25.5 7 M35 13 L38.5 7" stroke="#0B1F3A" stroke-width="2.8" stroke-linecap="round"></path>
    <circle cx="25" cy="6" r="3" fill="#F5A524" stroke="#0B1F3A" stroke-width="2"></circle>
    <circle cx="39" cy="6" r="3" fill="#F5A524" stroke="#0B1F3A" stroke-width="2"></circle>
  </svg>"##;

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A page with the WANabee mark, a heading, a sentence or two and a way back.
fn page(code: u16, heading: &str, text: &str, link: (&str, &str)) -> Response {
    let body = format!(
        r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{code} · {heading} · WANabee</title>
<style>
body {{ margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center; background: #EEF1F5; color: #1B2430;
  font: 15px/1.5 Inter, "Segoe UI", system-ui, -apple-system, sans-serif; }}
main {{ max-width: 460px; padding: 40px 32px; text-align: center; }}
.mark {{ display: flex; align-items: center; justify-content: center; gap: 14px; margin-bottom: 28px; }}
.word {{ font: 700 40px/1 "Space Grotesk", Inter, "Segoe UI", system-ui, sans-serif; letter-spacing: -0.04em; color: #0B1F3A; }}
.word span {{ color: #66768F; }}
.code {{ font-size: 13px; font-weight: 700; letter-spacing: 0.2em; color: #5B6675; text-transform: uppercase; }}
h1 {{ margin: 6px 0 10px; font-size: 24px; color: #0B1F3A; }}
p {{ margin: 0 0 24px; color: #3A4A63; }}
code {{ font: 13px ui-monospace, Menlo, Consolas, monospace; background: #fff; padding: 2px 6px; border-radius: 4px; overflow-wrap: anywhere; }}
a.btn {{ display: inline-block; min-height: 44px; line-height: 44px; padding: 0 22px; border-radius: 8px; background: #0B1F3A; color: #fff;
  font-weight: 600; text-decoration: none; }}
a.btn:focus-visible {{ outline: 3px solid #5B8CFF; outline-offset: 2px; }}
</style></head>
<body><main>
<div class="mark" role="img" aria-label="WANabee">{BEE_LIGHT}<span class="word">WAN<span>abee</span></span></div>
<div class="code">Error {code}</div>
<h1>{heading}</h1>
<p>{text}</p>
<a class="btn" href="{href}">{label}</a>
</main></body></html>
"##,
        href = html_escape(link.0),
        label = html_escape(link.1),
    );
    Response { code, body: body.into_bytes(), ctype: "text/html; charset=utf-8", headers: vec![] }
}

/// The page for an error a browser got outside the API.
fn error_page(code: u16, path: &str) -> Response {
    let home = ("/", "Go to WANabee");
    let shown = if path.is_empty() { String::new() } else { format!(" <code>{}</code>", html_escape(&path.chars().take(120).collect::<String>())) };
    match code {
        404 => page(404, "Page not found", &format!("There's nothing at{shown}. The WANabee GUI is at the top of this site."), home),
        501 => page(501, "Not supported", "This server only answers the requests the WANabee GUI makes.", home),
        413 => page(413, "Request too large", "The request was larger than this server accepts.", home),
        400 => page(400, "Bad request", "The browser sent a request this server couldn't read. Try again from the start page.", home),
        _ => page(code, "Something went wrong", "The server couldn't complete that request. Try again; if it keeps happening, check <code>journalctl -u wanabee-web</code>.", home),
    }
}

/// A plain-HTTP request to the HTTPS port: send the browser to the same address over HTTPS.
fn https_redirect(req: &Request, port: u16) -> Response {
    let host = req.header("host").map(|h| h.to_string()).unwrap_or_default();
    let host = if host.is_empty() || host.contains(['/', '\\', ' ', '@']) { "localhost".to_string() } else { host };
    let host = if host.contains(':') && !host.ends_with(']') { host } else { format!("{host}:{port}") };
    let path = req.path.split(['?', '#']).next().filter(|p| p.starts_with('/') && !p.starts_with("//")).unwrap_or("/");
    let url = format!("https://{host}{path}");
    let mut r = page(301, "Use HTTPS", "The WANabee GUI is only served over HTTPS.", (&url, "Continue over HTTPS"));
    r.headers.push(("Location".into(), url));
    r
}

// ---------------------------------------------------------------- JSON shapes

fn dir_json(d: &Direction) -> Value {
    let l = &d.loss;
    json!({"delay_ms": d.delay_ms, "jitter_ms": d.jitter_ms, "rate_bps": d.rate_bps,
           "loss": {"model": l.model, "pct": l.pct, "p": l.p, "r": l.r, "mean_pct": l.mean_pct()},
           "distribution": d.distribution})
}

fn profile_json(p: &Profile) -> Value {
    json!({"name": p.name, "description": p.description, "placement": p.placement, "source": p.source,
           "down": dir_json(&p.down), "up": dir_json(&p.up), "warnings": profile::warnings(p)})
}

fn counters_json(c: &Option<Counters>) -> Value {
    match c {
        None => Value::Null,
        Some(c) => json!({"bytes": c.bytes, "packets": c.packets, "dropped": c.dropped,
                          "overlimits": c.overlimits, "backlog_pkts": c.backlog_pkts}),
    }
}

fn binding_json(b: &Binding, counters: Option<(&Option<Counters>, &Option<Counters>)>) -> Value {
    let none = Baseline::default();
    let base = if b.compensate == Compensate::Off { &none } else { &b.baseline };
    let oneway = |d: Dir| {
        json!({"delay_ms": one_way_delay(base, d, b.target.placement), "jitter_ms": one_way_jitter(base, d, b.target.placement)})
    };
    let mut out = json!({
        "port": b.port, "iface": b.iface, "backend": b.backend, "probe": b.probe, "bind_ip": b.bind_ip, "allow": b.allow, "protocol": b.protocol, "compensate": b.compensate,
        // the profile file was changed (or removed) after this link was applied
        "profile_changed": profile::get_named(&b.target.name).map(|p| Profile { source: b.target.source.clone(), ..p } != b.target).unwrap_or(true),
        "applied_at": b.applied_at, "warnings": b.warnings,
        "compensation_note": if b.applied_at.is_empty() { b.compensate.to_string() } else { b.compensation_note() },
        "legs": b.legs, "leg_status": b.leg_status, "baseline": b.baseline,
        "target": profile_json(&b.target), "applied": profile_json(&b.applied), "target_profile": b.target,
        "baseline_oneway": {"down": oneway(Dir::Down), "up": oneway(Dir::Up)},
    });
    if let Some((down, up)) = counters {
        out["counters"] = json!({"down": counters_json(down), "up": counters_json(up)});
    }
    out
}

/// Client connections established to the port right now (`ss`); None if it can't be read.
fn connected_clients(port: u16) -> Option<usize> {
    let out = std::process::Command::new("ss").args(["-Htn", "state", "established", &format!("( sport = :{port} )")]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).count())
}

/// One word for how a link is doing, with the reasons: ok (running as applied), warn (running,
/// but something needs a look) or bad (not emulating as shown).
fn health(b: &Binding, qdiscs: bool, haproxy_ok: bool, profile_changed: bool) -> Value {
    let (mut bad, mut warn) = (vec![], vec![]);
    if !qdiscs {
        bad.push("netem qdisc missing: run wanabee clear and apply again".to_string());
    }
    if b.backend.is_some() && !haproxy_ok {
        bad.push("HAProxy isn't running with WANabee's frontends".to_string());
    }
    if b.compensation_note().contains("NOT RUNNING") {
        warn.push("wanabee-tune isn't running: settings are held as last applied".to_string());
    }
    for (leg, st) in &b.leg_status {
        if st == "held" {
            warn.push(format!("{leg} leg not measured lately: holding its last value"));
        }
    }
    if profile_changed {
        warn.push("profile file changed since apply".to_string());
    }
    warn.extend(b.warnings.iter().cloned());
    let level = if !bad.is_empty() { "bad" } else if !warn.is_empty() { "warn" } else { "ok" };
    bad.extend(warn);
    json!({"level": level, "reasons": bad})
}

fn report_json(r: &probe::Report) -> Value {
    let mut out = json!({"observed_loss_pct": r.observed_loss_pct});
    if let Some(b) = r.legs.get("backend") {
        out["backend"] = json!({"median_ms": b.median_ms, "jitter_ms": b.jitter_ms, "samples": b.samples, "failed": b.failed});
    }
    if let Some(c) = r.legs.get("client") {
        out["client"] = json!({"method": c.method, "median_ms": c.median_ms, "jitter_ms": c.jitter_ms, "samples": c.samples, "lost": c.failed});
    } else if r.client_unanswered {
        out["client"] = json!({"method": "no reply"});
    }
    out
}

// ---------------------------------------------------------------- request handling

fn user(ctx: &Ctx, req: &Request) -> Option<String> {
    ctx.sessions.user(req.cookie(COOKIE).as_deref())
}

fn set_cookie(ctx: &Ctx, value: &str, max_age: u64) -> String {
    let secure = if ctx.tls { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}")
}

/// A request field as text: strings as they are, numbers as written.
fn text(body: &Value, key: &str) -> Option<String> {
    match body.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn port_field(body: &Value, key: &str) -> Result<Option<u16>, String> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string(),
            };
            s.parse::<u16>().ok().filter(|p| *p > 0).map(Some).ok_or(format!("{key} must be a port number, 1-65535"))
        }
    }
}

fn samples(body: &Value) -> usize {
    text(body, "samples").and_then(|s| s.parse().ok()).filter(|n: &usize| *n > 0 && *n <= 1000).unwrap_or(50)
}

pub fn handle(ctx: &Ctx, req: &Request) -> Response {
    let path = req.path.split(['?', '#']).next().unwrap_or("");
    match req.method.as_str() {
        "GET" => get(ctx, req, path),
        "POST" => post(ctx, req, path),
        _ => Response::error(501, "unsupported method"),
    }
}

fn get(ctx: &Ctx, req: &Request, path: &str) -> Response {
    if path == "/" || path == "/index.html" {
        return Response { code: 200, body: INDEX_HTML.as_bytes().to_vec(), ctype: "text/html; charset=utf-8", headers: vec![] };
    }
    if path == "/api/me" {
        return Response::json(200, json!({"user": user(ctx, req), "version": VERSION}));
    }
    if !path.starts_with("/api/") {
        return Response::error(404, "not found");
    }
    let Some(who) = user(ctx, req) else { return Response::error(401, "sign in required") };
    match path {
        "/api/profiles" => {
            let list: Vec<Value> = profile::list_profiles().values().filter_map(|p| p.as_ref().ok()).map(profile_json).collect();
            Response::json(200, Value::Array(list))
        }
        "/api/status" => match ctx.engine().status() {
            Ok(rows) => {
                let haproxy_ok = System.haproxy_loads(&ctx.paths.own_cfg.display().to_string());
                let bindings: Vec<Value> = rows
                    .iter()
                    .map(|r| {
                        let mut j = binding_json(&r.binding, Some((&r.down, &r.up)));
                        // UDP has no connections to count
                        j["clients"] = if r.binding.protocol == crate::binding::Protocol::Udp {
                            Value::Null
                        } else {
                            json!(connected_clients(r.binding.port))
                        };
                        j["health"] = health(&r.binding, r.down.is_some() && r.up.is_some(), haproxy_ok, j["profile_changed"] == true);
                        j
                    })
                    .collect();
                Response::json(
                    200,
                    json!({"version": VERSION, "hostname": hostname(), "default_iface": ctx.default_iface, "user": who, "bindings": bindings}),
                )
            }
            Err(e) => Response::error(500, e),
        },
        "/api/interfaces" => {
            let list: Vec<Value> = crate::engine::iface_addresses()
                .into_iter()
                .filter(|(n, _)| n != "lo" && !n.starts_with("ifb"))
                .map(|(n, a)| json!({"name": n, "addrs": a}))
                .collect();
            // whether proxy mode is possible here: the GUI offers only "No proxy" when it isn't
            let haproxy = match crate::validate::haproxy_support() {
                Ok(v) => json!({"ok": true, "version": v}),
                Err(why) => json!({"ok": false, "reason": why}),
            };
            Response::json(200, json!({"default": ctx.default_iface, "interfaces": list, "haproxy": haproxy}))
        }
        "/api/help" => Response::json(200, json!({"usage": crate::cli::USAGE, "version": VERSION, "copyright": crate::COPYRIGHT, "trademark": crate::TRADEMARK, "author_url": crate::AUTHOR_URL, "repo_url": crate::REPO_URL, "notice": NOTICE})),
        // `wanabee validate <file>` for every file in the profiles folder, the broken ones included
        "/api/profiles/check" => {
            let list: Vec<Value> = profile::list_profiles()
                .into_iter()
                .map(|(key, r)| match r {
                    Ok(p) => json!({"name": p.name, "path": p.source, "ok": true, "warnings": profile::warnings(&p)}),
                    Err(e) => json!({"name": key, "path": crate::profile::dir().join(&key).display().to_string(), "ok": false, "error": e.0}),
                })
                .collect();
            Response::json(200, Value::Array(list))
        }
        "/api/validate" => {
            let checks: Vec<Value> = validate::host(&ctx.default_iface)
                .into_iter()
                .map(|c| json!({"level": c.level.as_str(), "check": c.name, "detail": c.detail}))
                .collect();
            Response::json(200, Value::Array(checks))
        }
        _ => Response::error(404, "not found"),
    }
}

fn post(ctx: &Ctx, req: &Request, path: &str) -> Response {
    // Browsers only send this custom header from our own page (cross-site requests
    // with it would need a CORS preflight, which this server never grants).
    if req.header("X-Wanabee") != Some("1") {
        return Response::error(403, "missing request header");
    }
    let body: Value = if req.body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&req.body) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => return Response::error(400, "expected a JSON object"),
            Err(e) => return Response::error(400, format!("bad JSON: {e}")),
        }
    };
    let engine = ctx.engine();
    if path == "/api/login" {
        let name = text(&body, "user").unwrap_or_default().trim().to_string();
        let password = text(&body, "password").unwrap_or_default();
        return match auth::login_with(&name, &password, &req.ip, &ctx.sessions, &ctx.check, &ctx.sudoer) {
            Err(e) => {
                let shown: String = name.chars().take(32).collect();
                let _ = engine.log_event("login-failed", json!({"actor": shown, "ip": req.ip}));
                Response::error(401, e)
            }
            Ok(sid) => {
                let _ = engine.log_event("login", json!({"actor": name, "ip": req.ip}));
                Response::json(200, json!({"user": name})).with("Set-Cookie", set_cookie(ctx, &sid, auth::SESSION_HOURS * 3600))
            }
        };
    }
    if path == "/api/logout" {
        ctx.sessions.end(req.cookie(COOKIE).as_deref());
        return Response::json(200, json!({})).with("Set-Cookie", set_cookie(ctx, "", 0));
    }
    let Some(who) = user(ctx, req) else { return Response::error(401, "sign in required") };
    let actor = format!("{who}@web");
    let result = match path {
        "/api/clear" => port_field(&body, "port").and_then(|port| {
            let _busy = ctx.busy.lock().unwrap_or_else(|e| e.into_inner());
            let ports = ctx.engine().clear(port, &actor).map_err(|e| e.0)?;
            Ok(Response::json(200, json!({"cleared": ports})))
        }),
        "/api/baseline" => {
            if let Some(b) = text(&body, "backend") {
                if probe::split_host_port(&b).is_none() {
                    return Response::error(400, format!("backend must be host:port, got '{b}'"));
                }
            }
            let _busy = ctx.busy.lock().unwrap_or_else(|e| e.into_inner());
            probe::measure(text(&body, "backend").as_deref(), None, samples(&body), &|_| {})
                .map(|(b, report)| Response::json(200, json!({"baseline": b, "report": report_json(&report)})))
        }
        "/api/apply" | "/api/dryrun" => apply(ctx, &body, path == "/api/dryrun", &actor),
        "/api/log" => log_records(ctx, &body),
        "/api/profile/load" => profile_load(&body),
        "/api/profile/check" => profile_check(&body),
        "/api/profile/save" => profile_save(ctx, &body, &actor),
        "/api/profile/delete" => profile_delete(ctx, &body, &actor),
        _ => return Response::error(404, "not found"),
    };
    result.unwrap_or_else(|e| Response::error(400, e))
}

/// A profile file for the editors: its text as written, and its values (the Advanced view's fields).
fn profile_load(body: &Value) -> Result<Response, String> {
    let name = text(body, "name").ok_or("name is required")?;
    let p = profile::get_named(&name).map_err(|e| e.0)?;
    let yaml = std::fs::read_to_string(&p.source).unwrap_or_else(|_| profile::to_yaml(&p));
    Ok(Response::json(200, json!({"name": p.name, "path": p.source, "yaml": yaml, "profile": p, "summary": profile_json(&p)})))
}

fn profile_delete(ctx: &Ctx, body: &Value, actor: &str) -> Result<Response, String> {
    let name = text(body, "name").ok_or("name is required")?;
    let _busy = ctx.busy.lock().unwrap_or_else(|e| e.into_inner());
    let path = profile::delete(&name).map_err(|e| e.0)?;
    let _ = ctx.engine().log_event("profile-delete", json!({"actor": actor, "profile": name, "path": path.display().to_string()}));
    Ok(Response::json(200, json!({"deleted": name, "path": path.display().to_string()})))
}

fn profile_save(ctx: &Ctx, body: &Value, actor: &str) -> Result<Response, String> {
    let name = text(body, "name").ok_or("name is required")?;
    let yaml = body.get("yaml").and_then(Value::as_str).ok_or("yaml is required")?;
    let replace = body.get("replace").and_then(Value::as_bool).unwrap_or(false);
    let _busy = ctx.busy.lock().unwrap_or_else(|e| e.into_inner());
    let path = profile::save(&name, yaml, replace).map_err(|e| e.0)?;
    let _ = ctx.engine().log_event("profile-save", json!({"actor": actor, "profile": name, "path": path.display().to_string()}));
    Ok(Response::json(200, json!({"saved": name, "path": path.display().to_string()})))
}

/// Check a profile without saving it: from YAML text (Basic's editor) or from field values
/// (Advanced). Returns it both ways, so either editor can show the other's form.
fn profile_check(body: &Value) -> Result<Response, String> {
    let p = match (body.get("yaml").and_then(Value::as_str), body.get("profile")) {
        (Some(y), _) => profile::from_yaml(y, "profile").map_err(|e| e.0)?,
        (None, Some(v)) => {
            let p: Profile = serde_json::from_value(v.clone()).map_err(|e| format!("bad profile fields: {e}"))?;
            // through the reader, so ranges and units are checked exactly as for a file
            profile::from_yaml(&profile::to_yaml(&p), "profile").map_err(|e| e.0)?
        }
        _ => return Err("send yaml or profile".into()),
    };
    let yaml = match body.get("yaml").and_then(Value::as_str) {
        Some(y) => y.to_string(),
        None => profile::to_yaml(&p),
    };
    Ok(Response::json(200, json!({"yaml": yaml, "profile": p, "summary": profile_json(&p)})))
}

/// The profile for apply/dry run: a saved profile by name, or (dry run only) unsaved YAML from the
/// Advanced editor. Apply always runs a saved file, so the command line can repeat it exactly.
fn request_profile(body: &Value, dry: bool) -> Result<Profile, String> {
    match (text(body, "profile"), body.get("profile_yaml").and_then(Value::as_str)) {
        (_, Some(y)) if dry => profile::from_yaml(y, "unsaved profile").map_err(|e| e.0),
        (_, Some(_)) => Err("save the profile before applying it".into()),
        (Some(name), None) => profile::get_named(&name).map_err(|e| e.0),
        (None, None) => Err("choose a profile".into()),
    }
}

fn apply(ctx: &Ctx, body: &Value, dry: bool, actor: &str) -> Result<Response, String> {
    let mut p = request_profile(body, dry)?;
    if let Some(pl) = text(body, "placement") {
        p.placement = Placement::parse(&pl).map_err(|e| e.0)?;
    }
    let port = port_field(body, "port")?.ok_or("port is required")?;
    if port == ctx.port {
        return Err(format!("port {port} is the WANabee GUI's own port"));
    }
    if text(body, "backend").is_some() && !dry {
        crate::validate::haproxy_support().map_err(|why| format!("{why}; use No proxy (impair a local listener) instead"))?;
    }
    // the frontend is a specific address of this host; the interface is the one that has it
    let bind_ip = text(body, "bind_ip").ok_or("choose the frontend address")?;
    bind_ip.parse::<std::net::IpAddr>().map_err(|_| format!("frontend address '{bind_ip}' isn't an IP address"))?;
    let iface = match crate::engine::iface_of_ip(&bind_ip) {
        Some(i) => i,
        None if dry => ctx.default_iface.clone(), // the dry run lists it under "would fail"
        None => return Err(format!("{bind_ip} isn't an address of this host")),
    };
    let backend = text(body, "backend");
    let protocol = match text(body, "protocol") {
        None => crate::binding::Protocol::Tcp,
        Some(v) => crate::binding::Protocol::parse(&v).ok_or("protocol must be tcp, udp or both")?,
    };
    if backend.is_some() && protocol != crate::binding::Protocol::Tcp {
        return Err(format!("protocol {protocol} needs No proxy (impair a local listener): HAProxy proxies TCP only"));
    }
    for (k, v) in [("backend", &backend), ("probe", &text(body, "probe"))] {
        if let Some(v) = v {
            probe::split_host_port(v).ok_or(format!("{k} must be host:port, got '{v}'"))?;
        }
    }
    let compensate = match text(body, "compensate") {
        None => Compensate::Continuous,
        Some(c) => Compensate::parse(&c).ok_or("compensate must be continuous, once or off")?,
    };
    let _busy = ctx.busy.lock().unwrap_or_else(|e| e.into_inner());
    let mut spec = Spec { compensate, ..Default::default() };
    if compensate == Compensate::Off {
    } else if let Some(rtt) = text(body, "baseline_rtt") {
        // a manual baseline stays fixed
        let v = |k: &str| body.get(k).filter(|x| !x.is_null() && x.as_str() != Some(""));
        spec.compensate = Compensate::Once;
        spec.baseline = Some(Baseline {
            rtt_ms: parse_ms(Some(&yaml_like(&Value::String(rtt)))).map_err(|e| e.0)?,
            jitter_ms: parse_ms(v("baseline_jitter").map(yaml_like).as_ref()).map_err(|e| e.0)?,
            loss_pct: parse_pct(v("baseline_loss").map(yaml_like).as_ref()).map_err(|e| e.0)?,
            up_ms: v("baseline_up").map(|x| parse_ms(Some(&yaml_like(x)))).transpose().map_err(|e| e.0)?,
            down_ms: v("baseline_down").map(|x| parse_ms(Some(&yaml_like(x)))).transpose().map_err(|e| e.0)?,
            source: "manual".into(),
        });
    } else if backend.is_none() && text(body, "probe").is_none() {
        // nothing to measure: applied without compensation, as the CLI does
        spec.compensate = Compensate::Once;
    } else if !dry {
        // the baseline is the path WANabee controls, frontend to backend (D-26)
        let target = backend.clone().or_else(|| text(body, "probe"));
        let (mut baseline, report) = probe::measure(target.as_deref(), None, samples(body), &|_| {})?;
        if let Some(l) = body.get("baseline_loss").filter(|x| !x.is_null() && x.as_str() != Some("")) {
            baseline.loss_pct = parse_pct(Some(&yaml_like(l))).map_err(|e| e.0)?;
        }
        spec.baseline = Some(baseline);
        spec.probe = target;
        spec.legs = report.legs();
        spec.leg_status = report.methods();
    }
    spec.backend = backend;
    spec.bind_ip = Some(bind_ip);
    spec.protocol = protocol;
    spec.allow = match text(body, "client") {
        None => None,
        Some(v) => Some(crate::binding::parse_allow(&v).ok_or(format!("clients must be an address or CIDR block, got '{v}'"))?),
    };
    let mut b = make_binding(p, port, &iface, spec);
    let engine = ctx.engine();
    b.warnings.extend(engine.port_warnings(&b));
    if dry {
        let plan = engine.dry_run(&b).map_err(|e| e.0)?;
        let commands: Vec<String> = plan.build.iter().map(|c| tc::shell_join(c)).collect();
        return Ok(Response::json(
            200,
            json!({"binding": binding_json(&b, None), "commands": commands, "haproxy": plan.haproxy, "preflight": plan.preflight}),
        ));
    }
    if body.get("strict").is_some_and(|s| s.as_bool() == Some(true)) && !b.warnings.is_empty() {
        return Ok(Response::json(400, json!({"error": "refusing to apply with warnings (strict)", "warnings": b.warnings})));
    }
    let mut engine = engine;
    let b = engine.apply(b, actor).map_err(|e| e.0)?;
    Ok(Response::json(200, json!({"binding": binding_json(&b, None)})))
}

/// `wanabee log`: the last `n` records of the conditions log (optionally for one port), newest last.
fn log_records(ctx: &Ctx, body: &Value) -> Result<Response, String> {
    let port = port_field(body, "port")?;
    let n = text(body, "n").and_then(|s| s.parse::<usize>().ok()).filter(|n| *n > 0 && *n <= 5000).unwrap_or(200);
    let text = match std::fs::read_to_string(ctx.paths.log_file()) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    let mut recs: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|r| port.is_none_or(|p| r.get("port").and_then(Value::as_u64) == Some(p as u64)))
        .collect();
    let recs = recs.split_off(recs.len().saturating_sub(n));
    Ok(Response::json(200, json!({"path": ctx.paths.log_file().display().to_string(), "records": recs})))
}

/// A JSON value as the profile reader's value type, so units parse the same way.
fn yaml_like(v: &Value) -> crate::yaml::Value {
    use crate::yaml::Value as Y;
    match v {
        Value::Null => Y::Null,
        Value::Bool(b) => Y::Bool(*b),
        Value::Number(n) => Y::Num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => Y::Str(s.clone()),
        other => Y::Str(other.to_string()),
    }
}

// ---------------------------------------------------------------- HTTP

/// Read one request: request line, headers, and a Content-Length body.
/// Reads from `inner` until `until`, then fails: per-read timeouts alone let a client hold a
/// connection by sending a byte at a time.
struct Deadline<'a, R> {
    inner: &'a mut R,
    until: Instant,
}

impl<R: Read> Read for Deadline<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.until {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request took too long"));
        }
        self.inner.read(buf)
    }
}

pub fn read_request(stream: &mut impl Read, ip: &str) -> io::Result<Result<Request, Response>> {
    let mut limited = Deadline { inner: stream, until: Instant::now() + REQUEST_DEADLINE };
    let mut reader = BufReader::new(&mut limited);
    let mut head = Vec::new();
    loop {
        let mut line = Vec::new();
        let n = reader.by_ref().take((MAX_HEADER + 1 - head.len().min(MAX_HEADER)) as u64).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HEADER {
            return Ok(Err(Response::error(413, "request header too large")));
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (Some(method), Some(target)) = (first.next(), first.next()) else {
        return Ok(Err(Response::error(400, "bad request line")));
    };
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    let mut req = Request { method: method.into(), path: target.into(), headers, body: vec![], ip: ip.into() };
    let len: usize = match req.header("Content-Length").map(str::parse) {
        None => 0,
        Some(Ok(n)) => n,
        Some(Err(_)) => return Ok(Err(Response::error(400, "bad Content-Length"))),
    };
    if len > MAX_BODY {
        return Ok(Err(Response::error(400, "request too large")));
    }
    req.body = vec![0; len];
    reader.read_exact(&mut req.body)?;
    Ok(Ok(req))
}

/// Content Security Policy: only this server's own page, script and API; no frames, plugins,
/// other origins or form posts elsewhere. (The page's script and styles are inline.)
const CSP: &str = "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'\r\n";

pub fn write_response(stream: &mut impl Write, ctx: &Ctx, r: &Response) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.0 {} {}\r\nServer: WANabee/{VERSION}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n{CSP}Connection: close\r\n",
        r.code,
        reason(r.code),
        r.ctype,
        r.body.len()
    );
    if ctx.tls {
        head += "Strict-Transport-Security: max-age=31536000\r\n";
    }
    for (k, v) in &r.headers {
        head += &format!("{k}: {v}\r\n");
    }
    head += "\r\n";
    stream.write_all(head.as_bytes())?;
    stream.write_all(&r.body)?;
    stream.flush()
}

fn exchange(ctx: &Ctx, stream: &mut (impl Read + Write), ip: &str) -> io::Result<()> {
    let response = match read_request(stream, ip)? {
        Ok(req) => {
            // a panic in a handler must not take the connection thread's response with it
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(ctx, &req)))
                .unwrap_or_else(|_| Response::error(500, "internal error"));
            let path = req.path.split(['?', '#']).next().unwrap_or("");
            if r.code >= 400 && !path.starts_with("/api/") { error_page(r.code, path) } else { r }
        }
        Err(r) => error_page(r.code, ""), // unreadable: most likely not the GUI's own code
    };
    write_response(stream, ctx, &response)
}

fn connection(ctx: &Ctx, tls: Option<&Arc<rustls::ServerConfig>>, mut tcp: TcpStream) {
    let ip = tcp.peer_addr().map(|a| a.ip().to_canonical().to_string()).unwrap_or_default();
    let _ = tcp.set_nodelay(true);
    match tls {
        None => {
            let _ = tcp.set_read_timeout(Some(IDLE_TIMEOUT));
            let _ = tcp.set_write_timeout(Some(IDLE_TIMEOUT));
            let _ = exchange(ctx, &mut tcp, &ip);
        }
        Some(cfg) => {
            let _ = tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
            let _ = tcp.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
            // a browser asking for http:// on the HTTPS port: answer in plain text with a redirect
            let mut first = [0u8; 1];
            if tcp.peek(&mut first).is_ok_and(|n| n == 1) && first[0].is_ascii_uppercase() {
                let _ = tcp.set_read_timeout(Some(IDLE_TIMEOUT));
                if let Ok(Ok(req)) = read_request(&mut tcp, &ip) {
                    let _ = write_response(&mut tcp, ctx, &https_redirect(&req, ctx.port));
                }
                return;
            }
            let Ok(mut conn) = rustls::ServerConnection::new(cfg.clone()) else { return };
            while conn.is_handshaking() {
                if conn.complete_io(&mut tcp).is_err() {
                    return; // not a usable TLS client
                }
            }
            let _ = tcp.set_read_timeout(Some(IDLE_TIMEOUT));
            let _ = tcp.set_write_timeout(Some(IDLE_TIMEOUT));
            let mut s = rustls::StreamOwned::new(conn, tcp);
            if exchange(ctx, &mut s, &ip).is_ok() {
                s.conn.send_close_notify();
                let _ = s.conn.complete_io(&mut s.sock);
            }
        }
    }
}

// ---------------------------------------------------------------- TLS

fn host_addresses() -> Vec<String> {
    std::process::Command::new("hostname")
        .arg("-I")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().filter(|a| !a.starts_with("fe80")).map(String::from).collect())
        .unwrap_or_default()
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|h| h.trim().to_string()).unwrap_or_else(|_| "localhost".into())
}

pub fn ensure_self_signed(log: &dyn Fn(&str)) -> Result<(String, String), String> {
    let (cert, key) = (format!("{TLS_DIR}/cert.pem"), format!("{TLS_DIR}/key.pem"));
    if std::path::Path::new(&cert).exists() && std::path::Path::new(&key).exists() {
        return Ok((cert, key));
    }
    std::fs::create_dir_all(TLS_DIR).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(TLS_DIR, std::fs::Permissions::from_mode(0o700));
    }
    let host = hostname();
    let mut san = vec![format!("DNS:{host}"), "DNS:localhost".into(), "IP:127.0.0.1".into()];
    san.extend(host_addresses().into_iter().map(|a| format!("IP:{a}")));
    let san = san.join(",");
    let out = std::process::Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "825", "-subj", &format!("/CN={host}")])
        .args(["-addext", &format!("subjectAltName={san}"), "-keyout", &key, "-out", &cert])
        .output()
        .map_err(|e| format!("couldn't run openssl: {e}\nInstall openssl, or pass --cert and --key."))?;
    if !out.status.success() {
        return Err(format!(
            "couldn't create a certificate with openssl: {}\nInstall openssl, or pass --cert and --key.",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600));
    }
    log(&format!("Created a self-signed certificate in {TLS_DIR} (valid for {san})"));
    Ok((cert, key))
}

pub fn tls_config(cert: &str, key: &str) -> Result<Arc<rustls::ServerConfig>, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert)
        .and_then(|it| it.collect())
        .map_err(|e| format!("{cert}: {e}"))?;
    if certs.is_empty() {
        return Err(format!("{cert}: no certificate found"));
    }
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("{key}: {e}"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("certificate and key don't work together: {e}"))?;
    Ok(Arc::new(cfg))
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
}

// ---------------------------------------------------------------- server

pub struct Options {
    pub listen: String,
    pub tls: bool,
    pub cert: Option<String>,
    pub key: Option<String>,
    pub default_iface: String,
}

pub fn serve(o: Options) -> Result<(), String> {
    let (host, port) = o.listen.rsplit_once(':').ok_or("--listen must be address:port")?;
    let host = if host.is_empty() { "0.0.0.0" } else { host };
    let port: u16 = port.parse().map_err(|_| "--listen port must be a number")?;
    if !o.tls && !is_loopback(host) {
        return Err("refusing to accept passwords over plain HTTP on the network; drop --no-tls, or listen on 127.0.0.1".into());
    }
    let pam_file = format!("/etc/pam.d/{}", auth::PAM_SERVICE);
    if !std::path::Path::new(&pam_file).exists() {
        return Err(format!("{pam_file} is missing; re-run install.sh"));
    }
    let (tls, cert_path) = if o.tls {
        let (cert, key) = match (o.cert, o.key) {
            (Some(c), Some(k)) => (c, k),
            (None, None) => ensure_self_signed(&|m| println!("{m}"))?,
            _ => return Err("--cert and --key go together".into()),
        };
        (Some(tls_config(&cert, &key)?), cert)
    } else {
        (None, String::new())
    };
    let bind = format!("{}:{port}", if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.into() });
    let listener = TcpListener::bind(&bind).map_err(|e| format!("can't listen on {bind}: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let ctx = Arc::new(Ctx::new(o.default_iface, port, o.tls, Paths::system()));

    let scheme = if o.tls { "https" } else { "http" };
    let shown = if host == "0.0.0.0" || host == "::" { host_addresses().into_iter().take(1).collect() } else { vec![host.to_string()] };
    println!("WANabee {VERSION} GUI listening on {host}:{port}");
    for h in if shown.is_empty() { vec!["<this-host>".to_string()] } else { shown } {
        println!("Open: {scheme}://{h}:{port}/");
    }
    println!("Sign in with a Linux account on this host that has sudo rights.");
    if o.tls && cert_path.starts_with(TLS_DIR) {
        println!("The certificate is self-signed: your browser will warn once; accept it to continue.");
    }
    println!("Bindings stay active when the GUI stops.");

    service::catch_termination();
    service::notify("READY=1");
    let active = Arc::new(AtomicUsize::new(0));
    while !service::signalled() {
        match listener.accept() {
            Ok((tcp, _)) => {
                if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS || tcp.set_nonblocking(false).is_err() {
                    continue; // dropped: the client retries
                }
                let (ctx, tls, active) = (ctx.clone(), tls.clone(), active.clone());
                active.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    connection(&ctx, tls.as_ref(), tcp);
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    service::notify("STOPPING=1");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::tests::engine;

    fn ctx() -> Ctx {
        let mut c = Ctx::new("lo".into(), 8080, false, engine().paths);
        c.check = |u, p| u == "alice" && p == "pw";
        c.sudoer = |u| u == "alice";
        c
    }

    /// The headers of a signed-in user's POST: the session cookie and the CSRF header.
    fn signed_in(c: &Ctx) -> Vec<(String, String)> {
        let sid = auth::login_with("alice", "pw", "10.0.0.9", &c.sessions, &c.check, &c.sudoer).unwrap();
        vec![("Cookie".into(), format!("{COOKIE}={sid}")), ("X-Wanabee".into(), "1".into())]
    }

    fn req(method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: body.as_bytes().to_vec(),
            ip: "10.0.0.9".into(),
        }
    }

    fn body(r: &Response) -> Value {
        serde_json::from_slice(&r.body).unwrap()
    }

    #[test]
    fn page_me_and_auth_gates() {
        let c = ctx();
        let h = signed_in(&c);
        let cookie = [(h[0].0.as_str(), h[0].1.as_str())];
        let r = handle(&c, &req("GET", "/", &[], ""));
        assert_eq!((r.code, r.ctype), (200, "text/html; charset=utf-8"));
        assert_eq!(body(&handle(&c, &req("GET", "/api/me", &[], "")))["user"], Value::Null);
        assert_eq!(handle(&c, &req("GET", "/api/profiles", &[], "")).code, 401);
        assert_eq!(handle(&c, &req("GET", "/api/profiles", &[("Cookie", "wanabee_session=wrong")], "")).code, 401);
        // there is no token access any more: the old header gets nowhere
        assert_eq!(handle(&c, &req("GET", "/api/profiles", &[("X-Wanabee-Token", "anything")], "")).code, 401);
        let r = handle(&c, &req("GET", "/api/profiles?x=1", &cookie, ""));
        assert_eq!(r.code, 200);
        assert_eq!(body(&r).as_array().unwrap().len(), 30);
        assert_eq!(handle(&c, &req("GET", "/nope", &[], "")).code, 404);
        assert_eq!(handle(&c, &req("DELETE", "/", &[], "")).code, 501);
        // POSTs need the custom header (CSRF)
        assert_eq!(handle(&c, &req("POST", "/api/clear", &cookie, "{}")).code, 403);
    }

    #[test]
    fn pam_login_cookie_and_logout() {
        let c = ctx();
        let h = [("X-Wanabee", "1")];
        let bad = handle(&c, &req("POST", "/api/login", &h, r#"{"user": "alice", "password": "nope"}"#));
        assert_eq!(bad.code, 401);
        let ok = handle(&c, &req("POST", "/api/login", &h, r#"{"user": "alice", "password": "pw"}"#));
        assert_eq!(ok.code, 200);
        let cookie = &ok.headers[0].1;
        assert!(cookie.contains("HttpOnly; SameSite=Strict; Max-Age=28800") && !cookie.contains("Secure"));
        let sid = cookie.split(';').next().unwrap().to_string();
        let me = handle(&c, &req("GET", "/api/me", &[("Cookie", &format!("other=1; {sid}"))], ""));
        assert_eq!(body(&me)["user"], "alice");
        let st = handle(&c, &req("GET", "/api/status", &[("Cookie", &sid)], ""));
        assert_eq!((st.code, body(&st)["bindings"].as_array().unwrap().len()), (200, 0));
        handle(&c, &req("POST", "/api/logout", &[("X-Wanabee", "1"), ("Cookie", &sid)], ""));
        assert_eq!(handle(&c, &req("GET", "/api/status", &[("Cookie", &sid)], "")).code, 401);
        let log = std::fs::read_to_string(c.paths.log_file()).unwrap();
        assert!(log.contains("\"event\":\"login-failed\"") && log.contains("\"event\":\"login\""));
    }

    #[test]
    fn dry_run_and_validation() {
        let c = ctx();
        let hv = signed_in(&c);
        let h: Vec<(&str, &str)> = hv.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let r = handle(
            &c,
            &req("POST", "/api/dryrun", &h, r#"{"profile": "transatlantic-mpls", "port": "8443", "backend": "10.0.0.20:443", "baseline_rtt": "2", "bind_ip": "127.0.0.1"}"#),
        );
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        let v = body(&r);
        assert_eq!(v["binding"]["applied"]["down"]["delay_ms"], 39.0);
        assert_eq!(v["binding"]["compensate"], "once");
        assert_eq!(v["binding"]["baseline_oneway"]["down"]["delay_ms"], 1.0);
        assert!(v["commands"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains("src_port 8443")));
        assert!(v["haproxy"].as_str().unwrap().contains("bind 127.0.0.1:8443"));
        // a UDP local listener: udp filters, no HAProxy frontend
        let r = handle(&c, &req("POST", "/api/dryrun", &h, r#"{"profile": "3g", "port": "5004", "protocol": "udp", "compensate": "off", "bind_ip": "127.0.0.1"}"#));
        assert_eq!(r.code, 200, "{}", String::from_utf8_lossy(&r.body));
        let v = body(&r);
        assert_eq!(v["binding"]["protocol"], "udp");
        assert!(v["commands"].as_array().unwrap().iter().any(|c| c.as_str().unwrap().contains("ip_proto udp src_port 5004")));
        assert!(!v["haproxy"].as_str().unwrap().contains("frontend"));
        for (b, why) in [
            (r#"{"profile": "3g", "port": 8080}"#, "GUI's own port"),
            (r#"{"profile": "3g"}"#, "port is required"),
            (r#"{"profile": "nope", "port": 1}"#, "unknown profile"),
            (r#"{"profile": "3g", "port": 1, "compensate": "always", "bind_ip": "127.0.0.1"}"#, "compensate must be"),
            (r#"{"profile": "3g", "port": 1, "placement": "middle", "bind_ip": "127.0.0.1"}"#, "placement"),
            (r#"{"profile": "3g", "port": 1, "backend": "nohost", "bind_ip": "127.0.0.1"}"#, "host:port"),
            (r#"{"profile": "3g", "port": 1, "protocol": "sctp", "bind_ip": "127.0.0.1"}"#, "tcp, udp or both"),
            (r#"{"profile": "3g", "port": 1, "protocol": "udp", "backend": "10.0.0.20:443", "bind_ip": "127.0.0.1"}"#, "HAProxy proxies TCP only"),
            ("not json", "bad JSON"),
        ] {
            let r = handle(&c, &req("POST", "/api/dryrun", &h, b));
            assert_eq!(r.code, 400, "{b}");
            assert!(body(&r)["error"].as_str().unwrap().contains(why), "{b}: {}", body(&r));
        }
    }

    #[test]
    fn http_parsing() {
        let raw = b"POST /api/login HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 13\r\n\r\n{\"user\":\"g\"}\nEXTRA";
        let r = read_request(&mut &raw[..], "1.2.3.4").unwrap().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.body.len()), ("POST", "/api/login", 13));
        assert_eq!(r.header("content-type"), Some("application/json"));
        let big = format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert_eq!(read_request(&mut big.as_bytes(), "").unwrap().unwrap_err().code, 400);
        let huge = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEADER));
        assert_eq!(read_request(&mut huge.as_bytes(), "").unwrap().unwrap_err().code, 413);
        assert!(read_request(&mut &b"GET / HTTP/1.1\r\n"[..], "").is_err());
        let mut out = Vec::new();
        write_response(&mut out, &ctx(), &Response::json(200, json!({}))).unwrap();
        assert!(String::from_utf8(out).unwrap().starts_with("HTTP/1.0 200 OK\r\nServer: WANabee/"));
    }

    // test_controller.py::test_stalled_client_does_not_block_https
    #[test]
    fn stalled_client_does_not_block_https() {
        let dir = std::env::temp_dir().join(format!("wanabee-tls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cert, key) = (dir.join("c.pem"), dir.join("k.pem"));
        let made = std::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=t", "-keyout"])
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .output();
        if !made.is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: needs openssl");
            return;
        }
        let cfg = tls_config(cert.to_str().unwrap(), key.to_str().unwrap()).unwrap();
        let mut c = ctx();
        c.tls = true;
        let c = Arc::new(c);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        {
            let (c, cfg) = (c.clone(), cfg.clone());
            std::thread::spawn(move || {
                for tcp in listener.incoming().flatten() {
                    let (c, cfg) = (c.clone(), cfg.clone());
                    std::thread::spawn(move || connection(&c, Some(&cfg), tcp));
                }
            });
        }
        let stalled = TcpStream::connect(("127.0.0.1", port)).unwrap(); // never starts TLS
        std::thread::sleep(Duration::from_millis(100));
        let out = std::process::Command::new("openssl")
            .args(["s_client", "-quiet", "-connect", &format!("127.0.0.1:{port}")])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .and_then(|mut child| {
                child.stdin.take().unwrap().write_all(b"GET /api/me HTTP/1.0\r\n\r\n")?;
                child.wait_with_output()
            })
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.starts_with("HTTP/1.0 200 OK"), "{text}");
        assert!(text.contains("Strict-Transport-Security") && text.contains("\"version\""));
        drop(stalled);
    }

    #[test]
    fn help_log_and_profile_checks_match_the_cli() {
        let c = ctx();
        let tv = signed_in(&c);
        let t: Vec<(&str, &str)> = tv.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let h = body(&handle(&c, &req("GET", "/api/help", &t, "")));
        assert!(h["usage"].as_str().unwrap().starts_with("usage: wanabee"));
        assert_eq!((h["author_url"].as_str(), h["repo_url"].as_str()), (Some(crate::AUTHOR_URL), Some(crate::REPO_URL)));
        assert_eq!(h["trademark"].as_str(), Some(crate::TRADEMARK));
        let checks = body(&handle(&c, &req("GET", "/api/profiles/check", &t, "")));
        assert_eq!(checks.as_array().unwrap().len(), 30);
        assert!(checks.as_array().unwrap().iter().all(|x| x["ok"] == true));
        // the conditions log: newest last, filtered by port, limited to n
        let lines = [r#"{"event":"apply","port":80}"#, r#"{"event":"apply","port":443}"#, r#"{"event":"adjust","port":80}"#, "not json"];
        std::fs::create_dir_all(c.paths.log_file().parent().unwrap()).unwrap();
        std::fs::write(c.paths.log_file(), lines.join("\n")).unwrap();
        let all = body(&handle(&c, &req("POST", "/api/log", &t, "{}")));
        assert_eq!(all["records"].as_array().unwrap().len(), 3);
        let p80 = body(&handle(&c, &req("POST", "/api/log", &t, r#"{"port": 80, "n": 1}"#)));
        assert_eq!(p80["records"], json!([{"event": "adjust", "port": 80}]));
        assert_eq!(handle(&c, &req("POST", "/api/baseline", &t, r#"{"backend": "nohost"}"#)).code, 400);
    }


    #[test]
    fn browsers_get_pages_and_the_api_keeps_json() {
        let c = ctx();
        struct Duplex(std::io::Cursor<Vec<u8>>, Vec<u8>);
        impl Read for Duplex {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                self.0.read(b)
            }
        }
        impl Write for Duplex {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.1.write(b)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut d = Duplex(std::io::Cursor::new(b"GET /nothing-here?x=<b> HTTP/1.1\r\n\r\n".to_vec()), vec![]);
        exchange(&c, &mut d, "1.2.3.4").unwrap();
        let text = String::from_utf8_lossy(&d.1).into_owned();
        assert!(text.starts_with("HTTP/1.0 404 Not Found") && text.contains("text/html") && text.contains("Page not found"), "{text}");
        assert!(text.contains("<code>/nothing-here</code>") && !text.contains("<b>"));
        assert!(text.contains("Content-Security-Policy: default-src 'none'") && text.contains("frame-ancestors 'none'"));
        let api = handle(&c, &req("GET", "/api/nope", &[], ""));
        assert_eq!((api.code, api.ctype), (401, "application/json"));
        let r = error_page(501, "/");
        assert!(String::from_utf8_lossy(&r.body).contains("Not supported"));
    }

    #[test]
    fn plain_http_on_the_https_port_is_sent_to_https() {
        let r = https_redirect(&req("GET", "/index.html?a=1", &[("Host", "192.0.2.10:8080")], ""), 8080);
        assert_eq!(r.code, 301);
        assert_eq!(r.headers[0], ("Location".into(), "https://192.0.2.10:8080/index.html".into()));
        let r = https_redirect(&req("GET", "//evil.example/x", &[("Host", "a b")], ""), 8443);
        assert_eq!(r.headers[0].1, "https://localhost:8443/");
    }

    #[test]
    fn the_gui_takes_profile_names_never_paths() {
        let c = ctx();
        let hv = signed_in(&c);
        let h: Vec<(&str, &str)> = hv.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        for name in ["/etc/passwd", "../../etc/passwd", "profiles/3g.yaml"] {
            let r = handle(&c, &req("POST", "/api/profile/load", &h, &json!({"name": name}).to_string()));
            assert_eq!(r.code, 400, "{name}");
            assert!(body(&r)["error"].as_str().unwrap().contains("isn't a profile name"), "{name}");
        }
        assert_eq!(handle(&c, &req("POST", "/api/profile/load", &h, r#"{"name": "3g"}"#)).code, 200);
        // a backend that would add HAProxy configuration is refused before anything runs
        let r = handle(&c, &req("POST", "/api/dryrun", &h, &json!({"profile": "3g", "port": 1, "bind_ip": "127.0.0.1", "backend": "x\n  stats enable:80"}).to_string()));
        assert_eq!(r.code, 400);
    }


    #[test]
    fn a_request_must_arrive_within_the_deadline() {
        struct Trickle;
        impl Read for Trickle {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                b[0] = b'a'; // one byte at a time, never a full line
                Ok(1)
            }
        }
        let mut d = Deadline { inner: &mut Trickle, until: Instant::now() };
        assert_eq!(d.read(&mut [0u8; 4]).unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

}
