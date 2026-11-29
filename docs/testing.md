# Testing

WANabee™ has 101 automated tests. They run with one command, as an ordinary user, on any Linux
machine with Rust installed, and they never change the machine's network settings:

```sh
cargo test
```

Run `cargo clippy --all-targets` as well; it should report no warnings.

GitHub runs both on every push, on a fresh Ubuntu machine and as an ordinary user
(`.github/workflows/tests.yml`). The **Tests** badge at the top of the README shows the result
of the latest run.

## Contents

- [How the tests avoid touching the host](#how-the-tests-avoid-touching-the-host)
- [What the tests cover](#what-the-tests-cover)
- [What the tests can't cover](#what-the-tests-cant-cover)

## How the tests avoid touching the host

Everything WANabee does to a host goes through one narrow interface in `src/engine.rs`, the
`Host` trait. It has five operations: run a command (`tc`, `ip`, `ethtool`, `haproxy`,
`systemctl`), check that an interface exists, list an interface's addresses, check that HAProxy
has loaded WANabee's configuration file, and list the TCP ports something is listening on.

The real program uses `System`, which runs the commands. The tests use `Fake` instead, which
runs nothing. It records every command WANabee would have run, returns canned output (for example
`ethtool -k` and `tc -s` listings), and can be told to fail. A test can make any command fail,
make HAProxy reject its configuration, pretend HAProxy or `wanabee-tune` isn't running, or
pretend a port is already in use. Each
test gets its own empty temporary folder for the state file, conditions log and HAProxy
configuration, so tests can't affect each other or the real `/var/lib/wanabee`.

A test then checks two things: the commands WANabee asked for, in order, and the state it left
behind. For example, `failed_build_rolls_back_to_the_previous_tree` makes one `tc` command fail
partway through an apply, then checks that WANabee rebuilt the previous tree and that the state
file still describes it.

The continuous-compensation controller is tested the same way, with `FakeSampler` supplying
made-up round-trip samples, and the tests call each control step directly instead of waiting
2 seconds between them. That lets a test feed in a step change on the real path and check, in
milliseconds, how the controller settles over what would be minutes.

The web GUI's request handler is called directly with made-up requests, so its tests need no
browser and no network. Sign-in uses a stand-in password check (user `alice`, password `pw`)
instead of PAM.

## What the tests cover

| Area | File | Tests | What they check |
|---|---|---|---|
| Engine | `src/engine.rs` | 26 | Apply and clear build, write, reload and record in the right order; rollback when `tc` or HAProxy fails; HAProxy and `wanabee-tune` started for this boot only and stopped by the last clear; NIC offloads turned off and restored; the lock; checks before apply (interface, frontend address, a port already listening or configured in `haproxy.cfg`); UDP refused in proxy mode; the state file, including one written by the old Python version |
| Controller | `src/controller.rs` | 18 | Sample windows and percentiles, rejecting spikes; smoothing; deadband and slew limit; settling on a step without overshoot; no changes on a steady network; a silent leg held and reported; a failed change restored |
| Web GUI | `src/web.rs` | 10 | Every API call needs a signed-in session; sign-in, cookie and sign-out; dry runs, including UDP; profiles chosen by name only, never by path; error pages for browsers and JSON for the API; HTTP on the HTTPS port redirected; a request must arrive within 20 s; a stalled client can't block others (over real TLS on the loopback address) |
| Sign-in | `src/auth.rs` | 7 | Correct and wrong passwords; sudo rights required; root refused before its password is checked; lockout after repeated failures; session IDs; user name rules; PAM with an unknown service fails safely (calls the real PAM library) |
| Compensation | `src/compensate.rs` | 6 | The delay, jitter and loss equations; the one-way split and placement; floors and warnings when the real path exceeds the target; queue limits |
| Profiles | `src/profile.rs`, `src/yaml.rs` | 9 | Every shipped profile loads; inheritance; loss forms; the clipping warning; saved profiles load back unchanged; profile names are safe file names; delete removes only files in the profiles folder; the YAML reader rejects what it doesn't understand |
| tc commands | `src/tc.rs` | 6 | The HTB and netem tree; netem arguments that avoid its traps; jitter kept in order; `tc qdisc change` restates every parameter; client allow lists; UDP and TCP+UDP filters |
| Probing | `src/probe.rs`, `src/stats.rs` | 5 | Host and port parsing; timing a TCP connection to a local listener; giving up on a silent backend after 10 tries; ping output; percentiles |
| Other | `src/binding.rs`, `src/cli.rs`, `src/haproxy.rs`, `src/validate.rs`, `src/service.rs`, `src/units.rs`, `src/clock.rs`, `src/lib.rs` | 14 | Client lists, protocols (and older state files being TCP), compensation notes, the `-p`/`-l` mode switch, HAProxy configuration, HAProxy version check, systemd notification, units and number formatting |

The tests are in the same file as the code they test, in a `mod tests` block at the end.

## What the tests can't cover

The fake host shows what WANabee asks the kernel and HAProxy to do, not what they actually do.
These need a real Linux host, with root, and are checked by hand on a lab VM:

- the delay, jitter, loss and rate delivered through an emulation, measured from a client
- compensation against a real path, including a step change while running
- HAProxy really loading and reloading WANabee's configuration
- NIC offloads on real and virtual network cards
- PAM sign-in with real accounts, and the installer and uninstaller

[Troubleshooting](troubleshooting.md) describes how to check delivered conditions yourself.
