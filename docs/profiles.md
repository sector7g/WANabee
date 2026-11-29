# Profiles

A profile describes the network to emulate: what happens to packets in each direction. Every
emulation uses one. Profiles are plain YAML files in `/etc/wanabee/profiles` (or the folder in
`$WANABEE_PROFILES`), one per file; nothing is built into the programs.

- `wanabee profiles` lists them, `wanabee show <name>` prints one, and
  `wanabee validate <file>` checks a file before you install it. `apply` also accepts a path to
  a profile file instead of a name.
- In the GUI, ⚙ › Profiles lists, checks, edits, creates and deletes them, and an emulation's
  **Advanced** view edits every setting and saves it as a profile.
- `install.sh` never overwrites a profile you have changed. Pristine copies of the shipped
  profiles are kept in `/etc/wanabee/profiles/default`; copy one back up a folder to restore it.

Changing or deleting a profile doesn't affect emulations already running from it: they keep the
values they were applied with until they're applied again.

## Contents

- [Shipped profiles](#shipped-profiles)
    - [Reference](#reference)
    - [Home and office access](#home-and-office-access)
    - [Wi-Fi](#wi-fi)
    - [Mobile](#mobile)
    - [IoT](#iot)
    - [Satellite](#satellite)
    - [Wide area](#wide-area)
    - [At the limit of a specification](#at-the-limit-of-a-specification)
- [Writing a profile](#writing-a-profile)
    - [Keys](#keys)
    - [Bursty loss (Gilbert-Elliott)](#bursty-loss-gilbert-elliott)
    - [Keeping it realistic](#keeping-it-realistic)
    - [The file format](#the-file-format)

## Shipped profiles

Round trip is the sum of both directions' delay. Jitter is a standard deviation per direction.
"Bursty" loss uses the Gilbert-Elliott model; the figure is its long-run average. Each file's
header comment says what it models and where its figures come from.

### Reference

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `lan-baseline` | 0 ms | — | — | — |
| `rtt-20` | 20 ms | — | — | — |
| `rtt-40` | 40 ms | — | — | — |
| `rtt-80` | 80 ms | — | — | — |
| `rtt-100` | 100 ms | — | — | — |

### Home and office access

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `fiber-home` | 16 ms | 1 ms | 500 Mbit/s | — |
| `cable-docsis` | 20 ms | 2 ms | 300 Mbit/s / 20 Mbit/s | 0.02% |
| `congested-dsl` | 90 ms | 15 ms | 6 Mbit/s / 768 kbit/s | ≈1%, bursty |
| `uplink-bufferbloat` | 160 ms | 40 ms | 100 Mbit/s / 5 Mbit/s | ↓ —, ↑ 0.5% |
| `vpn-home-office` | 60 ms | 5 ms | 100 Mbit/s / 20 Mbit/s | 0.1% |

### Wi-Fi

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `wifi-good` | 6 ms | 1 ms | 300 Mbit/s | — |
| `wifi-congested` | 24 ms | 4 ms | 20 Mbit/s | 1% |

### Mobile

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `5g-good` | 30 ms | 4 ms | 300 Mbit/s / 30 Mbit/s | 0.05% |
| `5g-fwa` | 56 ms | 8 ms | 200 Mbit/s / 20 Mbit/s | 0.1% |
| `lte-good` | 50 ms | 7 ms | 40 Mbit/s / 10 Mbit/s | 0.1% |
| `lte-poor` | 150 ms | 25 ms | 3 Mbit/s / 1 Mbit/s | ≈2%, bursty |
| `3g` | 220 ms | 35 ms | 1.5 Mbit/s / 500 kbit/s | ≈2%, bursty |
| `private-5g` | 8 ms | 1 ms | 100 Mbit/s | 0.001% |

### IoT

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `lte-m` | 300 ms | 50 ms | 300 kbit/s | 0.5% |
| `nb-iot` | 4000 ms | 600 ms | 60 kbit/s / 20 kbit/s | 1% |

### Satellite

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `satellite-leo` | 40 ms | 6 ms | 150 Mbit/s / 20 Mbit/s | ≈0.2%, bursty |
| `satellite-geo` | 680 ms | 20 ms | 50 Mbit/s / 4 Mbit/s | ≈0.5%, bursty |

### Wide area

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `metro-fiber` | 4 ms | 0.5 ms | 1 Gbit/s | — |
| `intra-europe` | 30 ms | 2 ms | 100 Mbit/s | 0.02% |
| `cross-country-us` | 70 ms | 3 ms | 100 Mbit/s | 0.02% |
| `transatlantic-mpls` | 80 ms | 4 ms | 50 Mbit/s / 20 Mbit/s | ≈0.1%, bursty |
| `transpacific` | 120 ms | 4 ms | 50 Mbit/s / 20 Mbit/s | ≈0.2%, bursty |

### At the limit of a specification

| Profile | Round trip | Jitter σ | Rate ↓ / ↑ | Loss |
|---|---|---|---|---|
| `itu-class0-limit` | 200 ms | 16 ms | — | 0.1% |
| `itu-class1-limit` | 800 ms | 16 ms | — | 0.1% |
| `cloud-gaming-limit` | 80 ms | 5 ms | 50 Mbit/s | 0.1% |

- **Reference** profiles isolate one thing: `lan-baseline` adds nothing (to measure the setup
  itself), and `rtt-*` add a fixed round trip with no jitter, rate limit or loss.
- `uplink-bufferbloat` is deliberately asymmetric: fine toward the client, 150 ms of queueing and
  some loss from it. This is what a saturated home uplink does to video calls.
- `nb-iot` adds seconds of delay at tens of kbit/s. Expect many protocols to time out: that is
  usually what testing with it is for.
- The **at the limit** profiles sit exactly at a specification's worst case. An application that
  fails there fails on networks that meet the specification:
  - `itu-class0-limit`: ITU-T Y.1541 QoS class 0 (VoIP, video conferencing): 100 ms mean one-way
    delay, 50 ms delay variation (99.9th percentile above the minimum), 0.1% loss.
  - `itu-class1-limit`: ITU-T Y.1541 class 1: 400 ms one way, otherwise the same.
  - `cloud-gaming-limit`: 80 ms round trip, the most NVIDIA allows for GeForce NOW.

## Writing a profile

A profile is a file named `<name>.yaml`. The simplest is a fixed delay:

```yaml
name: rtt-60
description: Latency only, 60 ms round trip (30 ms each way)
down:
  delay: 30ms
```

`up` defaults to the same as `down`. A fuller example, with different settings per direction:

```yaml
# Comments are allowed anywhere.
name: branch-office
description: Branch office over a busy VPN, about 70 ms round trip
down:                       # toward the client
  delay: 35ms
  jitter: 5ms
  distribution: paretonormal
  rate: 50mbit
  loss:
    model: gemodel
    p: 0.05%
    r: 25%
up:                         # from the client
  inherit: down             # start from down, then change what differs
  rate: 10mbit
options:
  placement: split
  reorder_on_jitter: false
```

### Keys

| Key | Default | Meaning |
|---|---|---|
| `name` | required | The profile's name, used to apply it: letters, digits, `.`, `_` and `-`, starting with a letter or digit. Keep the file name the same (`<name>.yaml`); the GUI saves files that way. |
| `description` | empty | One line, shown in lists and the GUI. |
| `down` | no impairment | Traffic toward the client. |
| `up` | `{inherit: down}` | Traffic from the client. `inherit: down` copies `down`, then applies the keys given beside it. |
| `options.placement` | `split` | Where delay and jitter go. `split`: as written, per direction. `ingress`: the whole round trip on traffic from the client. `egress`: on traffic toward it. Compensation follows the same choice. |
| `options.reorder_on_jitter` | `false` | Let jitter reorder packets, as netem does by default. WANabee™ keeps packets in order unless this is `true`, because real paths rarely reorder that much. |

Each direction (`down`, `up`) takes:

| Key | Default | Meaning |
|---|---|---|
| `delay` | `0` | Added one-way delay. |
| `jitter` | `0` | Delay variation: the standard deviation around `delay`. |
| `distribution` | `normal` | Shape of the jitter: `normal`, `pareto`, `paretonormal` (normal with a heavy tail; good for wireless) or `uniform`. |
| `rate` | none | Rate limit, e.g. `50mbit`, `768kbit`. |
| `loss` | none | `0.5%` for random loss, or a mapping: `{model: random, pct: 0.5%}`, or `{model: gemodel, p: P, r: R}` for bursty loss (below). |
| `duplicate` | `0` | Percentage of packets duplicated. |
| `corrupt` | `0` | Percentage of packets corrupted (a random bit flip). |
| `reorder` | `0` | Percentage of packets sent ahead of the others (needs `delay`). |

Units are as on the command line: times in `us`, `ms` (the default) or `s`; rates in `bit`,
`kbit`, `mbit`, `gbit` (or `bps`, `kbps`, `mbps`, `gbps` for bytes per second); percentages with
or without `%`.

### Bursty loss (Gilbert-Elliott)

**The idea.** Real links rarely lose single packets here and there. They lose them in clumps: a
burst of radio interference on Wi-Fi, a mobile signal fading for a moment, a congested router
dropping everything while its buffer is full. Random loss (`loss: 0.5%`) can't imitate that,
because it decides each packet separately, like flipping a coin. At 1% random loss, two packets
lost in a row happens only once in about 10 000 packets.

The difference matters for testing. TCP and media codecs recover easily from a single lost
packet, but a run of several in a row can stall a connection or break up a video call. Two links
with the same average loss can behave very differently depending on whether the losses are
spread out or bunched together.

**The model.** `model: gemodel` uses netem's Gilbert-Elliott model, which imagines the link as
being in one of two states:

- **good**: packets get through;
- **bad**: packets are lost.

Before each packet, the link may switch state, with two chances set by the profile:

- $p$ is the chance, on any one packet, of going from good to bad (a burst starts);
- $r$ is the chance, on any one packet, of going from bad back to good (the burst ends).

Both are percentages per packet. A small $p$ means bursts are rare, and a small $r$ means that
once a burst starts, it lasts.

<p align="center">
  <img src="images/gilbert-elliott.svg" alt="The Gilbert-Elliott model: a good state where packets get through and a bad state where they are lost. Each packet, the link moves from good to bad with chance p and back with chance r." width="640">
</p>

**How long a burst lasts.** While the link is bad, each packet has a chance $r$ of ending the
burst. It's like rolling a die until a six comes up: with a 1-in-6 chance each roll, it takes 6
rolls on average. In the same way, the average burst is $1/r$ packets long:

$$
B = \frac{1}{r}
$$

With $r = 25\%$ (one in four), bursts average 4 packets. Gaps between bursts follow the same rule,
averaging $1/p$ packets.

**The average loss.** Over a long run, the link settles into a steady balance, where it leaves
the good state as often as it leaves the bad one. It leaves good on a share $p$ of the packets
that arrive while it's good, and leaves bad on a share $r$ of the packets that arrive while it's
bad. For those to happen equally often, the time spent bad has to be $p / (p + r)$ of the total.
Every packet during that time is lost, so that's the average loss $L$:

$$
L = \frac{p}{p + r}
$$

**Example.** The example profile above uses $p = 0.05\%$ and $r = 25\%$. Bursts average
$1 / 0.25 = 4$ packets, gaps between them average $1 / 0.0005 = 2000$ packets, and the average
loss is $0.05 / (0.05 + 25) \approx 0.2\%$.

**Working backward.** You usually know the loss you want and roughly how bursty it should be,
not $p$ and $r$. To get an average loss $L$ in bursts of $B$ packets, turn the two equations
around:

$$
r = \frac{1}{B} \qquad p = \frac{L\,r}{1 - L}
$$

The first is the burst-length rule read the other way. The second comes from solving
$L = p / (p + r)$ for $p$. In these equations, $L$, $p$ and $r$ are fractions (1% = 0.01).

**Example.** For 1% loss in bursts of 4 packets, $r = 1/4 = 25\%$, and
$p = (0.01 \times 0.25) / 0.99 \approx 0.00253$, which is $0.253\%$.

**A common mistake.** $p$ looks like a loss rate, but it's the chance of a burst starting. Every
burst then loses several packets, so the average loss is usually much higher than $p$. For
example, `p: 0.5%` with `r: 30%` loses about 1.6% of packets, more than three times what $p$
suggests. `wanabee profiles` shows the resulting average next to every bursty profile, and the
GUI's Advanced view lets you enter the average and burst length and works out $p$ and $r$ for you.

Bursty loss isn't adjusted by [compensation](compensation.md#loss); the profile's $p$ and $r$
are applied as written.

### Keeping it realistic

- Keep `jitter` at most a third of `delay`, $\sigma \le d/3$. netem can't delay a packet by less
  than nothing, so larger jitter is clipped, and the delivered average and spread drift from what
  was asked. WANabee warns when a profile does this.
- Round trip is the sum of both directions. A "100 ms" link is usually 50 ms each way.
- Values are what the client should experience end to end. With compensation on, WANabee
  accounts for what the real path already contributes (see
  [Compensation](compensation.md)).

### The file format

Profile files use a small, strict subset of YAML: nested mappings of plain or quoted values,
comments, and one-line `{key: value}` mappings. Lists, anchors, multi-line strings and tabs are
rejected with the line number, rather than read in a way you didn't intend.
