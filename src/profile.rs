// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Profiles: load, resolve (inherit), validate.
//!
//! A profile describes END-TO-END TARGET conditions per direction.
//!   down = proxy -> client, up = client -> proxy.
//! Jitter is a standard deviation.

use crate::units::{parse_ms, parse_pct, parse_rate, UnitError};
use crate::yaml::{self, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct ProfileError(pub String);

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ProfileError {}

macro_rules! str_enum {
    ($name:ident, $what:literal, { $($var:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "lowercase")]
        pub enum $name { #[default] $($var),+ }
        impl $name {
            pub const ALL: &'static [&'static str] = &[$($s),+];
            pub fn as_str(self) -> &'static str { match self { $($name::$var => $s),+ } }
            pub fn parse(s: &str) -> Result<Self, ProfileError> {
                match s {
                    $($s => Ok($name::$var),)+
                    _ => Err(ProfileError(format!("{} must be one of {}, got '{}'", $what, Self::ALL.join(", "), s))),
                }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(self.as_str()) }
        }
    };
}

str_enum!(LossModel, "loss model", { None => "none", Random => "random", Gemodel => "gemodel" });
str_enum!(Distribution, "distribution", {
    Normal => "normal", Pareto => "pareto", Paretonormal => "paretonormal", Uniform => "uniform"
});
str_enum!(Placement, "options.placement", { Split => "split", Ingress => "ingress", Egress => "egress" });

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Loss {
    pub model: LossModel,
    /// random: loss probability (%)
    pub pct: f64,
    /// gemodel: good -> bad transition (%)
    pub p: f64,
    /// gemodel: bad -> good transition (%)
    pub r: f64,
}

impl Default for Loss {
    fn default() -> Self {
        Loss { model: LossModel::None, pct: 0.0, p: 0.0, r: 100.0 }
    }
}

impl Loss {
    /// Long-run average loss, for compensation and display.
    pub fn mean_pct(&self) -> f64 {
        match self.model {
            LossModel::Random => self.pct,
            // Simple Gilbert: loss only in the bad state (1-h = 100%, 1-k = 0%)
            LossModel::Gemodel if self.p + self.r > 0.0 => 100.0 * self.p / (self.p + self.r),
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Direction {
    pub delay_ms: f64,
    pub jitter_ms: f64,
    pub distribution: Distribution,
    pub rate_bps: Option<u64>,
    pub loss: Loss,
    pub duplicate_pct: f64,
    pub corrupt_pct: f64,
    pub reorder_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub description: String,
    pub down: Direction,
    pub up: Direction,
    pub reorder_on_jitter: bool,
    pub placement: Placement,
    pub source: String,
}

// ---------------------------------------------------------------- parsing

fn is_zero_or_none(v: &Value) -> bool {
    matches!(v, Value::Null | Value::Bool(false))
        || matches!(v, Value::Num(n) if *n == 0.0)
        || matches!(v, Value::Str(s) if s == "none")
}

fn parse_loss(raw: Option<&Value>) -> Result<Loss, ProfileError> {
    let raw = match raw {
        None => return Ok(Loss::default()),
        Some(v) if is_zero_or_none(v) => return Ok(Loss::default()),
        Some(v) => v,
    };
    if !matches!(raw, Value::Map(_)) {
        return Ok(Loss { model: LossModel::Random, pct: parse_pct(Some(raw)).map_err(unit)?, ..Loss::default() });
    }
    let model = match raw.get("model") {
        None => LossModel::Random,
        Some(m) => LossModel::parse(&m.as_text())?,
    };
    Ok(match model {
        LossModel::None => Loss::default(),
        LossModel::Random => {
            let pct = raw.get("pct").or_else(|| raw.get("p"));
            Loss { model, pct: parse_pct(pct).map_err(unit)?, ..Loss::default() }
        }
        LossModel::Gemodel => Loss {
            model,
            p: parse_pct(raw.get("p")).map_err(unit)?,
            r: match raw.get("r") {
                None => 100.0,
                some => parse_pct(some).map_err(unit)?,
            },
            ..Loss::default()
        },
    })
}

fn unit(e: UnitError) -> ProfileError {
    ProfileError(e.0)
}

fn parse_direction(raw: &Value, label: &str) -> Result<Direction, ProfileError> {
    if !matches!(raw, Value::Map(_)) {
        return Err(ProfileError(format!("'{label}' must be a mapping")));
    }
    let distribution = match raw.get("distribution") {
        None => Distribution::Normal,
        Some(d) => Distribution::parse(&d.as_text())?,
    };
    Ok(Direction {
        delay_ms: parse_ms(raw.get("delay")).map_err(unit)?,
        jitter_ms: parse_ms(raw.get("jitter")).map_err(unit)?,
        distribution,
        rate_bps: parse_rate(raw.get("rate")).map_err(unit)?,
        loss: parse_loss(raw.get("loss"))?,
        duplicate_pct: parse_pct(raw.get("duplicate")).map_err(unit)?,
        corrupt_pct: parse_pct(raw.get("corrupt")).map_err(unit)?,
        reorder_pct: parse_pct(raw.get("reorder")).map_err(unit)?,
    })
}

/// Build a profile from a loaded mapping, resolving `up: {inherit: down}`.
pub fn from_value(data: &Value, source: &str) -> Result<Profile, ProfileError> {
    let name = match data.get("name") {
        Some(n) if matches!(data, Value::Map(_)) => n.as_text(),
        _ => return Err(ProfileError("profile must be a mapping with a 'name'".into())),
    };
    let empty = Value::Map(vec![]);
    let down_raw = data.get("down").filter(|v| v.truthy()).unwrap_or(&empty).clone();
    let mut up_raw = match data.get("up").filter(|v| v.truthy()) {
        Some(v) => v.clone(),
        None => Value::Map(vec![("inherit".into(), Value::Str("down".into()))]),
    };
    if up_raw.remove("inherit").map(|v| v.as_text()) == Some("down".into()) {
        let mut merged = down_raw.clone();
        if let Value::Map(items) = up_raw {
            for (k, v) in items {
                merged.insert(&k, v);
            }
        }
        up_raw = merged;
    }
    let opts = data.get("options").filter(|v| v.truthy()).unwrap_or(&empty);
    let placement = match opts.get("placement") {
        None => Placement::Split,
        Some(p) => Placement::parse(&p.as_text())
            .map_err(|_| ProfileError("options.placement must be split, ingress or egress".into()))?,
    };
    let with_name = |e: ProfileError| {
        if e.0.contains(" must be ") {
            e
        } else {
            ProfileError(format!("{name}: {}", e.0))
        }
    };
    Ok(Profile {
        name: name.clone(),
        description: data.get("description").map(Value::as_text).unwrap_or_default(),
        down: parse_direction(&down_raw, "down").map_err(with_name)?,
        up: parse_direction(&up_raw, "up").map_err(with_name)?,
        reorder_on_jitter: opts.get("reorder_on_jitter").map(Value::truthy).unwrap_or(false),
        placement,
        source: source.to_string(),
    })
}

pub fn from_yaml(text: &str, source: &str) -> Result<Profile, ProfileError> {
    let v = yaml::parse(text).map_err(|e| ProfileError(format!("{source}: {e}")))?;
    from_value(&v, source)
}

pub fn load_file(path: &Path) -> Result<Profile, ProfileError> {
    let text = std::fs::read_to_string(path).map_err(|e| ProfileError(format!("{}: {e}", path.display())))?;
    from_yaml(&text, &path.display().to_string())
}

// ---------------------------------------------------------------- the catalog

/// Where profiles live. Every profile is a plain file here; none is compiled into the binary.
/// `$WANABEE_PROFILES` overrides it; unit tests read the repository's `profiles/`.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WANABEE_PROFILES") {
        return PathBuf::from(d);
    }
    if cfg!(test) {
        return concat!(env!("CARGO_MANIFEST_DIR"), "/profiles").into();
    }
    "/etc/wanabee/profiles".into()
}

/// All profiles in `dir()` by name (`.yaml`/`.yml` files; anything else, such as `.yaml.dist`, is ignored).
/// A file that fails to load appears under its file name with the error.
pub fn list_profiles() -> BTreeMap<String, Result<Profile, ProfileError>> {
    let mut found = BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(dir()) {
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if ext != "yaml" && ext != "yml" {
                continue;
            }
            match load_file(&path) {
                Ok(p) => found.insert(p.name.clone(), Ok(p)),
                Err(e) => {
                    let file = path.file_name().unwrap().to_string_lossy().into_owned();
                    found.insert(file, Err(e))
                }
            };
        }
    }
    found
}

pub fn get(name_or_path: &str) -> Result<Profile, ProfileError> {
    let path = Path::new(name_or_path);
    if path.is_file() {
        return load_file(path);
    }
    match list_profiles().remove(name_or_path) {
        None => Err(ProfileError(format!(
            "unknown profile '{name_or_path}': no such file, and no profile by that name in {} (see: wanabee profiles)",
            dir().display()
        ))),
        Some(Err(e)) => Err(ProfileError(format!("profile '{name_or_path}' is invalid: {e}"))),
        Some(Ok(p)) => Ok(p),
    }
}

// ---------------------------------------------------------------- writing (the GUI's profile editor)

/// A profile name that is also a safe file name: letters, digits, `.`, `_`, `-`; up to 64.
/// A profile by name from the profiles folder only (never a path): what the web GUI uses.
pub fn get_named(name: &str) -> Result<Profile, ProfileError> {
    if !valid_name(name) {
        return Err(ProfileError(format!("'{name}' isn't a profile name")));
    }
    match list_profiles().remove(name) {
        None => Err(ProfileError(format!("unknown profile '{name}' (see: wanabee profiles)"))),
        Some(Err(e)) => Err(ProfileError(format!("profile '{name}' is invalid: {e}"))),
        Some(Ok(p)) => Ok(p),
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The profile as a file this reader loads back to the same values (both directions written out
/// in full; numbers in Rust's shortest exact form).
pub fn to_yaml(p: &Profile) -> String {
    let num = |x: f64| format!("{x}");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let dir = |d: &Direction| {
        let mut out = format!("  delay: {}ms\n  jitter: {}ms\n  distribution: {}\n", num(d.delay_ms), num(d.jitter_ms), d.distribution);
        if let Some(r) = d.rate_bps {
            out += &format!("  rate: {}\n", crate::units::fmt_rate(r));
        }
        out += &match d.loss.model {
            LossModel::None => "  loss: none\n".to_string(),
            LossModel::Random => format!("  loss: {{model: random, pct: {}%}}\n", num(d.loss.pct)),
            LossModel::Gemodel => format!("  loss: {{model: gemodel, p: {}%, r: {}%}}\n", num(d.loss.p), num(d.loss.r)),
        };
        for (k, v) in [("duplicate", d.duplicate_pct), ("corrupt", d.corrupt_pct), ("reorder", d.reorder_pct)] {
            if v != 0.0 {
                out += &format!("  {k}: {}%\n", num(v));
            }
        }
        out
    };
    format!(
        "name: {}\ndescription: {}\ndown:\n{}up:\n{}options:\n  reorder_on_jitter: {}\n  placement: {}\n",
        p.name,
        quote(&p.description),
        dir(&p.down),
        dir(&p.up),
        p.reorder_on_jitter,
        p.placement
    )
}

/// Write a profile file into `dir()` as `<name>.yaml`. The text must load, and its `name:` must
/// match. Refuses to replace an existing file unless `replace`.
pub fn save(name: &str, text: &str, replace: bool) -> Result<PathBuf, ProfileError> {
    if !valid_name(name) {
        return Err(ProfileError(format!(
            "'{name}' isn't a usable profile name: letters, digits, '.', '_' and '-' only, starting with a letter or digit"
        )));
    }
    let p = from_yaml(text, "profile")?;
    if p.name != name {
        return Err(ProfileError(format!("the file says 'name: {}', but it is being saved as '{name}'", p.name)));
    }
    let path = dir().join(format!("{name}.yaml"));
    if path.exists() && !replace {
        return Err(ProfileError(format!("{} already exists", path.display())));
    }
    std::fs::create_dir_all(dir()).map_err(|e| ProfileError(e.to_string()))?;
    let tmp = dir().join(format!(".{name}.yaml.tmp"));
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| ProfileError(format!("{}: {e}", path.display())))?;
    Ok(path)
}

/// Delete a profile's file from `dir()`. Returns the path removed. A running link keeps the copy
/// it was applied with, so this doesn't change it.
pub fn delete(name: &str) -> Result<PathBuf, ProfileError> {
    delete_in(&dir(), name)
}

fn delete_in(folder: &Path, name: &str) -> Result<PathBuf, ProfileError> {
    let entries = std::fs::read_dir(folder).map_err(|e| ProfileError(format!("{}: {e}", folder.display())))?;
    for path in entries.flatten().map(|e| e.path()) {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if (ext == "yaml" || ext == "yml") && load_file(&path).is_ok_and(|p| p.name == name) {
            std::fs::remove_file(&path).map_err(|e| ProfileError(format!("{}: {e}", path.display())))?;
            return Ok(path);
        }
    }
    Err(ProfileError(format!("no profile '{name}' in {}", folder.display())))
}

/// Sanity warnings that don't stop an apply.
pub fn warnings(p: &Profile) -> Vec<String> {
    let mut out = Vec::new();
    for (label, d) in [("down", &p.down), ("up", &p.up)] {
        if d.jitter_ms > 0.0 && d.delay_ms < 3.0 * d.jitter_ms && d.distribution != Distribution::Uniform {
            out.push(format!(
                "{label}: delay {}ms < 3 x jitter {}ms; netem clips negative delays, so delivered mean and spread will drift (trap 11)",
                crate::fmt_g(d.delay_ms),
                crate::fmt_g(d.jitter_ms)
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // test_core.py::test_builtin_profiles_all_load
    #[test]
    fn shipped_profiles_all_load() {
        let ps = list_profiles();
        let bad: Vec<_> = ps.iter().filter(|(_, v)| v.is_err()).collect();
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!(ps.len(), 30);
    }

    // test_core.py::test_inherit_and_override
    #[test]
    fn inherit_and_override() {
        let p = get("transatlantic-mpls").unwrap();
        assert_eq!((p.down.delay_ms, p.up.delay_ms), (40.0, 40.0));
        assert_eq!((p.down.rate_bps, p.up.rate_bps), (Some(50_000_000), Some(20_000_000)));
        assert_eq!(p.up.loss.model, LossModel::Gemodel);
        assert_eq!(p.up.loss.p, 0.03);
    }

    // test_core.py::test_clipping_warning
    #[test]
    fn clipping_warning() {
        let mut p = get("lte-poor").unwrap();
        (p.down.delay_ms, p.down.jitter_ms, p.down.distribution) = (60.0, 40.0, Distribution::Normal);
        assert_eq!(
            warnings(&p)[0],
            "down: delay 60ms < 3 x jitter 40ms; netem clips negative delays, so delivered mean and spread will drift (trap 11)"
        );
        // the shipped set is clean
        assert!(list_profiles().values().all(|p| warnings(p.as_ref().unwrap()).is_empty()));
    }

    #[test]
    fn loss_forms_and_errors() {
        let p = from_yaml("name: t\ndown:\n  loss: 1%\n", "t").unwrap();
        assert_eq!((p.down.loss.model, p.down.loss.pct), (LossModel::Random, 1.0));
        assert_eq!(p.up, p.down); // no `up` means inherit down
        let p = from_yaml("name: t\ndown:\n  loss: {model: gemodel, p: 1%}\n", "t").unwrap();
        assert_eq!((p.down.loss.p, p.down.loss.r), (1.0, 100.0));
        assert!((from_yaml("name: t\ndown:\n  loss: {model: gemodel, p: 1, r: 3}\n", "t").unwrap().down.loss.mean_pct() - 25.0).abs() < 1e-12);
        assert!(from_yaml("name: t\ndown:\n  loss: {model: bursty}\n", "t").is_err());
        assert!(from_yaml("name: t\ndown:\n  distribution: weird\n", "t").is_err());
        assert!(from_yaml("name: t\noptions:\n  placement: middle\n", "t").is_err());
        let e = from_yaml("name: t\ndown:\n  delay: soon\n", "t").unwrap_err();
        assert!(e.0.starts_with("t: bad time value"), "{e}");
        assert!(from_yaml("description: no name\n", "t").is_err());
        let p = from_yaml("name: t\ndown:\n  delay: 10\nup:\n  delay: 3\n", "t").unwrap();
        assert_eq!((p.down.delay_ms, p.up.delay_ms), (10.0, 3.0)); // explicit up, no inherit
    }

    #[test]
    fn written_profiles_load_back_unchanged() {
        for (name, p) in list_profiles() {
            let p = p.unwrap();
            let text = to_yaml(&p);
            let mut back = from_yaml(&text, "x").unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
            back.source = p.source.clone();
            assert_eq!(back, p, "{name}\n{text}");
        }
        let mut odd = get("3g").unwrap();
        odd.description = "it's: a # test".into();
        odd.down.duplicate_pct = 0.5;
        odd.up.rate_bps = Some(1_234_567);
        let back = from_yaml(&to_yaml(&odd), "x").unwrap();
        assert_eq!((back.description.as_str(), back.down.duplicate_pct, back.up.rate_bps), ("it's: a # test", 0.5, Some(1_234_567)));
    }

    #[test]
    fn profile_names_are_safe_file_names() {
        assert!(valid_name("lab-80ms_v2.1"));
        for bad in ["", "../x", ".hidden", "a/b", "a b", "-x"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }


    #[test]
    fn delete_removes_only_a_file_in_the_profile_folder() {
        let tmp = std::env::temp_dir().join(format!("wanabee-del-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("mine.yaml"), "name: mine\ndown:\n  delay: 5ms\n").unwrap();
        let r = delete_in(&tmp, "mine");
        let gone = !tmp.join("mine.yaml").exists();
        let missing = delete_in(&tmp, "mine");
        assert!(r.is_ok() && gone);
        assert!(missing.is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

}
