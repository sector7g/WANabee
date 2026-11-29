# How it works

WANabee™ is three programs built from one Rust library:

- **`wanabee`**: the command line. Every change goes through it, or through the same library code
  in the GUI.
- **`wanabee-tune`**: continuous compensation. Runs as a service only while an emulation uses it.
- **`wanabee-web`**: the optional web GUI, a small HTTPS server that calls the library directly.

The work itself is done by the Linux kernel's traffic control (`tc`, with the `netem` queueing
discipline) and, in proxy mode, HAProxy. WANabee works out what to ask them for, sets it up,
watches it, and takes it down again. No packet passes through WANabee's own code.

## Contents

- [The two modes](#the-two-modes)
- [The packet path](#the-packet-path)
    - [netem details WANabee takes care of](#netem-details-wanabee-takes-care-of)
    - [Sizing the queue](#sizing-the-queue)
    - [Keeping jitter below a third of the delay](#keeping-jitter-below-a-third-of-the-delay)
- [HAProxy](#haproxy)
- [Compensation](#compensation)
- [State and safety](#state-and-safety)

## The two modes

<p align="center">
  <img src="images/modes.svg" alt="Proxy mode: clients connect to an HAProxy frontend on the WANabee host, which forwards to the backend; netem impairs the clients' side and WANabee measures the path to the backend. Standalone mode: WANabee runs on the server and impairs a service already listening there, over TCP, UDP or both, measuring the path to an optional probe host." width="900">
</p>

| | Proxy mode (`-p`) | Standalone, or local mode (`-l`) |
|---|---|---|
| Where WANabee runs | A host between the clients and the server | The server itself |
| What changes for clients | They connect to the frontend instead of the server | Nothing |
| What's emulated | Clients ⇄ frontend | Clients ⇄ the service |
| Protocols | TCP (HAProxy proxies TCP) | TCP, UDP or both (`--protocol`) |
| What compensation measures | WANabee host ⇄ backend | Server ⇄ the `--probe` host, if given |
| Needs HAProxy | Yes, 2.4 or later | No |

In proxy mode, HAProxy forwards each connection to the backend. The frontend-to-backend side is
ordinary traffic and isn't emulated. Its own delay and jitter are what compensation measures and
subtracts, so clients get the profile's figures end to end.

## The packet path

<p align="center">
  <img src="images/tc-path.svg" alt="Outgoing packets are sorted by source port: emulated ports go through their own netem queue, everything else through an untouched default class. Incoming packets are sorted by destination port: emulated ports are redirected through ifb0 and its netem queues, other clients of a restricted port are dropped, and everything else passes untouched." width="900">
</p>

Each emulation is identified by its **port** on an **interface** (the one that has the frontend
or listener address).

- **Toward the client (↓)**: the interface's root queue is an HTB tree. Its default class is
  unshaped, so traffic WANabee isn't emulating (SSH, the GUI, everything else) is untouched. Each
  emulation gets its own class with a netem queue, selected by a filter on *source* port =
  the emulation's port.
- **From the client (↑)**: Linux can only shape outgoing traffic, so an ingress filter on
  *destination* port = the emulation's port redirects incoming packets to an intermediate device,
  `ifb0`, which has its own HTB tree and netem queue per emulation.
- **Protocols**: the filters match TCP, or in local mode UDP or both, as `--protocol` says.
- **Clients**: with `--client`, the redirect filter also matches the client address or block,
  and a lower-priority filter drops that port's traffic from anyone else.

<p align="center">
  <img src="images/layers.svg" alt="Where WANabee works in the seven network layers. Layers 5 to 7 are untouched. At layer 4, filters match the TCP or UDP port, and in proxy mode HAProxy relays TCP. At layer 3, an optional filter matches the client's address. At layer 2, netem delays, drops, limits, duplicates, corrupts and reorders the selected frames. Layer 1 is unchanged." width="900">
</p>

netem works at the link layer, on the frames queued for and arriving at the interface, and on
its own it would impair every one of them, whatever their address or port. WANabee narrows it
on purpose. Matching is by port on the interface (and, with `--client`, by client address), so
an emulation affects only the traffic under test, and SSH, the GUI and everything else stay
responsive. Everything on that port on that interface is emulated, for the protocols the
emulation covers.

The whole tc configuration is rebuilt from the list of active emulations on every `apply` and
`clear`, so adding, changing and removing an emulation are the same operation, and a failed step
restores the previous configuration.

### netem details WANabee takes care of

netem is powerful but has sharp edges. WANabee handles these so profiles mean what they say.

- **Queue length**: netem holds delayed packets in a queue, and by default the queue takes only
  1000 packets. On a fast or long link that isn't enough, and the extra packets are silently
  dropped. WANabee sizes each queue for its link; see [Sizing the queue](#sizing-the-queue).
- **Ordering**: jitter gives each packet its own random delay, so a later packet can overtake an
  earlier one. Real paths rarely reorder packets like that. Unless a profile sets
  `reorder_on_jitter: true`, WANabee keeps them in order.
- **Jitter distribution**: unless told otherwise, netem spreads delay evenly across a range
  (a uniform distribution), which isn't how real delay varies. WANabee always names a
  distribution, normal by default.
- **Bursty loss** uses netem's Gilbert-Elliott model, not its older correlation option, which
  doesn't produce the loss it suggests. [Profiles](profiles.md#bursty-loss-gilbert-elliott)
  explains the model.
- **Clipping**: netem can't delay a packet by less than zero, so too much jitter for the delay
  distorts both. WANabee warns when that happens; see
  [Keeping jitter below a third of the delay](#keeping-jitter-below-a-third-of-the-delay).
- **NIC offloads**: TSO, GSO, GRO and LRO let the network card merge packets into large
  segments, which makes rate limiting and loss inexact. WANabee turns on-but-changeable ones off
  for the interface on the first apply, and back on after the last clear.

### Sizing the queue

**The idea.** A delayed packet has to wait somewhere, and netem keeps it in a queue until its
time is up. How many packets are waiting at once depends on how fast they arrive and how long
each one waits. A 50 Mbit/s link that holds every packet for 40 ms always has about 40 ms worth
of traffic waiting. This amount is called the **bandwidth-delay product** (BDP), the rate
multiplied by the time. If the queue is shorter than that, netem has nowhere to put new packets
and drops them, which looks like loss the profile never asked for.

**The equation.** With $R$ the link's rate in bits per second, $d$ the delay applied in one
direction and $\sigma$ the jitter, both in seconds:

$$
\mathrm{BDP} = \frac{R}{8}\,(d + 3\sigma)
$$

- $R / 8$ turns bits per second into bytes per second.
- $d + 3\sigma$ is the longest a packet is likely to wait. With normally distributed jitter,
  hardly any packet (about 1 in 700) gets more than three times the jitter above the average
  delay.
- If the profile sets no rate, WANabee uses 10 Gbit/s, the most the link could carry.

The queue limit is then counted in packets of 1500 bytes, the usual largest Ethernet packet:

$$
\mathrm{limit} = \min\!\left(500\,000,\ \max\!\left(1000,\ \left\lceil \frac{2\,\mathrm{BDP}}{1500} \right\rceil\right)\right)
$$

- $2\,\mathrm{BDP}$ leaves room for bursts, when packets arrive faster than average for a moment.
- Dividing by 1500 turns bytes into packets, and $\lceil\ \rceil$ rounds up to a whole packet.
- $\max(1000, \ldots)$ never goes below netem's own default.
- $\min(500\,000, \ldots)$ caps the queue so a very fast, very long link can't use unlimited memory.

**Examples.** The `transatlantic-mpls` profile toward the client is 50 Mbit/s, 40 ms and 4 ms.
That's $6\,250\,000 \times 0.052 = 325\,000$ bytes, or 434 packets with headroom, so the queue
stays at the default 1000. A 1 Gbit/s link with 300 ms of delay and 20 ms of jitter is
$125\,000\,000 \times 0.36 = 45$ MB, which needs a queue of 60 000 packets.

### Keeping jitter below a third of the delay

**The idea.** netem gives each packet a random delay around the average, spread out by the
jitter. Some packets get more than the average and some get less. If the jitter is large next to
the delay, some of the random draws come out below zero. A packet can't arrive before it was
sent, so netem treats those as zero. The packets that should have been fastest all end up at
zero, which pushes the average delay up and squeezes the spread smaller than the profile asked for.

**The rule.** WANabee warns about any direction where

$$
d < 3\sigma
$$

that is, where the delay $d$ is less than three times the jitter $\sigma$. As above, hardly any
draw falls more than three times the jitter below the average, so when the delay is at least
that large, almost no packet is clipped. For example, 60 ms of delay with 15 ms of jitter is
fine ($3 \times 15 = 45$), but 60 ms with 25 ms of jitter would be clipped often.

## HAProxy

WANabee never edits HAProxy's own configuration. Instead it writes its frontends to
`/run/wanabee/haproxy.cfg`, one TCP-mode frontend and backend per proxied emulation, and adds a
systemd drop-in (`/run/systemd/system/haproxy.service.d/wanabee.conf`) that makes HAProxy load
that file alongside `/etc/haproxy/haproxy.cfg`.

- Before anything changes, the frontend's port is checked. If something already listens on it,
  `apply` refuses. If `/etc/haproxy/haproxy.cfg` has a frontend on that port that isn't listening,
  `apply` goes ahead with a warning.
- The file is checked with `haproxy -c` before it's used.
- Connection timeouts scale with the profile, to at least ten times the worst-case round trip, with
  floors of 30 s to connect and 300 s idle, so slow profiles like satellite don't time out.
- If HAProxy isn't running, `apply` starts it for this boot only, and the last `clear` stops it.
  If it was already running, the first emulation restarts it so it loads WANabee's file too, which
  drops the connections open at that moment. Later changes are graceful reloads, and WANabee
  leaves it running.

## Compensation

A profile describes what clients should experience end to end. WANabee measures what the real
path already contributes and asks netem for only the difference, and by default keeps doing so
while the emulation runs. [Compensation](compensation.md) explains how, with each equation worked
through.

## State and safety

- **State**: the running emulations are kept in `/run/wanabee/state.json`. Commands and
  `wanabee-tune` take a lock (`/run/wanabee/.lock`) before changing anything, so the CLI, the GUI
  and the controller never interfere. `wanabee-tune` skips a step rather than wait when a change
  is in progress.
- **Nothing persists**: state, the HAProxy file and the drop-in are in `/run`, tc rules vanish
  with a reboot, and no WANabee service is enabled at boot. After a reboot the host is as it was
  before WANabee was used.
- **The conditions log** (`/var/lib/wanabee/conditions.log`, JSON Lines) is the one thing kept: who
  applied or cleared what and when, every baseline, and every adjustment.
