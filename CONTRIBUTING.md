# Contributing to WANabee™

Thank you for helping. WANabee is in public beta, so bug reports from real use are the most
valuable contribution of all.

## Reporting a bug

Open an issue using the **Bug report** template, and include:

- `wanabee --version`
- the Linux distribution and version, and whether it's a VM (which hypervisor or cloud)
- the output of `sudo wanabee validate` and `wanabee status`
- the exact command, or the GUI steps, and what you expected to happen

Leave out anything private: replace real addresses, host names and user names with placeholders
(for example `192.0.2.10` for a host and `198.51.100.20` for a backend).

Security problems are different: please don't open a public issue. See [SECURITY.md](SECURITY.md).

## Suggesting a feature or a profile

Open an issue using the **Feature request** template. For a new profile, say what network it
models and where its figures come from (a measurement, a published statistic or a standard): the
shipped profiles all cite theirs.

## Changing the code

WANabee doesn't take pull requests. If you have a fix or an improvement in mind, open an issue
describing it, and include a patch or the relevant lines if you have them.

To build and test your own copy:

```sh
cargo build --release
cargo test
cargo clippy --all-targets
```

Rust 1.89 or later. The tests run as an ordinary user and never change the machine's network
settings; [docs/testing.md](docs/testing.md) explains how. The programs themselves only run on
Linux.

### Conventions

- Every source file starts with the copyright and `SPDX-License-Identifier: MIT` lines.
- Messages to users say what happened and what to do, in plain words.
- The CLI and the web GUI stay in step: anything one can do, the other can too, and the GUI shows
  the matching command.
- No emulation, or anything WANabee starts or writes to run one, may survive a reboot, and it never edits `/etc/haproxy/haproxy.cfg`.

By contributing, you agree that your contribution is licensed under the MIT License, the same as
the rest of the project.
