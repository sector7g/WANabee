# Compensation

A profile describes what the client should experience end to end. The lab path between WANabee™
and the backend already adds a little of its own, usually a millisecond or two of latency, some
jitter and the occasional lost packet. Without compensation, the client gets the profile's values
plus the path's. With compensation, WANabee measures the real path (the **baseline**) and works
out the netem values that, combined with it, give the profile's **target**.

The difficulty is that delay, jitter and loss don't combine in the same way. Two delays simply
add up, but two sources of jitter and two sources of loss don't, so each needs its own
calculation. The sections below explain each one, starting with what is being measured.

<p align="center">
  <img src="images/compensation.svg" alt="Without compensation, a 10 ms profile on a path that already has 3 ms gives clients 13 ms. With it, WANabee adds only 7 ms. Continuous compensation samples, summarizes, smooths, solves and steps netem in a loop." width="900">
</p>

## Contents

- [The quantities](#the-quantities)
- [Delay](#delay)
- [Jitter](#jitter)
- [Loss](#loss)
- [From round trip to one way](#from-round-trip-to-one-way)
- [Placement](#placement)
- [Where the baseline comes from](#where-the-baseline-comes-from)
- [Modes](#modes)
- [Continuous compensation](#continuous-compensation)

## The quantities

- **Delay** (latency) is how long a packet takes to get from one end to the other. Profiles give
  it **one way**, for each direction. A ping measures the **round trip** (RTT), there and back,
  which is the two one-way delays added together.
- **Jitter** is how much the delay varies from packet to packet. WANabee measures it as a
  **standard deviation**, written $\sigma$ (the Greek letter sigma). The standard deviation is a
  typical distance from the average. If the delay averages 40 ms with 4 ms of jitter, most
  packets (about two in three) take between 36 and 44 ms, and nearly all take between 28 and 52 ms.
- **Variance** is the standard deviation squared, $\sigma^2$. It isn't a figure anyone quotes, but
  it's the form in which independent sources of jitter add up, as the next sections show.
- **Loss** is the chance that a packet never arrives, written $\ell$. It's written as a fraction
  in the equations: 1% loss is $\ell = 0.01$.

Each quantity carries a small letter saying which value it is: $t$ for the **target** (what the
profile asks for), $b$ for the **baseline** (what the real path already has) and $a$ for the
**applied** value (what WANabee tells netem to add). So $d_t$ is the target delay, $\sigma_b$ the
baseline jitter, and so on. All of them are per direction unless they say otherwise.

## Delay

**The idea.** Delays add up. If the real path takes 1 ms and netem holds the packet for another
39 ms, the packet takes 40 ms in total. To hit a target, WANabee subtracts what the path already
adds.

**The equation.**

$$
d_a = \max(0,\ d_t - d_b)
$$

The applied delay is the target minus the baseline. $\max(0, \ldots)$ means "but never less
than zero", because netem can add delay but can't take any away. If the path is already slower than the
target, WANabee applies nothing and warns that the target can't be reached.

**Example.** With a target of 40 ms one way and a path of 0.71 ms one way, netem adds
$40 - 0.71 = 39.29$ ms.

## Jitter

**The idea.** The real path's jitter and netem's jitter are independent. Each packet gets a
random amount from each, and the two have nothing to do with each other. Sometimes both push the
same way, but often one adds a little while the other takes a little off, and they partly cancel.
So the combined jitter is less than the two added together. The exact rule from statistics is
that the variances add, not the standard deviations:

$$
\sigma_t^{2} = \sigma_a^{2} + \sigma_b^{2}
$$

This is the same arithmetic as the sides of a right-angled triangle (Pythagoras). Two jitters
of 3 ms and 4 ms combine to 5 ms, not 7 ms.

**The equation.** Solving that for what netem must add:

$$
\sigma_a = \sqrt{\max\!\left(0,\ \sigma_t^{2} - \sigma_b^{2}\right)}
$$

Square the target and the baseline, subtract, and take the square root. As with delay,
$\max(0, \ldots)$ stops at zero, because netem can make a path more variable but not smoother.

**Example.** With a target of 10 ms of jitter and a path with 2 ms, netem adds
$\sqrt{100 - 4} = \sqrt{96} \approx 9.8$ ms. Subtracting directly would give 8 ms, and the client would see only about 8.2 ms.

## Loss

**The idea.** A packet gets through only if it survives both the real path and netem. If the path
loses 0.2% of packets, 99.8% survive it. If netem then drops 0.8% of those, 99.2% of them
survive, so overall $0.998 \times 0.992 = 0.990$ get through, and the loss is 1.0%. Losses
multiply through their survival rates instead of adding:

$$
1 - \ell_t = (1 - \ell_a)\,(1 - \ell_b)
$$

**The equation.** Solving that for what netem must drop:

$$
\ell_a = \max\!\left(0,\ \frac{\ell_t - \ell_b}{1 - \ell_b}\right)
$$

The top is the loss still needed. Dividing by $1 - \ell_b$ allows for the fact that netem only
sees the packets the path didn't already lose. For small losses it's almost the same as
subtracting.

**Example.** With a target of 1% (0.01) and a path that loses 0.2% (0.002),
$(0.01 - 0.002) / 0.998 = 0.00802$, so netem drops 0.802%.

**When it's used.** A few dozen test connections can't measure a loss of a fraction of a percent
reliably, so WANabee reports the loss it sees but never compensates for it on its own. To
compensate for loss, give the path's round-trip loss with `--baseline-loss`. Half of it is
counted in each direction, and it applies to profiles with random loss. Bursty (Gilbert-Elliott)
loss isn't adjusted.

## From round trip to one way

**The idea.** WANabee measures the real path as a round trip, because timing a single direction
would need the clocks at both ends to agree to a fraction of a millisecond. Profiles, though, are
one way. So the round trip has to be shared between the two directions.

**The equations.** Delay is shared equally. Jitter is shared so that the two directions'
variances add back up to the round trip's, following the rule in [Jitter](#jitter):

$$
d_b = \frac{\mathrm{RTT}}{2} \qquad \sigma_b = \frac{\sigma_{\mathrm{RTT}}}{\sqrt{2}}
$$

The jitter split comes from $\sigma_b^2 + \sigma_b^2 = \sigma_{\mathrm{RTT}}^2$. Two equal
variances add up to the round trip's, which makes each one $\sigma_{\mathrm{RTT}} / \sqrt{2}$,
about 0.71 of it.

**Example.** A round trip of 1.42 ms with 0.31 ms of jitter becomes 0.71 ms and 0.22 ms each way.

If you know the path is lopsided, give each direction's delay with `--baseline-down` and
`--baseline-up` instead.

## Placement

**The idea.** Normally (`split` placement) each direction gets its own delay, as on a real link.
With `ingress` or `egress` placement, all of the delay and jitter goes on one direction instead,
and the other direction gets none. The round trip is the same; only where the waiting happens
changes.

**The equations.** The direction that carries everything gets the round-trip total. Delays add,
and jitters combine as in [Jitter](#jitter):

$$
d_t = d_{t,\downarrow} + d_{t,\uparrow} \qquad \sigma_t = \sqrt{\sigma_{t,\downarrow}^{2} + \sigma_{t,\uparrow}^{2}}
$$

The arrows mean toward the client (↓) and from the client (↑). That direction also takes the
whole measured baseline ($d_b = \mathrm{RTT}$ and $\sigma_b = \sigma_{\mathrm{RTT}}$), and the
equations for delay and jitter above apply as usual.

## Where the baseline comes from

**Measuring.** WANabee times TCP connections from itself to the backend (or, with no proxy, to
the `--probe` address), 50 of them by default. Each timing is one round trip. If nothing answers
after 10 attempts, WANabee applies the profile without compensation and warns.

**The typical round trip.** WANabee uses the **median**. Line the timings up from fastest to
slowest, and the median is the one in the middle. Unlike the average, the median isn't thrown off by one
or two unusually slow timings, and it's what netem's delay means too (half the packets take
less, half take more).

**The jitter.** WANabee uses **percentiles**. The 16th percentile ($P_{16}$) is the timing
that 16% of samples are faster than, and the 84th ($P_{84}$) the one 84% are faster than. For
normally varying delay, those two sit one standard deviation below and above the middle, so half
the distance between them is the standard deviation. Like the median, it ignores the odd extreme
sample that would inflate a standard deviation calculated the usual way.

$$
\mathrm{RTT} = P_{50} \qquad \sigma_{\mathrm{RTT}} = \frac{P_{84} - P_{16}}{2}
$$

($P_{50}$, the 50th percentile, is the median.)

**More than one leg.** If you name a client with `--client`, WANabee also pings it, and the
client's path becomes a second leg of the baseline. The legs follow one another, so their round
trips add, and their jitters combine as in [Jitter](#jitter):

$$
\mathrm{RTT} = \sum_i \mathrm{RTT}_i \qquad \sigma_{\mathrm{RTT}} = \sqrt{\sum_i \sigma_i^{2}}
$$

$\sum_i$ means "add up over every leg $i$".

Without `--client`, the path between the clients and WANabee isn't measured. Place WANabee close
to the clients (on the same LAN) so that leg is small, or account for it with a manual baseline.

## Modes

| Mode | What happens |
|---|---|
| `continuous` (default) | Measured at apply, then kept up to date by `wanabee-tune` while the emulation runs. |
| `once` | Measured at apply only. |
| manual | You give the baseline (`--baseline-rtt` and friends); applied once. |
| `off` | The profile's values are applied as they are. |

## Continuous compensation

Real paths change, for example during a busy period on the network or when a virtual machine
moves to another host. With
continuous compensation, `wanabee-tune` keeps measuring while the emulation runs and adjusts netem
to match. It does so carefully, so the emulation stays steady and doesn't chase every flicker in
the measurements.

**1. Sampling.** For each emulation, it times one TCP connection to the backend every 0.2 s (and
pings a named client as often). It needs at least 10 samples before acting, and if samples stop
for more than 10 s, it keeps the last good values rather than guess.

**2. Looking at a window.** Every 2 s, it takes the median and the jitter (as in
[Where the baseline comes from](#where-the-baseline-comes-from)) of the last 20 s of samples.
On cloud virtual machines, whose paths are noisier, it uses the last 60 s.

**3. Smoothing.** A single window can still jump about, so each new value only moves the
estimate part of the way toward it. This is an **exponential moving average**. With $m_k$ the
newest window value and $x_{k-1}$ the estimate so far:

$$
x_k = x_{k-1} + \alpha\,(m_k - x_{k-1})
$$

The estimate moves a fraction $\alpha$ (alpha) of the way from where it was to the new value.
It is 0.25, or 0.15 on cloud machines. Older windows still count, but less each time. For
example, with the estimate at 1.40 ms and a new window at 1.60 ms, the estimate becomes
$1.40 + 0.25 \times 0.20 = 1.45$ ms. After a lasting change, the estimate covers about
two-thirds of it within 7 s (12 s on cloud machines), and nearly all of it within half a minute.
A one-off spike barely moves it.

The smoothed round trip and jitter then go through the equations above to give the values netem
should apply.

**4. Stepping.** netem's settings are changed in place (`tc qdisc change`), so connections aren't
disturbed, but never all at once. A sudden large cut in delay would let new packets overtake
ones already waiting, reordering them. Two limits apply, to delay and to jitter separately:

- the **deadband**: a difference smaller than 0.2 ms, or 2% of the target if that's more, is
  left alone, so the emulation doesn't change for nothing;
- the **slew limit**: a change is at most 1 ms per step, every 2 s.

With $c$ the value netem is applying now, $w$ the value it should move to and $t$ the target:

$$
c' =
\begin{cases}
c & \text{if } |w - c| < \max(0.2\ \text{ms},\ 0.02\,t) \\
c + \mathrm{clamp}(w - c,\ -1\ \text{ms},\ 1\ \text{ms}) & \text{otherwise}
\end{cases}
$$

Read it as two cases. If the gap $|w - c|$ is inside the deadband, the new value $c'$ is the old
one. Otherwise it moves toward $w$ by the gap, but "clamped" to no more than 1 ms either way.

**Example.** The target is 40 ms one way and netem applies 39.29 ms. The real path slows by 4 ms
each way, so netem should drop to 35.29 ms. That's a gap of 4 ms, well outside the deadband, so
netem steps down 1 ms at a time: 38.29, 37.29, 36.29, then 35.29 ms. (The smoothing in step 3
spreads the change out further.)

**5. Recording.** Every adjustment, and a summary of the baseline every minute, goes to the
conditions log.

[See it work](see-it-work.md) shows all of this happening, with a second WANabee playing a real
network that changes on command.
