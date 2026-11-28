// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Web GUI sign-in: Linux accounts through PAM, sudo users only.
//!
//! PAM is loaded at run time with dlopen (no build-time PAM headers or libraries needed).
//! The web service runs as root, so pam_unix can check /etc/shadow. It uses the PAM
//! service /etc/pam.d/wanabee, which install.sh creates.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PAM_SERVICE: &str = "wanabee";
pub const SUDO_GROUPS: [&str; 3] = ["sudo", "wheel", "admin"];
pub const SESSION_HOURS: u64 = 8;

// ---------------------------------------------------------------- PAM

const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_BUF_ERR: c_int = 5;
const RTLD_NOW: c_int = 2;

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type ConvFn = extern "C" fn(c_int, *mut *const PamMessage, *mut *mut PamResponse, *mut c_void) -> c_int;

#[repr(C)]
struct PamConv {
    conv: ConvFn,
    appdata_ptr: *mut c_void,
}

type StartFn = unsafe extern "C" fn(*const c_char, *const c_char, *const PamConv, *mut *mut c_void) -> c_int;
type HandleFn = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn strdup(s: *const c_char) -> *mut c_char;
}

struct Credentials {
    user: CString,
    password: CString,
}

/// PAM's conversation: answer password prompts with the password and visible prompts with
/// the user name. PAM frees the answers with free(), so they come from calloc/strdup.
extern "C" fn conversation(n: c_int, msgs: *mut *const PamMessage, resp: *mut *mut PamResponse, data: *mut c_void) -> c_int {
    if n <= 0 || msgs.is_null() || resp.is_null() || data.is_null() {
        return PAM_BUF_ERR;
    }
    unsafe {
        let creds = &*(data as *const Credentials);
        let arr = calloc(n as usize, std::mem::size_of::<PamResponse>()) as *mut PamResponse;
        if arr.is_null() {
            return PAM_BUF_ERR;
        }
        for i in 0..n as usize {
            // Linux-PAM passes an array of pointers to messages
            let m = *msgs.add(i);
            let r = &mut *arr.add(i);
            r.resp_retcode = 0;
            if m.is_null() {
                continue;
            }
            r.resp = match (*m).msg_style {
                PAM_PROMPT_ECHO_OFF => strdup(creds.password.as_ptr()),
                PAM_PROMPT_ECHO_ON => strdup(creds.user.as_ptr()),
                _ => std::ptr::null_mut(),
            };
        }
        *resp = arr;
    }
    0
}

struct Pam {
    start: StartFn,
    authenticate: HandleFn,
    acct_mgmt: HandleFn,
    end: HandleFn,
}

fn load_pam() -> Option<&'static Pam> {
    static PAM: std::sync::OnceLock<Option<Pam>> = std::sync::OnceLock::new();
    PAM.get_or_init(|| unsafe {
        let lib = ["libpam.so.0", "libpam.so"]
            .iter()
            .map(|n| dlopen(CString::new(*n).unwrap().as_ptr(), RTLD_NOW))
            .find(|h| !h.is_null())?;
        let sym = |name: &str| {
            let p = dlsym(lib, CString::new(name).unwrap().as_ptr());
            (!p.is_null()).then_some(p)
        };
        Some(Pam {
            start: std::mem::transmute::<*mut c_void, StartFn>(sym("pam_start")?),
            authenticate: std::mem::transmute::<*mut c_void, HandleFn>(sym("pam_authenticate")?),
            acct_mgmt: std::mem::transmute::<*mut c_void, HandleFn>(sym("pam_acct_mgmt")?),
            end: std::mem::transmute::<*mut c_void, HandleFn>(sym("pam_end")?),
        })
    })
    .as_ref()
}

/// True if PAM accepts the password and the account is usable.
pub fn pam_check(username: &str, password: &str, service: &str) -> bool {
    let Some(pam) = load_pam() else { return false };
    let (Ok(user), Ok(password), Ok(service)) = (CString::new(username), CString::new(password), CString::new(service))
    else {
        return false;
    };
    let creds = Box::new(Credentials { user, password });
    let conv = PamConv { conv: conversation, appdata_ptr: &*creds as *const Credentials as *mut c_void };
    let mut handle: *mut c_void = std::ptr::null_mut();
    unsafe {
        if (pam.start)(service.as_ptr(), creds.user.as_ptr(), &conv, &mut handle) != 0 {
            return false;
        }
        let mut rc = (pam.authenticate)(handle, 0);
        if rc == 0 {
            rc = (pam.acct_mgmt)(handle, 0);
        }
        (pam.end)(handle, rc);
        rc == 0
    }
}

// ---------------------------------------------------------------- sudo check

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd).args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// True for a `sudo -l` line granting every command: `(ALL : ALL) ALL`, `(ALL) NOPASSWD: ALL`.
pub fn grants_all(line: &str) -> bool {
    let line = line.trim();
    let Some(rest) = line.strip_prefix('(') else { return false };
    let Some((who, what)) = rest.split_once(')') else { return false };
    let who: Vec<&str> = who.split(':').map(str::trim).collect();
    if !(who == ["ALL"] || who == ["ALL", "ALL"]) {
        return false;
    }
    let mut what = what.trim();
    loop {
        let before = what;
        for tag in ["NOPASSWD:", "PASSWD:", "SETENV:"] {
            if let Some(r) = what.strip_prefix(tag) {
                what = r.trim_start();
            }
        }
        if before == what {
            break;
        }
    }
    what == "ALL"
}

/// Member of a sudo-ish group, or `sudo -l` shows the user may run any command.
pub fn is_sudoer(username: &str) -> bool {
    let Some(uid) = output("id", &["-u", username]) else { return false };
    if uid.trim() == "0" {
        return true;
    }
    if let Some(groups) = output("id", &["-Gn", username]) {
        if groups.split_whitespace().any(|g| SUDO_GROUPS.contains(&g)) {
            return true;
        }
    }
    let listed = Command::new("sudo").args(["-n", "-l", "-U", username]).output();
    listed.map(|o| String::from_utf8_lossy(&o.stdout).lines().any(grants_all)).unwrap_or(false)
}

// ---------------------------------------------------------------- sessions and lockout

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// `n` random bytes from the kernel.
pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).expect("/dev/urandom");
    buf
}

/// URL-safe base64 without padding, like Python's secrets.token_urlsafe.
pub fn token_urlsafe(nbytes: usize) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = random_bytes(nbytes);
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..=chunk.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// Compare secrets without leaking where they differ.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8 | (a.len() != b.len()) as u8;
    for (i, x) in a.iter().enumerate() {
        diff |= x ^ b.get(i).copied().unwrap_or(0);
    }
    diff == 0
}

#[derive(Default)]
pub struct Sessions {
    sessions: Mutex<HashMap<String, (String, f64)>>,
    fails: Mutex<HashMap<String, (u32, f64)>>,
}

impl Sessions {
    pub fn create(&self, user: &str) -> String {
        let sid = token_urlsafe(32);
        let until = now() + (SESSION_HOURS * 3600) as f64;
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(sid.clone(), (user.into(), until));
        sid
    }

    pub fn user(&self, sid: Option<&str>) -> Option<String> {
        let sid = sid.filter(|s| !s.is_empty())?;
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let (user, until) = s.get(sid)?.clone();
        if until < now() {
            s.remove(sid);
            return None;
        }
        Some(user)
    }

    pub fn end(&self, sid: Option<&str>) {
        if let Some(sid) = sid {
            self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(sid);
        }
    }

    /// 10 failures from one address -> locked out for 5 minutes
    pub fn locked(&self, ip: &str) -> bool {
        let f = self.fails.lock().unwrap_or_else(|e| e.into_inner());
        f.get(ip).is_some_and(|(n, until)| *n >= 10 && *until > now())
    }

    pub fn failed(&self, ip: &str) {
        let mut f = self.fails.lock().unwrap_or_else(|e| e.into_inner());
        let (mut n, until) = f.get(ip).copied().unwrap_or((0, 0.0));
        if until < now() {
            n = 0;
        }
        f.insert(ip.into(), (n + 1, now() + 300.0));
    }

    pub fn succeeded(&self, ip: &str) {
        self.fails.lock().unwrap_or_else(|e| e.into_inner()).remove(ip);
    }
}

/// Linux user names as useradd accepts them by default.
pub fn valid_username(u: &str) -> bool {
    let name = u.strip_suffix('$').unwrap_or(u);
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c))
}

/// The root account, or any other account with user ID 0, which can never sign in to the GUI.
pub fn is_root_account(username: &str) -> bool {
    if username == "root" {
        return true;
    }
    output("getent", &["passwd", username])
        .and_then(|line| line.lines().next().and_then(|l| l.split(':').nth(2).map(|uid| uid.trim() == "0")))
        .unwrap_or(false)
}

pub const ROOT_REFUSED: &str = "root can't sign in to the web GUI. Sign in with your own account; it needs sudo rights.";

/// Ok(session id) or Err(message for the user).
pub fn login(username: &str, password: &str, ip: &str, sessions: &Sessions) -> Result<String, String> {
    login_with(username, password, ip, sessions, &|u, p| pam_check(u, p, PAM_SERVICE), &is_sudoer)
}

pub fn login_with(
    username: &str,
    password: &str,
    ip: &str,
    sessions: &Sessions,
    check: &dyn Fn(&str, &str) -> bool,
    sudoer: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    const WRONG: &str = "Wrong user name or password.";
    if sessions.locked(ip) {
        return Err("Too many failed attempts. Try again in a few minutes.".into());
    }
    // Refused before the password is checked, so the GUI never tests root's password.
    if is_root_account(username) {
        std::thread::sleep(Duration::from_secs(1));
        return Err(ROOT_REFUSED.into());
    }
    if !valid_username(username) || password.is_empty() || !check(username, password) {
        sessions.failed(ip);
        std::thread::sleep(Duration::from_secs(1)); // slow down guessing
        return Err(WRONG.into());
    }
    if !sudoer(username) {
        return Err(format!("{username} isn't allowed to administer this host (needs sudo rights)."));
    }
    sessions.succeeded(ip);
    Ok(sessions.create(username))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sudo_rules() {
        assert!(grants_all("    (ALL : ALL) ALL"));
        assert!(grants_all("    (ALL) NOPASSWD: ALL"));
        assert!(grants_all("(ALL:ALL) SETENV: NOPASSWD: ALL"));
        assert!(!grants_all("    (ALL) /usr/bin/systemctl"));
        assert!(!grants_all("    (root) ALL"));
        assert!(!grants_all("User alice may run the following commands on lab:"));
    }

    #[test]
    fn usernames() {
        for ok in ["alice", "_svc", "a.b-c_1", "machine$"] {
            assert!(valid_username(ok), "{ok}");
        }
        for bad in ["", "Alice", "1abc", "a b", "x;rm", &"a".repeat(33)] {
            assert!(!valid_username(bad), "{bad}");
        }
    }

    #[test]
    fn tokens() {
        let t = token_urlsafe(32);
        assert_eq!(t.len(), 43);
        assert!(t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(t, token_urlsafe(32));
        assert_eq!(token_urlsafe(18).len(), 24);
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd") && !constant_time_eq("abc", "ab") && !constant_time_eq("", "a"));
    }

    #[test]
    fn sessions_and_lockout() {
        let s = Sessions::default();
        let sid = s.create("alice");
        assert_eq!(s.user(Some(&sid)), Some("alice".into()));
        assert_eq!(s.user(Some("nope")), None);
        s.end(Some(&sid));
        assert_eq!(s.user(Some(&sid)), None);
        for _ in 0..10 {
            s.failed("10.0.0.9");
        }
        assert!(s.locked("10.0.0.9") && !s.locked("10.0.0.8"));
        s.succeeded("10.0.0.9");
        assert!(!s.locked("10.0.0.9"));
    }

    #[test]
    fn login_flow() {
        let s = Sessions::default();
        let pam = |u: &str, p: &str| u == "alice" && p == "pw";
        let sudo = |u: &str| u == "alice";
        let sid = login_with("alice", "pw", "1.2.3.4", &s, &pam, &sudo).unwrap();
        assert_eq!(s.user(Some(&sid)), Some("alice".into()));
        assert_eq!(login_with("alice", "bad", "1.2.3.4", &s, &pam, &sudo).unwrap_err(), "Wrong user name or password.");
        let both = |_: &str, _: &str| true;
        assert!(login_with("bob", "pw", "1.2.3.4", &s, &both, &sudo).unwrap_err().contains("needs sudo rights"));
    }

    #[test]
    fn root_never_signs_in() {
        let s = Sessions::default();
        let checked = std::cell::Cell::new(false);
        let pam = |_: &str, _: &str| {
            checked.set(true);
            true
        };
        let all = |_: &str| true;
        assert_eq!(login_with("root", "pw", "1.2.3.4", &s, &pam, &all).unwrap_err(), ROOT_REFUSED);
        assert!(!checked.get(), "root's password must never reach PAM");
        assert!(is_root_account("root"));
        assert!(!is_root_account("alice"));
    }

    #[test]
    fn pam_rejects_unknown_service_without_crashing() {
        // no /etc/pam.d/wanabee-test-none: PAM falls back to 'other' (deny) or fails to start
        assert!(!pam_check("nobody-wanabee", "x", "wanabee-test-none"));
    }
}
