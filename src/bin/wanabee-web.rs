// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! `wanabee-web`: the optional web GUI (design doc §9.1). A convenience over the same engine as
//! the `wanabee` command; nothing else depends on it. Runs as the `wanabee-web` service when enabled.

use std::process::ExitCode;
use wanabee::cli::{default_iface, need_root, Args, Res};
use wanabee::web;
use wanabee::{service, VERSION};

const USAGE: &str = "usage: wanabee-web [options]

  --listen ADDR:PORT     where to listen (default 0.0.0.0:8080)
  --cert PEM --key PEM   your own certificate (default: self-signed in /etc/wanabee/tls)
  --no-tls               plain HTTP (only when listening on loopback, e.g. behind an SSH tunnel)
  --iface IF             default interface for new links
  --version

Sign-in is with a Linux account on this host that has sudo rights.";

/// Token sign-in was removed in 0.5.0: say so, rather than "unknown option", to anyone whose
/// web.conf still has it.
const TOKEN_REMOVED: &str = "token sign-in was removed in WANabee 0.5.0: sign in with a Linux account that has sudo rights. \
Remove --auth and --token from WANABEE_WEB_ARGS in /etc/wanabee/web.conf";

fn run(a: &Args) -> Res {
    a.no_pos()?;
    if a.get("--auth").is_some() || a.get("--token").is_some() {
        return Err(TOKEN_REMOVED.into());
    }
    need_root()?;
    web::serve(web::Options {
        listen: a.get("--listen").unwrap_or("0.0.0.0:8080").to_string(),
        tls: !a.has("--no-tls"),
        cert: a.get("--cert").map(String::from),
        key: a.get("--key").map(String::from),
        default_iface: a.get("--iface").map(String::from).unwrap_or_else(default_iface),
    })
}

fn main() -> ExitCode {
    service::default_sigpipe();
    wanabee::cli::add_sbin_to_path();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().is_some_and(|a| a == "--version" || a == "-V") {
        println!("wanabee-web {VERSION}\n{}", wanabee::about_text());
        return ExitCode::SUCCESS;
    }
    match Args::parse(&raw, &["--listen", "--auth", "--token", "--cert", "--key", "--iface"], &["--no-tls"]).and_then(|a| run(&a)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e == "help" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
