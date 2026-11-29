# Web GUI

`wanabee-web` is an optional web interface. It can do everything the command line can, and adds a
profile editor. Every emulation's settings show the exact `wanabee` command that Apply runs, so
anything set up in the GUI can be repeated from the CLI or a script.

## Contents

- [Starting it](#starting-it)
- [Options](#options)
- [Signing in](#signing-in)
- [The page](#the-page)
- [Tools (⚙)](#tools-)
- [Certificates](#certificates)

## Starting it

The service is installed but not enabled. To run it until the next reboot:

```sh
sudo systemctl start wanabee-web
```

Then open `https://<host>:8080/`. Opening it with `http://` instead takes you to the `https://` address. The first time, the browser warns about the self-signed
certificate WANabee™ created in `/etc/wanabee/tls`; see [Certificates](#certificates) to use your
own.

To run it at every boot instead, `sudo systemctl enable --now wanabee-web`. (`wanabee validate`
will mention that it's enabled; emulations themselves still never survive a reboot.)

## Options

Options go in `/etc/wanabee/web.conf`, then `sudo systemctl restart wanabee-web`. For example,
to listen on port 8443 on every address with your own certificate (the port and file paths are
only examples):

```sh
WANABEE_WEB_ARGS="--listen 0.0.0.0:8443 --cert /etc/ssl/certs/wanabee.pem --key /etc/ssl/private/wanabee.key"
```

| Option | Default | Meaning |
|---|---|---|
| `--listen ADDR:PORT` | `0.0.0.0:8080` | Where to listen. |
| `--cert PEM --key PEM` | self-signed | Your own certificate and key. |
| `--no-tls` | | Plain HTTP, only when listening on loopback (`127.0.0.1` or `::1`), for example behind an SSH tunnel. Passwords are never accepted over plain HTTP on the network. |
| `--iface IF` | the default route's | The interface the GUI assumes when it has nothing better. |

## Signing in

Sign in with a Linux account on the host. Only accounts with sudo rights are accepted (members of
the `sudo`, `wheel` or `admin` group, or users `sudo -l` allows to run any command), because the
GUI changes the host's network configuration. Passwords are checked through PAM
(`/etc/pam.d/wanabee`, which uses the system's standard rules). A session lasts 8 hours, or until
**Sign out**.

`root` can't sign in, and neither can any other account with user ID 0. WANabee refuses these
before checking the password, so the GUI never tests root's password. Sign in with your own
account instead.

<p align="center">
  <img src="images/gui-signin.png" alt="The sign-in page: the WANabee logo above a user name and password form" width="640">
</p>

Every change made in the GUI is recorded in the conditions log under the name of the person who
made it (for example `alice@web`), as are sign-ins and failed attempts. After 10 failed attempts
from one address, sign-in from it is refused for a few minutes.

There are no shared passwords or tokens: everyone signs in as themselves. (Token sign-in existed
before 0.5.0 and was removed; `wanabee-web` refuses to start if `web.conf` still has `--auth` or
`--token`, and says what to change.)

The GUI is meant for a lab network: put it behind your own access controls if the host is
reachable more widely.

## The page

The header shows the host name and the default interface (left), WANabee (center), and the
version, the signed-in user and the ⚙ Tools menu (right).

Below it is **Network emulations**: one card per running emulation, with **Show all**,
**Hide all**, **Add** and **Clear all**.

<p align="center">
  <img src="images/gui-emulations.png" alt="Two running emulations: the first opened to show its path diagram and netem figures, the second folded to its top line" width="900">
</p>

### An emulation's card

The top line of each card always shows:

- **Show / Hide**, to open or fold the card
- its status: **Running** (green), **Running · check** (amber: it works, but something deserves a
  look, listed underneath) or **Not emulating** (gray: its rules are missing)
- the port, the profile, where it goes (the backend, or "no proxy" with TCP, UDP or TCP+UDP) and
  the interface
- **Log**, **Edit** and **Clear**

and a summary: the target and applied round trip, connected clients (or "UDP", which has no
connections to count), the compensation state and when it was applied.

Opened, the card adds a diagram of the path, from clients through netem to the frontend and
backend (or the local listener), with the figures that matter at each point: the target and
applied delay and jitter, packets, packet rates, drops and queue per direction, and the real
path's measured round trip and jitter.

### Adding or changing an emulation

**Add** puts a new card at the top of the list; **Edit** opens a running emulation's card. Either
way the card shows **Emulator Settings**, and one card is edited at a time. Nothing changes until
**Apply**; **Cancel** leaves everything as it was, and a running emulation keeps running while it
is being edited.

At the top is a **preview** of the path as you've set it. Below it, side by side:

<p align="center">
  <img src="images/gui-add-card.png" alt="A new emulation being added: path preview, the Basic profile settings, compensation, proxy configuration and the command line" width="900">
</p>

**1 · Emulation**

- **Basic**: choose a profile; its main figures (latency, jitter, rate, loss) and description are
  shown. **Manage profiles…** opens the profile manager.
- **Advanced**: every netem setting, per direction, starting from a profile. Change any and
  **Save profile** under the same or a new name. Apply uses the saved file.
- **Compensation**: **Continuous**, **Once**, **Manual** (enter the real path's round trip, and
  optionally jitter and one-way delays) or **Off**.
- **Client allow list**: optionally, one address or CIDR block allowed through; everyone else's
  packets to the port are dropped.

The **Advanced** view of the same emulation, with every netem setting per direction:

<p align="center">
  <img src="images/gui-advanced.png" alt="The Advanced view: profile name, delay placement and description, then delay, jitter, distribution, rate and loss settings for each direction" width="760">
</p>

**2 · Proxy config**

- **Use local HAProxy**: the **Frontend** (an address of this host, from a list, and a port) and
  the **Backend** (address or host name, and port).
  If HAProxy isn't installed, or is older than 2.4, this choice is grayed out with the reason,
  and only No proxy is offered.
- **No proxy (impair a local listener)**: the **Local listener** (address and port), the
  **Traffic to impair** (**TCP**, **UDP**, or **TCP and UDP**) and, optionally, a host and TCP
  port beyond it to **measure the real path to**.
- **Command line**: the exact command Apply runs, with **Copy**.

**More options** (Advanced view only, folded): measurement samples, baseline loss, and
**Strict** (don't apply if there are warnings). Delay placement is part of the profile, set in the
Advanced view's profile settings.

At the bottom: **Apply**, **Dry run** (shows the tc commands and HAProxy configuration without
changing anything) and **Cancel**, with a note saying whether Apply replaces the emulation or adds
a new one (changing the port of an emulation being edited adds a new one and leaves the old one
running).

Fields that are required but empty, or hold something unusable, are outlined in red with a note
underneath, as soon as you leave them and all at once when you press Apply.

While Apply, Dry run, Save, Delete or Clear are working, an hourglass shows; Clear also counts the
seconds.

## Tools (⚙)

Host-wide actions, each the GUI side of a `wanabee` command. Each shows the command it matches.

<p align="center">
  <img src="images/gui-tools-menu.png" alt="The Tools menu: Validate config, Measure a path, Conditions log, Profiles, Help and About, each with its wanabee command" width="420">
</p>

| Tool | Command | What it does |
|---|---|---|
| **Validate config** | `wanabee validate` | Checks this host is ready for WANabee: tools, kernel modules, HAProxy, profiles, services and the interface; **Check again** reruns it. |
| **Measure a path** | `wanabee baseline` | Measures the round trip and jitter to a host and port. Changes nothing. |
| **Conditions log** | `wanabee log` | The log's records, newest first, for one port or all. A card's **Log** opens it for that port. |
| **Profiles** | `wanabee profiles`, `show`, `validate <file>` | Every profile file with its check result and the ports using it: **Edit** (the file itself), **Delete**, **New profile**. |
| **Help** | `wanabee --help` | Every GUI action next to its command, and the CLI's full help. |
| **About** | `wanabee --version` | Version, copyright, links to the author on LinkedIn and the project on GitHub, the license and third-party notices. The page footer has the same two links. |

<p align="center">
  <img src="images/gui-profiles.png" alt="The Profiles tool: every profile file with its check result, the ports using it, and Edit and Delete buttons" width="900">
</p>

Profiles are shared by every emulation. Saving or deleting one doesn't change emulations already
running from it; they keep the values they were applied with until they are applied again.

## Certificates

By default `wanabee-web` creates a self-signed certificate in `/etc/wanabee/tls` the first time it
starts. To use your own, point `--cert` and `--key` at PEM files readable by root (the service runs
as root), and restart the service.
