# See it work

The best way to see continuous compensation is to give WANabee™ a real network that changes on
command. A second WANabee can be that network. WANabee **A** is the one being tested; its backend
is WANabee **B**, which plays the real network with compensation off, adding a fixed delay you
change partway through. A should notice each change and adjust, so the client's round trip comes
back to A's target within about a minute.

<p align="center">
  <img src="images/demo.svg" alt="A client connects to WANabee A, which targets an 80 ms round trip and uses WANabee B as its backend. B plays the real network, adding 20 ms, then 40 ms, then 20 ms. A measures B and adjusts what it adds from 60 ms to 40 ms and back, so the client's round trip returns to 80 ms after each change. The chart is an illustration, not a measurement." width="900">
</p>

## Contents

- [What you need](#what-you-need)
- [Set up the real network (B)](#set-up-the-real-network-b)
- [Set up the emulation under test (A)](#set-up-the-emulation-under-test-a)
- [Measure what the client gets](#measure-what-the-client-gets)
- [Change the real network](#change-the-real-network)
- [Try it with jitter](#try-it-with-jitter)
- [Things to know](#things-to-know)
- [Clean up](#clean-up)

## What you need

- Two Linux hosts or VMs with WANabee installed, A and B. Each needs its own network interface,
  so they can't be the same machine.
- A server for B to forward to, such as any web server.
- A client that can reach A, with `curl`.

The addresses below are only examples. They assume A is `192.0.2.10`, B is `192.0.2.30`, and the
web server is `198.51.100.20:443`. Replace them with your own.

## Set up the real network (B)

On B, put a 20 ms round trip in front of the web server. `--compensate off` makes B add exactly
20 ms, since it's playing the network rather than measuring one:

```sh
sudo wanabee apply rtt-20 -p --frontend 192.0.2.30:9443 --backend 198.51.100.20:443 --compensate off
```

## Set up the emulation under test (A)

On A, target an 80 ms round trip, with B as the backend. Continuous compensation is the default:

```sh
sudo wanabee apply rtt-80 -p --frontend 192.0.2.10:8443 --backend 192.0.2.30:9443
```

A measures the path to B, finds about 20 ms (plus whatever the lab network adds), and applies
the rest, about 30 ms each way. Its output shows the three figures side by side: the target
(40 ms each way), the baseline (about 10 ms each way) and what it applied.

## Measure what the client gets

Time requests that travel all the way to the web server, over one connection that stays open.
This sends 30 requests to the same address on one connection and prints how long each took to
start answering, in seconds:

```sh
URL=https://192.0.2.10:8443/
curl -sk -o /dev/null -w '%{time_starttransfer}\n' $(for i in $(seq 30); do echo "$URL"; done)
```

Ignore the first line, which also includes setting up the connection. The rest should be close
to 0.080, plus however long the server takes to answer and the short hop from B to the server.
Run it in a loop (for example `while true; do …; sleep 5; done`) to watch it over time.

Timing a new connection to A, as `ping`-style TCP tools do, would show much less. HAProxy on A
accepts each connection itself, so a connection time covers only the client's side of A, not the
path through B to the server.

## Change the real network

On B, double the delay. Applying to the same port replaces B's emulation:

```sh
sudo wanabee apply rtt-40 -p --frontend 192.0.2.30:9443 --backend 198.51.100.20:443 --compensate off
```

The client's round trip jumps to about 100 ms. Within about 15 seconds A starts to respond, and
over the next minute or so it steps its own delay down, at most 1 ms each way every 2 s, until the
client is back at 80 ms. Watch it happen on A:

- `wanabee status --watch`, or the emulation's card in the web GUI: the baseline rises to about
  40 ms and the applied delay falls to about 20 ms each way.
- `wanabee log --port 8443 -n 20`: one `adjust` record for each step, with the baseline A measured
  and the delay it applied.

Then put B back to `rtt-20`. The client drops to about 60 ms, and A climbs back to compensate.

## Try it with jitter

Jitter combines differently: variances add, not the jitter itself (see
[Jitter](compensation.md#jitter)). Two small profiles show it. Save them in
`/etc/wanabee/profiles`, the first on B and the second on A:

```yaml
name: lab-jitter
description: Lab real network, 20 ms round trip with 3 ms of jitter each way
down:
  delay: 10ms
  jitter: 3ms
```

```yaml
name: lab-target
description: Target for the demo, 80 ms round trip with 5 ms of jitter each way
down:
  delay: 40ms
  jitter: 5ms
```

Apply `lab-jitter` on B (with `--compensate off`) and `lab-target` on A, as above. A adds 4 ms of
jitter each way, not 2 ms. Three and four combine to five, as in a right-angled triangle, so the
client sees the 5 ms the profile asks for.

## Things to know

- **Keep B's jitter below A's target.** A can add jitter but can't take any away. If the real
  network is already more variable than the target, A adds none and warns.
- **Loss isn't compensated automatically.** A reports the loss it measures but only compensates
  for loss given with `--baseline-loss`, so leave loss out of B's profile for this demonstration.
- **Leave B's compensation off.** B stands in for a network, so it should add exactly what its
  profile says.

## Clean up

On each host:

```sh
sudo wanabee clear
```

Or reboot them; emulations never survive a reboot.
