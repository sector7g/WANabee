// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! WANabee: network emulation with HAProxy (TCP mode) and Linux tc/netem,
//! with baseline compensation so the client sees the profile's target conditions.
//!
//! This crate is the pure core: units, profiles, compensation maths, the tc and
//! HAProxy renderers, and the controller's statistics. Nothing here touches the
//! host; running commands, state files, the service and the GUI sit on top.

pub mod auth;
pub mod binding;
pub mod cli;
pub mod clock;
pub mod compensate;
pub mod controller;
pub mod engine;
pub mod haproxy;
pub mod probe;
pub mod profile;
pub mod service;
pub mod stats;
pub mod tc;
pub mod validate;
pub mod web;
pub mod units;
pub mod yaml;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COPYRIGHT: &str = "© 2026 Gregory Butler & Sector 7G Consulting LLC. MIT License.";
/// The trademark notice, shown with the copyright.
pub const TRADEMARK: &str = "WANabee™ is a trademark of Sector 7G Consulting LLC.";
/// The author's LinkedIn profile and the project's home, shown with the copyright.
pub const AUTHOR_URL: &str = "https://www.linkedin.com/in/gregoryjbutler/";
pub const REPO_URL: &str = "https://github.com/sector7g/WANabee";

/// The copyright, the trademark notice and the two links, as `--version` prints them.
pub fn about_text() -> String {
    format!("{COPYRIGHT}\n{TRADEMARK}\nLinkedIn: {AUTHOR_URL}\nGitHub:   {REPO_URL}")
}

/// Python-style `round(x, 3)`: the correctly rounded decimal, ties to even.
pub(crate) fn round3(x: f64) -> f64 {
    format!("{x:.3}").parse().unwrap_or(x)
}

/// Python-style `{x:g}`: six significant digits, trailing zeros dropped.
pub fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if !x.is_finite() {
        return format!("{x}");
    }
    let exp = x.abs().log10().floor() as i32;
    let strip = |s: String| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    };
    if !(-4..6).contains(&exp) {
        let s = format!("{x:.5e}");
        let (mant, e) = s.split_once('e').unwrap();
        let e: i32 = e.parse().unwrap();
        return format!("{}e{}{:02}", strip(mant.to_string()), if e < 0 { '-' } else { '+' }, e.abs());
    }
    strip(format!("{:.*}", (5 - exp) as usize, x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g_format_matches_python() {
        assert_eq!(fmt_g(40.0), "40");
        assert_eq!(fmt_g(37.5), "37.5");
        assert_eq!(fmt_g(0.25), "0.25");
        assert_eq!(fmt_g(1234567.0), "1.23457e+06");
        assert_eq!(round3(10.0004999), 10.0);
        assert_eq!(round3(9.12345), 9.123);
    }
}
