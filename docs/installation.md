# Installation

WANabee™ runs on a Linux host that sits in the path you want to test: usually a small VM between
your clients and the service, or the service's own host (local mode). Everything here needs
`sudo`.

## Contents

- [Prerequisites](#prerequisites)
- [Install](#install)
- [Upgrade](#upgrade)
- [Uninstall](#uninstall)
- [Files and paths](#files-and-paths)
- [Emulations don't survive a reboot](#emulations-dont-survive-a-reboot)

## Prerequisites

`install.sh` checks these and stops, changing nothing, if any are missing. It never installs
packages itself.

| Needed for | Command or file | Debian/Ubuntu package |
|---|---|---|
| Shaping traffic | `tc`, `ip`, `ss` | `iproute2` |
| Turning NIC offloads off and back on | `ethtool` | `ethtool` |
| Proxy mode | `haproxy`, version 2.4 or later | `haproxy` |
| Measuring paths | `ping` | `iputils-ping` |
| The GUI's self-signed certificate | `openssl` | `openssl` |
| GUI sign-in (sudo rights are checked) | `sudo`, `libpam.so.0`, `/etc/pam.d/common-auth` | `sudo`, `libpam0g`, `libpam-runtime` |
| Kernel module checks | `modprobe`, `modinfo` | `kmod` |
| Services | `systemctl` | `systemd` |

On Debian or Ubuntu, one command covers them:

```sh
sudo apt install haproxy iproute2 ethtool iputils-ping openssl sudo kmod libpam0g libpam-runtime
```

The binaries need x86_64 and glibc 2.35 or later (Debian 12+, Ubuntu 22.04+). The kernel needs
the modules `sch_netem`, `sch_htb`, `ifb`, `cls_flower` and `act_mirred`; Debian and Ubuntu
kernels include them. `wanabee validate` reports any that are missing.

HAProxy only needs to be installed. It doesn't need to be running or enabled: WANabee starts it
when an emulation needs it and stops it afterwards.

## Install

Download the `.tar.gz` file from the
[latest release](https://github.com/sector7g/WANabee/releases/latest) to the host. Each release
also has a `.sha256` file to check the download against (`sha256sum -c`). Unpacked, it's one
folder:

```
wanabee-X.Y.Z/
  wanabee            the command line
  wanabee-tune       continuous compensation
  wanabee-web        the web GUI
  install.sh
  uninstall.sh
  profiles/          the 30 shipped profiles
  LICENSE, NOTICE
```

To unpack it and install:

```sh
tar xzf wanabee-*-x86_64-linux.tar.gz && cd wanabee-*/
sudo ./install.sh
wanabee validate
```

`install.sh`:

1. Checks the prerequisites above.
2. Installs `wanabee`, `wanabee-tune` and `wanabee-web` to `/usr/local/bin`.
3. Copies the profiles to `/etc/wanabee/profiles`, without overwriting any that are already
   there, and a read-only pristine copy of the whole shipped set to
   `/etc/wanabee/profiles/default`.
4. Creates `/etc/pam.d/wanabee` (GUI sign-in through the host's normal password checks) and
   `/etc/wanabee/web.conf` (GUI options), if they don't exist.
5. Installs the `wanabee-tune` and `wanabee-web` systemd services, **without enabling them**.
6. Removes anything an older WANabee version left that would survive a reboot.

## Upgrade

To upgrade, clear any running emulations, replace the three binaries in `/usr/local/bin`, and
restart whichever WANabee services were running:

```sh
sudo wanabee clear
sudo install -m 755 wanabee wanabee-tune wanabee-web /usr/local/bin/
sudo systemctl try-restart wanabee-web
```

Run `install.sh` again instead when a release's notes say so (for example, when the services or
the profile layout changed). It is safe to re-run: it keeps your profiles, `web.conf` and
certificates, and refreshes `/etc/wanabee/profiles/default`.

To pick up revised shipped profiles after an upgrade, copy the ones you want from
`/etc/wanabee/profiles/default` up into `/etc/wanabee/profiles`.

## Uninstall

There are two ways to uninstall, which work like `apt remove` and `apt purge`:

```sh
sudo ./uninstall.sh           # remove WANabee, keep its configuration and the conditions log
sudo ./uninstall.sh --purge   # remove everything, configuration and conditions log included
```

**Both** clear every emulation (restoring the NIC offload settings WANabee changed), stop and
remove the services, detach WANabee from HAProxy (restarting HAProxy only if it was running with
WANabee's frontends), and remove the programs. They then check that nothing of WANabee's is left
running or loaded.

**A plain uninstall** keeps:

- `/etc/wanabee`: your profiles (shipped, edited and your own), the pristine defaults, `web.conf`
  and the GUI's certificate;
- `/etc/pam.d/wanabee`, the GUI's sign-in configuration;
- `/var/lib/wanabee/conditions.log`, the conditions log.

Installing WANabee again picks all of these up as they were. `install.sh` never overwrites a
profile or `web.conf` that's already there.

**`--purge`** deletes those as well. Before it starts, it lists what it's about to delete,
including how many of the profiles are yours or edited and how many records the conditions log
holds. To keep any of it, copy `/etc/wanabee/profiles` or the conditions log somewhere else
first. Running `--purge` after a plain uninstall deletes what the first run kept.

Both modes report each thing they remove as they go. A plain uninstall ends with a list of what it
kept. Neither touches HAProxy itself, `/etc/haproxy/haproxy.cfg`, the packages WANabee needed, a
certificate and key you keep outside `/etc/wanabee` (for example in `/etc/ssl`), or the folder you
installed from.

## Files and paths

| Path | What it is | Survives reboot | Survives `uninstall.sh` | Survives `uninstall.sh --purge` |
|---|---|---|---|---|
| `/usr/local/bin/wanabee`, `wanabee-tune`, `wanabee-web` | The programs | yes | no | no |
| `/etc/wanabee/profiles/*.yaml` | Profiles WANabee loads (yours to edit) | yes | yes | no |
| `/etc/wanabee/profiles/default/*.yaml` | Pristine copies of the shipped profiles, not loaded | yes | yes | no |
| `/etc/wanabee/web.conf` | Options for `wanabee-web` | yes | yes | no |
| `/etc/wanabee/tls/` | The GUI's self-signed certificate | yes | yes | no |
| `/etc/pam.d/wanabee` | GUI sign-in | yes | yes | no |
| `/etc/systemd/system/wanabee-tune.service`, `wanabee-web.service` | Services, installed but not enabled | yes | no | no |
| `/var/lib/wanabee/conditions.log` | The conditions log (an audit record) | yes | yes | no |
| `/run/wanabee/state.json` | The running emulations | no | no | no |
| `/run/wanabee/haproxy.cfg` | WANabee's HAProxy frontends | no | no | no |
| `/run/systemd/system/haproxy.service.d/wanabee.conf` | Makes HAProxy load WANabee's file too | no | no | no |

As with Linux packages, a plain uninstall keeps your configuration and the conditions log, and
`--purge` deletes them too. See [Uninstall](#uninstall).

`WANABEE_PROFILES` overrides the profiles folder, for the CLI and the GUI alike.

## Emulations don't survive a reboot

WANabee itself stays installed across reboots, including the programs, profiles, settings,
certificate and conditions log listed above. Emulations don't.

`apply` starts what it needs for the current boot only, which is HAProxy in proxy mode and
`wanabee-tune` with continuous compensation, and `clear` stops what it started. Nothing WANabee
runs is enabled at boot, its runtime files live in `/run`, and the kernel drops the tc rules on
its own. A reboot therefore always ends every emulation and returns the host's network to its
default state. `wanabee validate` warns if anything WANabee-related is enabled at boot.

If HAProxy was already running before WANabee needed it, WANabee leaves it running. The first
emulation restarts it so it loads WANabee's frontends; after that, WANabee reloads it gracefully.
