// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Parsing and formatting of the units used in profiles: time, rate, percent.

use crate::yaml::Value;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct UnitError(pub String);

impl fmt::Display for UnitError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for UnitError {}

/// Split `  12.5 unit ` into (12.5, "unit"). The number must match `[0-9]*\.?[0-9]+`.
fn split_number(s: &str) -> Option<(f64, &str)> {
    let s = s.trim();
    let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let num = &s[..end];
    let dots = num.matches('.').count();
    if num.is_empty() || dots > 1 || num.ends_with('.') {
        return None;
    }
    Some((num.parse().ok()?, s[end..].trim()))
}

fn time_mult(unit: &str) -> Option<f64> {
    match unit {
        "" | "ms" => Some(1.0),
        "us" => Some(1e-3),
        "s" => Some(1000.0),
        _ => None,
    }
}

fn rate_mult(unit: &str) -> Option<f64> {
    match unit {
        "" | "bit" => Some(1.0),
        "kbit" => Some(1e3),
        "mbit" => Some(1e6),
        "gbit" => Some(1e9),
        // tc convention: *bps = bytes per second
        "bps" => Some(8.0),
        "kbps" => Some(8e3),
        "mbps" => Some(8e6),
        "gbps" => Some(8e9),
        _ => None,
    }
}

/// "40ms" | "1.5s" | "250us" | "40" -> milliseconds.
pub fn parse_ms_str(s: &str) -> Result<f64, UnitError> {
    let lower = s.to_ascii_lowercase();
    split_number(&lower)
        .and_then(|(n, u)| time_mult(u).map(|m| n * m))
        .ok_or_else(|| UnitError(format!("bad time value: '{s}' (use e.g. 40ms, 1.5s)")))
}

/// "50mbit" | "768kbit" | "1gbit" -> bits per second. "" -> None.
pub fn parse_rate_str(s: &str) -> Result<Option<u64>, UnitError> {
    if s.is_empty() {
        return Ok(None);
    }
    let lower = s.to_ascii_lowercase();
    let bps = split_number(&lower)
        .and_then(|(n, u)| rate_mult(u).map(|m| (n * m) as u64))
        .ok_or_else(|| UnitError(format!("bad rate value: '{s}' (use e.g. 50mbit, 768kbit)")))?;
    Ok(if bps == 0 { None } else { Some(bps) })
}

/// "0.5%" | "0.5" -> percent, 0..=100.
pub fn parse_pct_str(s: &str) -> Result<f64, UnitError> {
    let pct = split_number(s)
        .filter(|(_, u)| u.is_empty() || *u == "%")
        .map(|(n, _)| n)
        .ok_or_else(|| UnitError(format!("bad percent value: '{s}' (use e.g. 0.5%)")))?;
    check_pct(pct, s)
}

fn check_pct(pct: f64, shown: &str) -> Result<f64, UnitError> {
    if (0.0..=100.0).contains(&pct) {
        Ok(pct)
    } else {
        Err(UnitError(format!("percent out of range: '{shown}'")))
    }
}

/// A profile value as a time: a bare number means milliseconds; absent means 0.
pub fn parse_ms(v: Option<&Value>) -> Result<f64, UnitError> {
    match v {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Num(n)) => Ok(*n),
        Some(other) => parse_ms_str(&other.as_text()),
    }
}

/// A profile value as a rate: a bare number means bit/s; absent, empty or 0 means unlimited.
pub fn parse_rate(v: Option<&Value>) -> Result<Option<u64>, UnitError> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Num(n)) => Ok(if *n == 0.0 { None } else { Some(*n as u64) }),
        Some(other) => parse_rate_str(&other.as_text()),
    }
}

/// A profile value as a percentage: a bare number means percent; absent means 0.
pub fn parse_pct(v: Option<&Value>) -> Result<f64, UnitError> {
    match v {
        None | Some(Value::Null) => Ok(0.0),
        Some(Value::Str(s)) if s.is_empty() => Ok(0.0),
        Some(Value::Num(n)) => check_pct(*n, &crate::fmt_g(*n)),
        Some(other) => parse_pct_str(&other.as_text()),
    }
}

/// Milliseconds -> tc time string with microsecond precision.
pub fn fmt_ms(ms: f64) -> String {
    if ms <= 0.0 {
        return "0ms".into();
    }
    let us = (ms * 1000.0).round_ties_even() as u64;
    if !us.is_multiple_of(1000) {
        format!("{us}us")
    } else {
        format!("{}ms", us / 1000)
    }
}

pub fn fmt_rate(bps: u64) -> String {
    for (unit, mult) in [("gbit", 1_000_000_000u64), ("mbit", 1_000_000), ("kbit", 1_000)] {
        if bps >= mult && bps.is_multiple_of(mult) {
            return format!("{}{unit}", bps / mult);
        }
    }
    format!("{bps}bit")
}

pub fn fmt_pct(pct: f64) -> String {
    let s = format!("{pct:.4}");
    format!("{}%", s.trim_end_matches('0').trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    // test_core.py::test_units
    #[test]
    fn units() {
        assert_eq!(parse_ms_str("40ms").unwrap(), 40.0);
        assert_eq!(parse_ms_str("1.5s").unwrap(), 1500.0);
        assert_eq!(parse_ms_str("250us").unwrap(), 0.25);
        assert_eq!(parse_rate_str("50mbit").unwrap(), Some(50_000_000));
        assert_eq!(parse_rate_str("768kbit").unwrap(), Some(768_000));
        assert_eq!(parse_rate_str("1mbps").unwrap(), Some(8_000_000));
        assert_eq!(parse_pct_str("0.5%").unwrap(), 0.5);
        assert_eq!(fmt_ms(37.5), "37500us");
        assert_eq!(fmt_ms(40.0), "40ms");
        assert_eq!(fmt_ms(0.0), "0ms");
        assert_eq!(fmt_rate(50_000_000), "50mbit");
        assert_eq!(fmt_rate(1_500_000), "1500kbit");
        assert!(parse_ms_str("fast").is_err());
        assert!(parse_pct_str("150%").is_err());
    }

    #[test]
    fn edge_cases() {
        assert_eq!(parse_ms_str(" 40 MS ").unwrap(), 40.0);
        assert_eq!(parse_ms_str("40").unwrap(), 40.0);
        assert!(parse_ms_str("4.").is_err());
        assert!(parse_ms_str("-4ms").is_err());
        assert!(parse_rate_str("5furlongs").is_err());
        assert_eq!(parse_rate_str("0mbit").unwrap(), None);
        assert_eq!(fmt_pct(0.03), "0.03%");
        assert_eq!(fmt_pct(30.0), "30%");
        assert_eq!(fmt_pct(0.30612), "0.3061%");
        assert_eq!(fmt_rate(1234), "1234bit");
    }
}
