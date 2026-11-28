// © 2026 Gregory Butler & Sector 7G Consulting LLC
// SPDX-License-Identifier: MIT

//! Running under systemd (Type=notify), and stopping on SIGTERM/SIGINT.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// Tell systemd about our state. Does nothing when not started by systemd.
#[cfg(target_os = "linux")]
pub fn notify(message: &str) -> bool {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let Some(addr) = std::env::var_os("NOTIFY_SOCKET") else { return false };
    let addr = addr.to_string_lossy().into_owned();
    let target = match addr.strip_prefix('@') {
        Some(name) => SocketAddr::from_abstract_name(name.as_bytes()),
        None => SocketAddr::from_pathname(&addr),
    };
    let Ok(target) = target else { return false };
    let Ok(sock) = UnixDatagram::unbound() else { return false };
    sock.send_to_addr(message.as_bytes(), &target).is_ok()
}

#[cfg(not(target_os = "linux"))]
pub fn notify(_: &str) -> bool {
    false
}

/// A stop signal that sleepers can wait on, like Python's threading.Event.
#[derive(Default)]
pub struct Stop {
    set: Mutex<bool>,
    cv: Condvar,
}

impl Stop {
    pub fn set(&self) {
        *self.set.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.cv.notify_all();
    }

    pub fn is_set(&self) -> bool {
        *self.set.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sleep up to `secs`; true if stopped meanwhile.
    pub fn wait(&self, secs: f64) -> bool {
        let guard = self.set.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = self
            .cv
            .wait_timeout_while(guard, Duration::from_secs_f64(secs), |set| !*set)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}

static SIGNALLED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
mod sig {
    extern "C" {
        pub fn signal(sig: i32, handler: usize) -> usize;
    }
    pub const SIGINT: i32 = 2;
    pub const SIGPIPE: i32 = 13;
    pub const SIGTERM: i32 = 15;
}

#[cfg(unix)]
extern "C" fn on_signal(_: i32) {
    SIGNALLED.store(true, Ordering::SeqCst);
}

/// Route SIGTERM/SIGINT to a flag that `signalled()` reads.
pub fn catch_termination() {
    #[cfg(unix)]
    unsafe {
        sig::signal(sig::SIGTERM, on_signal as *const () as usize);
        sig::signal(sig::SIGINT, on_signal as *const () as usize);
    }
}

pub fn signalled() -> bool {
    SIGNALLED.load(Ordering::SeqCst)
}

/// `wanabee profiles | head` should end quietly, like any other Unix tool.
pub fn default_sigpipe() {
    #[cfg(unix)]
    unsafe {
        sig::signal(sig::SIGPIPE, 0);
    }
}

#[cfg(unix)]
pub fn is_root() -> bool {
    extern "C" {
        fn geteuid() -> u32;
    }
    unsafe { geteuid() == 0 }
}
#[cfg(not(unix))]
pub fn is_root() -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixDatagram;

    // test_controller.py::test_notify_reaches_systemd_socket
    #[test]
    fn notify_reaches_systemd_socket() {
        let dir = std::env::temp_dir().join(format!("wanabee-notify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notify");
        let s = UnixDatagram::bind(&path).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        // the environment is process-wide: only this test touches NOTIFY_SOCKET
        unsafe { std::env::set_var("NOTIFY_SOCKET", &path) };
        assert!(notify("READY=1"));
        let mut buf = [0u8; 64];
        let n = s.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
        unsafe { std::env::remove_var("NOTIFY_SOCKET") };
        assert!(!notify("READY=1"));
    }

    #[test]
    fn stop_wakes_sleepers() {
        let stop = std::sync::Arc::new(Stop::default());
        assert!(!stop.wait(0.01));
        let s2 = stop.clone();
        let t = std::thread::spawn(move || s2.wait(30.0));
        std::thread::sleep(Duration::from_millis(20));
        stop.set();
        assert!(t.join().unwrap());
    }
}
