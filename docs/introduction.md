<p align="center">
  <img src="images/wanabee-logo.svg" alt="WANabee" width="440">
</p>

WANabee makes a TCP or UDP service on your lab network behave as if it were across an ocean, on a
congested mobile link or behind a satellite, so you can see how an application copes before your
users do. It's free and open source under the MIT License.

It runs on a Linux host and uses the kernel's own traffic control (`tc` and `netem`) to delay,
rate-limit and drop real packets and add jitter, one port at a time. It measures the network your lab already
has and adds only the difference, so clients get the conditions the profile describes, not the
profile plus your LAN. A command line and a web GUI do the same things.

<p align="center">
  <img src="images/modes.svg" alt="Proxy mode: clients connect to an HAProxy frontend on the WANabee host, which forwards to the backend. Standalone mode: WANabee runs on the server and impairs a service already listening there, over TCP, UDP or both." width="900">
</p>

## Where to start

- **Trying it out**: [Installation](installation.md), then the examples in
  [Command line](cli.md#apply) or the [Web GUI](web-gui.md) tour.
- **Wondering how accurate it is**: [How it works](how-it-works.md) follows a packet through the
  kernel, [Compensation](compensation.md) explains the measurements and equations, step by
  step and without assuming any math, and [See it work](see-it-work.md) shows it in action.
- **Choosing a network to emulate**: [Profiles](profiles.md) lists the 30 shipped profiles and
  shows how to write your own.
- **Weighing it up**: [Comparison](comparison.md) sets WANabee beside WANem, Toxiproxy and the
  commercial emulators, and the [FAQ](faq.md) answers the usual questions.
- **Something not right**: [Troubleshooting](troubleshooting.md).

The source code, releases, issue tracker and security policy are on
[GitHub](https://github.com/sector7g/WANabee).

© 2026 Gregory Butler & Sector 7G Consulting LLC. MIT License.
