<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/wanabee-logo-dark.svg">
    <img src="docs/images/wanabee-logo.svg" alt="WANabee" width="440">
  </picture>
</h1>

<p align="center">
  <a href="https://github.com/sector7g/WANabee/actions/workflows/tests.yml"><img src="https://github.com/sector7g/WANabee/actions/workflows/tests.yml/badge.svg" alt="Tests"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
  <img src="https://img.shields.io/badge/rust-1.89%2B-orange" alt="Rust 1.89 or later">
  <img src="https://img.shields.io/badge/platform-Linux-lightgrey" alt="Platform: Linux">

  <img src="https://img.shields.io/badge/Built_with-Claude-D97757?logo=claude&logoColor=white" alt="Built with Claude">
  
</p>

<p align="center">
  <b>Make any service on your lab network behave as if it were across an ocean,<br>
  on a congested mobile link or behind a satellite.</b><br>
  WAN emulation for TCP and UDP, accurate to the target, free and open source.
</p>

<p align="center">
  <img src="docs/images/gui-emulations.png" alt="The WANabee web GUI with two running emulations, one opened to show its path, delay, jitter and counters" width="900">
</p>

> **Beta.** WANabee™ is in public beta (0.x). The command line, the web GUI and the profile format
> may still change between releases. Run it on a test or lab host, not on a production system.

## Contents

- [Why WANabee](#why-wanabee)
- [Baseline compensation](#baseline-compensation)
- [Two ways to emulate](#two-ways-to-emulate)
- [Quick start](#quick-start)
- [The web GUI](#the-web-gui)
- [How it compares](#how-it-compares)
- [Documentation](#documentation)
- [Building, contributing and license](#building-contributing-and-license)

## Why WANabee

- **Accurate to the target.** WANabee measures the network your lab already has and adds only the
  difference, then keeps adjusting while the emulation runs. Clients get what the profile says,
  not the profile plus your LAN.
- **No appliance, no recabling, no change requests.** WANabee runs on any Linux host as a TCP
  proxy, or on the server itself. Your network stays exactly as it is.
- **Real packets, handled by the Linux kernel.** The kernel's own traffic control (`tc` and
  `netem`) delays, drops and rate-limits real packets, so TCP and your application recover just
  as they would on a real WAN. No packet passes through WANabee's own code.
- **TCP and UDP.** Web applications, databases and file transfers through the proxy; streams,
  voice and video on the server itself.
- **30 ready-made profiles**, from home fiber, 5G and Wi-Fi to GEO satellite, NB-IoT and the
  limits of ITU-T Y.1541, each citing where its figures come from. Or write your own.
- **A command line and a web GUI with the same powers.** Every GUI action shows the exact command
  it runs, so anything you click can be scripted.
- **Safe by design.** Written in Rust. Nothing is enabled at boot, a reboot returns the host to
  how it was, the GUI signs in only administrators (never root), and WANabee never edits your
  HAProxy configuration.
- **Free.** MIT licensed. Commercial emulators [list at tens of thousands of dollars](docs/comparison.md).

## Baseline compensation

Existing LANs already have degrees of latency and jitter, and in certain cases (such as highly
virtualized networks and Wi-Fi) they may be fairly high. Without compensation, test clients
encounter the profile's values plus those of the underlying LAN. However, and unlike other
emulators, WANabee compensates by measuring and offsetting actual LAN conditions to maximize the
accuracy of emulated conditions and, therefore, test validity.

<p align="center">
  <img src="docs/images/compensation.svg" alt="Without compensation, a 10 ms profile on a path that already has 3 ms gives clients 13 ms. With it, WANabee adds only 7 ms. Continuous compensation samples, summarizes, smooths, solves and steps netem in a loop." width="900">
</p>

Delay, jitter and loss each combine differently, so each has its own equation.
[Compensation](docs/compensation.md) explains them for non-mathematicians, with worked examples,
and [See it work](docs/see-it-work.md) shows continuous compensation in action, using a second
WANabee as a real network that changes on command.

## Two ways to emulate

<p align="center">
  <img src="docs/images/modes.svg" alt="Proxy mode: clients connect to an HAProxy frontend on the WANabee host, which forwards to the backend. Standalone mode: WANabee runs on the server and impairs a service already listening there, over TCP, UDP or both." width="900">
</p>

- **Proxy mode (`-p`)** puts WANabee between your clients and an existing server. WANabee creates
  an HAProxy frontend in TCP mode; clients connect to it instead of the server.
- **Standalone, or local mode (`-l`)**, runs WANabee on the server itself and impairs a service
  that's already listening there. Nothing changes for the clients. This mode handles UDP too.

Either way, only the ports you emulate are touched. SSH, the GUI and all other traffic on the same
interface go through untouched, so one network interface is enough.

## Quick start

You need an x86_64 Linux host with systemd and glibc 2.35 or later (Debian 12+, Ubuntu 22.04+).
WANabee is tested on Debian 13 with HAProxy 3.0. [Installation](docs/installation.md) lists the
packages it needs, and `install.sh` checks for all of them.

Download the `.tar.gz` file from the [latest release](https://github.com/sector7g/WANabee/releases/latest)
to the host, then:

```sh
tar xzf wanabee-*-x86_64-linux.tar.gz && cd wanabee-*/
sudo ./install.sh          # checks prerequisites and installs; enables nothing at boot
wanabee validate           # is this host ready?
wanabee profiles           # what can be emulated
```

The addresses and ports below are only examples. They assume the WANabee host is `192.0.2.10`,
the server (the backend) is `198.51.100.20:443`, and clients will use port `8443`.

**Put a transatlantic link in front of a web server:**

```sh
sudo wanabee apply transatlantic-mpls -p --frontend 192.0.2.10:8443 --backend 198.51.100.20:443
```

WANabee measures the real path to the backend, works out what to add on top of it, and confirms:

<p align="center">
  <img src="docs/images/cli-apply.png" alt="wanabee apply output: the path measurement, the WANabee bee and wordmark in ASCII art, then the target, baseline and applied delay and jitter" width="760">
</p>

Clients now connect to `192.0.2.10:8443` and reach the server with an 80 ms round trip, jitter, a
50/20 Mbit/s rate limit and bursty loss.

**Or emulate a poor LTE link for a UDP stream served from this host,** with no proxy:

```sh
sudo wanabee apply lte-poor -l --listener 192.0.2.10:5004 --protocol udp
```

`wanabee status` shows each emulation's target, the real path WANabee measured, and what it
applied to make up the difference. `sudo wanabee clear` removes every emulation (or one, with
`--port`), and a reboot always does.

## The web GUI

`sudo systemctl start wanabee-web`, then open `https://<host>:8080/` and sign in with your own
Linux account that has sudo rights. Each emulation is a card. Adding or editing one shows a
preview of the path and the exact command Apply will run:

<p align="center">
  <img src="docs/images/gui-add.png" alt="Adding an emulation in the web GUI: path preview, profile and compensation settings, proxy configuration and the matching command line" width="900">
</p>

See [Web GUI](docs/web-gui.md) for the full tour.

## How it compares

- **WANem**, the best-known free emulator, has been abandoned for years.
- **Toxiproxy** is a good fit for developers' test suites, but it only works as its own TCP proxy,
  impairing a byte stream. It can't lose, reorder or corrupt real packets, it can't handle UDP,
  and it can't compensate for the real network. In WANabee the proxy is optional.
- **Commercial emulators** win on 100-gigabit line rates and scripted scenarios, at list prices
  from about &#36;34,000 to over &#36;160,000, when the price is published at all.

[Comparison](docs/comparison.md) has the details and sources.

## Documentation

The full manual is in [`docs/`](docs) and is published as a website, with navigation, search and
rendered equations, at **[sector7g.github.io/WANabee](https://sector7g.github.io/WANabee/)**.

| | |
|---|---|
| [Installation](docs/installation.md) | Prerequisites, installing, upgrading, uninstalling, files and paths |
| [How it works](docs/how-it-works.md) | The two modes, the packet path through tc and netem, HAProxy, safety |
| [Compensation](docs/compensation.md) | Measuring the real path and the equations behind it, explained step by step |
| [See it work](docs/see-it-work.md) | Watch continuous compensation track a changing network, using two WANabees |
| [Command line](docs/cli.md) | Every command and option |
| [Web GUI](docs/web-gui.md) | Starting it, signing in, emulations, tools, profiles |
| [Profiles](docs/profiles.md) | The 30 shipped profiles, writing your own, and bursty loss |
| [Comparison](docs/comparison.md) | WANabee next to WANem, Toxiproxy and commercial emulators |
| [FAQ](docs/faq.md) | HAProxy, UDP, IPv6, overhead, hypervisors, containers and more |
| [Troubleshooting](docs/troubleshooting.md) | Validation, error messages, warnings, accuracy |
| [Testing](docs/testing.md) | The 101 automated tests: how they work and what they cover |

## Building, contributing and license

```sh
cargo build --release    # target/release/wanabee, wanabee-tune, wanabee-web
cargo test
```

Rust 1.89 or later; the programs run on Linux only. Bug reports and ideas are welcome, see
[CONTRIBUTING.md](CONTRIBUTING.md). To report a security problem privately, see
[SECURITY.md](SECURITY.md).

© 2026 Gregory Butler & Sector 7G Consulting LLC. MIT License; see [LICENSE](LICENSE).
WANabee™ is a trademark of Sector 7G Consulting LLC.

Third-party components and their licenses are listed in [NOTICE](NOTICE).
