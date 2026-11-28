// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Statistics for baseline measurement (design doc §6.2):
//! median for delay, (P84 - P16) / 2 for jitter (= sigma for normally distributed delay).

/// Linear-interpolated percentile, q in 0..=1.
pub fn percentile(xs: &[f64], q: f64) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut xs = xs.to_vec();
    xs.sort_by(f64::total_cmp);
    let k = (xs.len() - 1) as f64 * q;
    let (lo, hi) = (k.floor() as usize, k.ceil() as usize);
    xs[lo] + (xs[hi] - xs[lo]) * (k - lo as f64)
}

pub fn median(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut xs = xs.to_vec();
    xs.sort_by(f64::total_cmp);
    let n = xs.len();
    if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    }
}

/// (median, spread) of round-trip samples.
pub fn summarize(rtts: &[f64]) -> (f64, f64) {
    if rtts.is_empty() {
        return (0.0, 0.0);
    }
    (median(rtts), (percentile(rtts, 0.84) - percentile(rtts, 0.16)) / 2.0)
}

/// The RTT from one line of `ping` output, if it has one.
pub fn parse_ping_rtt(line: &str) -> Option<f64> {
    let i = line.find("time=").or_else(|| line.find("time<"))?;
    let rest = &line[i + 5..];
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_and_median() {
        assert_eq!(median(&[3.0, 1.0, 2.0, 10.0]), 2.5);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 5.0], 0.5), 3.0);
        assert!((percentile(&[0.0, 10.0], 0.84) - 8.4).abs() < 1e-12);
        assert_eq!(summarize(&[]), (0.0, 0.0));
    }

    // test_controller.py::test_parse_ping_line
    #[test]
    fn parse_ping_line() {
        assert_eq!(parse_ping_rtt("64 bytes from 10.0.0.1: icmp_seq=1 ttl=64 time=0.42 ms"), Some(0.42));
        assert_eq!(parse_ping_rtt("PING 10.0.0.1 (10.0.0.1) 56(84) bytes of data."), None);
        assert_eq!(parse_ping_rtt("64 bytes from ::1: icmp_seq=1 ttl=64 time<1 ms"), Some(1.0));
    }
}
