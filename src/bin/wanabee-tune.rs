// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! `wanabee-tune`: continuous compensation (design doc §6.4). Runs as the `wanabee-tune` service;
//! it samples the real path for every continuous binding and retunes netem to hold the target.
//! Idle when no binding is continuous.

use std::process::ExitCode;
use wanabee::cli::{need_root, Args};
use wanabee::controller::{self, Controller};
use wanabee::engine::Engine;
use wanabee::{service, VERSION};

const USAGE: &str = "usage: wanabee-tune [--version]

Continuous compensation for WANabee bindings applied with --compensate continuous.
Normally run by the wanabee-tune service, not by hand.";

fn main() -> ExitCode {
    service::default_sigpipe();
    wanabee::cli::add_sbin_to_path();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().is_some_and(|a| a == "--version" || a == "-V") {
        println!("wanabee-tune {VERSION}\n{}", wanabee::about_text());
        return ExitCode::SUCCESS;
    }
    let result = Args::parse(&raw, &[], &[]).and_then(|a| a.no_pos()).and_then(|_| need_root());
    match result {
        Err(e) if e == "help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            return ExitCode::FAILURE;
        }
        Ok(()) => {}
    }
    service::catch_termination();
    let stop = std::sync::Arc::new(service::Stop::default());
    let s2 = stop.clone();
    std::thread::spawn(move || {
        while !service::signalled() {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        s2.set();
    });
    let mut c = Controller::new(Engine::system(), controller::default_settings(), Box::new(controller::start_samplers));
    c.run(&stop);
    ExitCode::SUCCESS
}
