// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! A deliberately small YAML reader for profile files.
//!
//! Profiles only need nested mappings of scalars, so this accepts exactly that:
//! block mappings by indentation, `# comments`, plain or quoted scalars and
//! one-line flow mappings (`up: {inherit: down}`). Anything else (sequences,
//! anchors, multi-line strings, tabs) is an error with a line number, rather
//! than something silently read differently.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&Vec<(String, Value)>> {
        match self {
            Value::Map(m) => Some(m),
            _ => None,
        }
    }

    /// The value as text, for unit parsing and names.
    pub fn as_text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Num(n) => crate::fmt_g(*n),
            Value::Str(s) => s.clone(),
            Value::Map(_) => "<mapping>".into(),
        }
    }

    /// YAML truthiness as Python's bool() would see the loaded value.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Map(m) => !m.is_empty(),
        }
    }

    /// Set or replace a key, keeping the original position when it exists.
    pub fn insert(&mut self, key: &str, value: Value) {
        if let Value::Map(items) = self {
            match items.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = value,
                None => items.push((key.to_string(), value)),
            }
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Value> {
        if let Value::Map(items) = self {
            let i = items.iter().position(|(k, _)| k == key)?;
            return Some(items.remove(i).1);
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct YamlError {
    pub line: usize,
    pub msg: String,
}

impl fmt::Display for YamlError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.msg)
    }
}
impl std::error::Error for YamlError {}

struct Line<'a> {
    no: usize,
    indent: usize,
    text: &'a str,
}

fn err(line: usize, msg: impl Into<String>) -> YamlError {
    YamlError { line, msg: msg.into() }
}

/// Drop a trailing `# comment` (a `#` at the start or after whitespace, outside quotes).
fn strip_comment(s: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_space = true;
    for (i, c) in s.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' && prev_space => return &s[..i],
            None => {}
        }
        prev_space = c == ' ';
    }
    s
}

pub fn parse(src: &str) -> Result<Value, YamlError> {
    let mut lines = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let no = i + 1;
        if raw.chars().take_while(|c| c.is_whitespace()).any(|c| c == '\t') {
            return Err(err(no, "tabs are not allowed for indentation"));
        }
        let text = strip_comment(raw).trim_end();
        if text.trim().is_empty() || text.trim() == "---" {
            continue;
        }
        let indent = text.len() - text.trim_start().len();
        lines.push(Line { no, indent, text: text.trim_start() });
    }
    if lines.is_empty() {
        return Ok(Value::Null);
    }
    let mut pos = 0;
    let indent = lines[0].indent;
    let v = block(&lines, &mut pos, indent)?;
    if pos < lines.len() {
        return Err(err(lines[pos].no, "unexpected indentation"));
    }
    Ok(v)
}

fn block(lines: &[Line], pos: &mut usize, indent: usize) -> Result<Value, YamlError> {
    let mut items: Vec<(String, Value)> = Vec::new();
    while *pos < lines.len() {
        let line = &lines[*pos];
        if line.indent < indent {
            break;
        }
        if line.indent > indent {
            return Err(err(line.no, "unexpected indentation"));
        }
        if line.text.starts_with("- ") || line.text == "-" {
            return Err(err(line.no, "lists are not supported in profiles"));
        }
        let (key, rest) = split_key(line.text).ok_or_else(|| err(line.no, "expected 'key: value'"))?;
        let key = unquote(key, line.no)?;
        if items.iter().any(|(k, _)| *k == key) {
            return Err(err(line.no, format!("duplicate key '{key}'")));
        }
        *pos += 1;
        let value = if rest.is_empty() {
            match lines.get(*pos) {
                Some(next) if next.indent > indent => block(lines, pos, next.indent)?,
                _ => Value::Null,
            }
        } else if rest.starts_with('{') {
            flow_map(rest, line.no)?
        } else {
            scalar(rest, line.no)?
        };
        items.push((key, value));
    }
    Ok(Value::Map(items))
}

/// Split at the first `: ` (or a trailing `:`) outside quotes.
fn split_key(s: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let bytes: Vec<char> = s.chars().collect();
    let mut byte = 0;
    for (i, &c) in bytes.iter().enumerate() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ':' && (i + 1 == bytes.len() || bytes[i + 1] == ' ') => {
                let key = s[..byte].trim();
                if key.is_empty() {
                    return None;
                }
                return Some((key, s[byte + 1..].trim()));
            }
            None => {}
        }
        byte += c.len_utf8();
    }
    None
}

fn unquote(s: &str, line: usize) -> Result<String, YamlError> {
    let s = s.trim();
    for q in ['"', '\''] {
        if s.starts_with(q) {
            if s.len() < 2 || !s.ends_with(q) {
                return Err(err(line, "unterminated quote"));
            }
            let inner = &s[1..s.len() - 1];
            return Ok(if q == '\'' { inner.replace("''", "'") } else { unescape(inner) });
        }
    }
    Ok(s.to_string())
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn scalar(s: &str, line: usize) -> Result<Value, YamlError> {
    let s = s.trim();
    if s.starts_with('"') || s.starts_with('\'') {
        return Ok(Value::Str(unquote(s, line)?));
    }
    if s.starts_with(['[', '&', '*', '|', '>', '!']) {
        return Err(err(line, format!("unsupported YAML syntax: {s}")));
    }
    Ok(match s {
        "" | "~" | "null" | "Null" | "NULL" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => match number(s) {
            Some(n) => Value::Num(n),
            None => Value::Str(s.to_string()),
        },
    })
}

/// YAML 1.1 style numbers as PyYAML reads them: 40, -3, 0.5, .5, 1e3 is a string.
fn number(s: &str) -> Option<f64> {
    let body = s.strip_prefix(['-', '+']).unwrap_or(s);
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '_') {
        return None;
    }
    if body.matches('.').count() > 1 || body == "." {
        return None;
    }
    s.replace('_', "").parse().ok()
}

fn flow_map(s: &str, line: usize) -> Result<Value, YamlError> {
    let inner = s
        .strip_prefix('{')
        .and_then(|t| t.strip_suffix('}'))
        .ok_or_else(|| err(line, "flow mapping must fit on one line: {key: value, ...}"))?;
    let mut items = Vec::new();
    for part in inner.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (k, v) = split_key(part).ok_or_else(|| err(line, format!("expected 'key: value' in {{{inner}}}")))?;
        if v.starts_with('{') {
            return Err(err(line, "nested flow mappings are not supported"));
        }
        items.push((unquote(k, line)?, scalar(v, line)?));
    }
    Ok(Value::Map(items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_profile() {
        let v = parse(
            "# comment\nname: x   # trailing\ndescription: \"US <-> EU # not a comment\"\ndown:\n  delay: 40ms\n  rate: 50\n  loss:\n    model: gemodel\n    p: 0.03%\nup: {inherit: down, rate: 20mbit}\nflag: true\n",
        )
        .unwrap();
        assert_eq!(v.get("name"), Some(&Value::Str("x".into())));
        assert_eq!(v.get("description").unwrap().as_text(), "US <-> EU # not a comment");
        let down = v.get("down").unwrap();
        assert_eq!(down.get("rate"), Some(&Value::Num(50.0)));
        assert_eq!(down.get("loss").unwrap().get("p").unwrap().as_text(), "0.03%");
        assert_eq!(v.get("up").unwrap().get("inherit").unwrap().as_text(), "down");
        assert_eq!(v.get("flag"), Some(&Value::Bool(true)));
    }

    #[test]
    fn rejects_what_it_does_not_understand() {
        assert!(parse("a:\n  - 1\n").is_err());
        assert!(parse("a: 1\n    b: 2\n").is_err());
        assert!(parse("a: 1\na: 2\n").is_err());
        assert!(parse("a: [1, 2]\n").is_err());
        assert!(parse("just text\n").is_err());
        assert_eq!(parse("").unwrap(), Value::Null);
    }
}
