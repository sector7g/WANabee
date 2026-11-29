<div class="wb-hero">
  <img class="wb-logo" src="images/wanabee-logo.svg" alt="WANabee" width="440">
  <p class="wb-tagline">Make any service on your lab network behave as if it were across an ocean, on a congested mobile link or behind a satellite.</p>
  <p class="wb-sub">WAN emulation for TCP and UDP, accurate to the target. A command line and a web GUI, free and open source.</p>
  <div class="wb-actions">
    <a class="wb-btn wb-primary" href="installation.html"><i class="fa fa-rocket"></i> Get started</a>
    <a class="wb-btn" href="https://github.com/sector7g/WANabee/releases/latest"><i class="fa fa-download"></i> Download</a>
    <a class="wb-btn" href="https://github.com/sector7g/WANabee"><i class="fa fa-github"></i> GitHub</a>
  </div>
</div>

<div class="wb-cards">
  <div class="wb-card">
    <span class="wb-icon"><i class="fa fa-bullseye"></i></span>
    <h3>Accurate to the target</h3>
    <p>Measures the network you already have and adds only the difference, continuously. Clients get the profile, not the profile plus your LAN.</p>
  </div>
  <div class="wb-card">
    <span class="wb-icon"><i class="fa fa-plug"></i></span>
    <h3>No appliance</h3>
    <p>Runs on any Linux host as a TCP proxy, or on the server itself. No recabling, no change requests, no other teams.</p>
  </div>
  <div class="wb-card">
    <span class="wb-icon"><i class="fa fa-microchip"></i></span>
    <h3>Real packets</h3>
    <p>The Linux kernel's own tc and netem delay, drop and limit real frames, so TCP and your application react as on a real WAN.</p>
  </div>
  <div class="wb-card">
    <span class="wb-icon"><i class="fa fa-exchange"></i></span>
    <h3>TCP and UDP</h3>
    <p>Web apps, databases and file transfers through the proxy. Streams, voice and video on the server itself.</p>
  </div>
  <div class="wb-card">
    <span class="wb-icon"><i class="fa fa-sliders"></i></span>
    <h3>30 profiles</h3>
    <p>From home fiber, 5G and Wi-Fi to GEO satellite, NB-IoT and ITU-T Y.1541, each citing its sources. Or write your own.</p>
  </div>
  <div class="wb-card">
    <span class="wb-icon"><i class="fa fa-shield"></i></span>
    <h3>Safe by design</h3>
    <p>Written in Rust. Nothing enabled at boot, a reboot undoes everything, and only administrators can sign in.</p>
  </div>
</div>

<p class="wb-section-title">Two ways to emulate</p>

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
- **Weighing it up**: [Comparison](comparison.md) sets WANabee™ beside WANem, Toxiproxy and the
  commercial emulators, and the [FAQ](faq.md) answers the usual questions.
- **Something not right**: [Troubleshooting](troubleshooting.md).

The source code, releases, issue tracker and security policy are on
[GitHub](https://github.com/sector7g/WANabee).

© 2026 Gregory Butler & Sector 7G Consulting LLC. MIT License. WANabee™ is a trademark of
Sector 7G Consulting LLC.
