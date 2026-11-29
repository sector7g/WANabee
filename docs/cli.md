# Command line

```
wanabee <command> [options]
```

Commands that change the host (`apply`, `clear`) need `sudo`. The rest can run as any user;
`validate` gives the fullest answers with `sudo`. `wanabee --help` prints a summary, and
`wanabee --version` the version.

The addresses and ports in the examples are only illustrations; use your own. The examples assume
the WANabee™ host's address is `192.0.2.10`, the backend is `198.51.100.20:443`, and the client
network is `203.0.113.0/24`. (They are documentation ranges, reserved so they never belong to a
real network.)

## Contents

- [profiles](#profiles), [show](#show): what can be emulated
- [validate](#validate): is this host ready?
- [baseline](#baseline): measure the real path
- [apply](#apply): start or change an emulation
- [render](#render): print what an emulation would set up
- [status](#status), [log](#log): what is running, and what happened
- [clear](#clear): remove emulations
- [Values and units](#values-and-units)

## profiles

```
wanabee profiles
```

Lists every profile in the profiles folder (`/etc/wanabee/profiles`, or `$WANABEE_PROFILES`)
with its description and its settings for each direction (↓ toward the client, ↑ from it).
Files that don't load are listed with the reason.

<p align="center">
  <img src="images/cli-profiles.png" alt="wanabee profiles output: each profile name and description, with its delay, jitter, rate and loss in each direction" width="760">
</p>

## show

```
wanabee show <profile> [--json]
```

Prints one profile in full, including the file it came from. `--json` prints it as JSON.

## validate

```
wanabee validate [--iface IF]
wanabee validate <file>...
```

The first form checks that this host is ready: the tools and kernel modules, the HAProxy version,
the profiles folder, that nothing WANabee-related is enabled at boot, the interface (by default
the one with the default route; `--iface` picks another) and its offload settings, the platform
(cloud VMs measure noisier baselines), and CPU steal (high steal distorts netem timing). Each line
is `ok`, `warn` or `fail`.

The second form checks profile files instead, without installing them: each is parsed and
checked as `apply` would, and any warnings are printed.

## baseline

```
wanabee baseline [--backend HOST:PORT] [--samples N]
```

Measures the real path from this host to `HOST:PORT` by timing TCP connections (50 by default),
and prints the median round trip, the jitter (standard deviation) and the loss observed. Nothing
is changed. If nothing answers after 10 attempts it stops and says so.

This is the same measurement `apply` makes for compensation.

## apply

```
sudo wanabee apply <profile> -p --frontend ADDRESS:PORT --backend HOST:PORT [options]
sudo wanabee apply <profile> -l --listener ADDRESS:PORT [--probe HOST:PORT] [--protocol tcp|udp|both] [options]
```

Starts an emulation, or replaces the one already on that port. `<profile>` is a profile's name,
or the path to a profile file. The first option after the profile chooses the mode:

| Mode | Switch | Required | Meaning |
|---|---|---|---|
| Proxy | `-p` or `--proxy` | `--frontend ADDRESS:PORT`, `--backend HOST:PORT` | WANabee creates an HAProxy TCP frontend on `ADDRESS:PORT` (an address of this host) and proxies it to the backend. Clients connect to the frontend. |
| Local listener | `-l` or `--local` | `--listener ADDRESS:PORT` | No proxy. The service already listening on this host at `ADDRESS:PORT` is impaired in place, over TCP, UDP or both (`--protocol`). |

Either way, the interface emulated on is the one that has `ADDRESS`. Proxy mode needs HAProxy 2.4 or
later; without it, `-p` stops with the reason, and `-l` still works. `--frontend` and `--backend`
can't be used with `-l`, and `--listener`, `--probe` and `--protocol` can't be used with `-p`.

Examples, assuming the WANabee host is `192.0.2.10`, the backend is `198.51.100.20:443` and the
client network is `203.0.113.0/24` (replace them with your own):

```sh
# a web server behind an emulated transatlantic link
sudo wanabee apply transatlantic-mpls -p --frontend 192.0.2.10:8443 --backend 198.51.100.20:443

# 80 ms round trip, for one client network only
sudo wanabee apply rtt-80 -p --frontend 192.0.2.10:8443 --backend 198.51.100.20:443 --client 203.0.113.0/24

# this host's SSH as if over a poor LTE link
sudo wanabee apply lte-poor -l --listener 192.0.2.10:22

# a UDP media stream from this host on port 5004, as if over a poor LTE link
sudo wanabee apply lte-poor -l --listener 192.0.2.10:5004 --protocol udp

# preview, changing nothing
sudo wanabee apply satellite-geo -p --frontend 192.0.2.10:8443 --backend 198.51.100.20:443 --dry-run
```

### Options

| Option | Default | Meaning |
|---|---|---|
| `--compensate continuous\|once\|off` | `continuous` | How to account for the real path: keep measuring and adjusting while running (`wanabee-tune`), measure once now, or not at all. See [Compensation](compensation.md). |
| `--probe HOST:PORT` | none | Local mode only: a host and TCP port beyond this one to measure the real path to. Without it, local mode isn't compensated. |
| `--protocol tcp\|udp\|both` | `tcp` | Local mode only: the traffic to the port that's emulated. Proxy mode is always TCP, since HAProxy proxies TCP. |
| `--client ADDRESS\|CIDR` | anyone | Only this client address or block gets through to the port; tc drops everyone else's packets to it. IPv4 or IPv6. |
| `--placement split\|ingress\|egress` | the profile's (usually `split`) | Where the delay goes: half each way, all on traffic from the client, or all on traffic to the client. The round trip is the same. |
| `--samples N` | `50` | TCP connections timed for the baseline. |
| `--baseline-rtt TIME` | | Enter the real path's round trip instead of measuring it (manual compensation, applied once). |
| `--baseline-jitter TIME` | `0` | With `--baseline-rtt`: the real path's jitter (standard deviation). |
| `--baseline-down TIME`, `--baseline-up TIME` | half the round trip | With `--baseline-rtt`: the one-way delays, if they aren't equal. |
| `--baseline-loss PCT` | `0` | Loss already on the real path, combined with the profile's random loss as independent drops (see [Loss](compensation.md#loss)). Measured loss is never subtracted on its own; this is the only way to account for it. |
| `--strict` | | Refuse to apply if there are any warnings. |
| `--dry-run` | | Print the emulation, the exact `tc` commands and the HAProxy configuration, and change nothing. Doesn't need `sudo` and doesn't measure. |

### What apply does

1. Loads the profile and checks the options; the address must belong to this host.
   In proxy mode the frontend's port must also be free. If something already listens on it, apply
   refuses. If `/etc/haproxy/haproxy.cfg` has a frontend on that port that isn't listening, apply
   goes ahead with a warning.
2. Measures the real path (unless compensation is off or manual), then works out what netem must
   add so the client sees the profile's values.
3. Rebuilds the tc rules for every active emulation, writes WANabee's HAProxy frontends and makes
   HAProxy load them, and starts HAProxy and `wanabee-tune` if they're needed and not running.
4. Turns off NIC offloads that would distort rate limiting and loss (remembering their previous
   settings for `clear`).
5. Prints the result, including any warnings, and records it in the conditions log.

If any step fails, the previous state is restored.

On a terminal, a successful apply also shows the WANabee banner. Scripts, and anything else that
isn't a terminal, get the plain result only.

<p align="center">
  <img src="images/cli-apply.png" alt="wanabee apply output: the path measurement, the WANabee bee and wordmark in ASCII art, then the target, baseline and applied delay and jitter" width="760">
</p>

## render

```
wanabee render <profile> -p --frontend ADDRESS:PORT --backend HOST:PORT [--rtt TIME [--jitter TIME] [--loss PCT]] [--compensate once|off]
wanabee render <profile> -l --listener ADDRESS:PORT [...]
```

Prints the `tc` commands and the HAProxy configuration for this one emulation on its own,
ignoring anything already running. `--rtt`, `--jitter` and `--loss` preview compensation for a
real path with those values. Useful for reviewing or for building the same setup elsewhere.

## status

```
wanabee status [--watch]
```

Lists the running emulations: port, profile, mode, frontend and backend (or listener), target and
applied values per direction, compensation, the measured baseline, packet counters and warnings.
`--watch` redraws it every 2 seconds until Ctrl+C.

<p align="center">
  <img src="images/cli-status.png" alt="wanabee status output: target, baseline and applied delay and jitter for two emulations, with packet counters" width="760">
</p>

## log

```
wanabee log [--port N] [-n N]
```

Prints the last `N` (default 50) records of the conditions log, `/var/lib/wanabee/conditions.log`:
every apply and clear (with who did it), and every baseline measurement and adjustment made by
continuous compensation. `--port` shows one emulation's records. The file itself is JSON Lines,
one record per line.

## clear

```
sudo wanabee clear [--port N]
```

Removes the emulation on port `N`, or every emulation. When the last one goes, WANabee restores
the NIC offload settings it changed, stops `wanabee-tune` and stops HAProxy if WANabee started
it. On a terminal it shows a spinner with the seconds so far while it works.

## Values and units

| Kind | Examples | Notes |
|---|---|---|
| Time | `40ms`, `40`, `900us`, `1.5s` | No unit means milliseconds. |
| Rate | `50mbit`, `768kbit`, `1gbit` | Bits per second. `bps`, `kbps`, `mbps`, `gbps` are bytes per second, as in `tc`. |
| Percent | `0.5%`, `0.5` | 0 to 100. |
| Address | `192.0.2.10:8443`, `[2001:db8::10]:8443` | Example addresses only. IPv6 goes in brackets. `--backend` and `--probe` also take host names. |
