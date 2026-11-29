# Troubleshooting

Start with:

```sh
sudo wanabee validate     # is the host ready?
wanabee status            # what is running, with warnings and counters
wanabee log -n 20         # what happened recently
```

In the GUI these are ⚙ › Validate config, the emulation cards, and ⚙ › Conditions log.

## Contents

- [Getting back to a clean host](#getting-back-to-a-clean-host)
- [Error messages](#error-messages)
- [Warnings](#warnings)
- [Accuracy](#accuracy)
- [The web GUI](#the-web-gui)
- [Reporting a problem](#reporting-a-problem)

## Getting back to a clean host

```sh
sudo wanabee clear
```

removes every emulation. If that's not possible (for example, you emulated a poor link on the port
you're connected through and can no longer work), **reboot the host**. No emulation survives a reboot. As a last resort, `sudo ./uninstall.sh` removes WANabee™ but keeps your
profiles and settings; add `--purge` to delete those too.

Take care with local mode on port 22: `-l --listener ADDRESS:22` impairs SSH on that interface,
including your own session. Don't add `--client` to protect yourself. It lets only that one client
through and drops everyone else's packets to the port, your own session included unless it's
the client named. Work from a console instead, or emulate a different port.

## Error messages

| Message | Meaning and fix |
|---|---|
| `apply needs a mode: -p … or -l …` | Every `apply` (and `render`) starts with `-p` (proxy, with `--frontend` and `--backend`) or `-l` (local listener, with `--listener`). Commands written for 0.3 and earlier need `-p` added. |
| `--frontend is for -p …`, `--listener is for -l …` | Options from the other mode. See [apply](cli.md#apply). |
| `ADDRESS isn't an address of this host (see: ip -br addr)` | The frontend or listener must be one of this host's own addresses; it decides the interface. |
| `no network interface 'X'` | The interface an emulation was set up on no longer exists (for example, it was renamed or removed). `ip -br link` lists them; clear and re-apply. |
| `port N is already in use on this host (something is listening on ADDRESS:N)` | Proxy mode only. Another service, or HAProxy's own configuration, already listens on that port and address, so WANabee's frontend can't. Choose another frontend port, or impair that service in place with local mode (`-l`, or **No proxy** in the GUI). Nothing was changed. |
| `HAProxy rejected the generated config` | `haproxy -c` refused WANabee's file; the reason follows. Nothing was changed. |
| `… (rolled back to the previous state)` | A step of `apply` failed; everything was put back as it was before. The first line says which step. |
| `refusing to apply with warnings (--strict)` | `--strict` (or **Strict** in the GUI) was set and there were warnings; they are printed above. |
| `no WANabee binding on port N` | `clear --port N` for a port with no emulation. `wanabee status` lists them. |
| `qdisc missing: run sudo wanabee clear and re-apply` | The tc rules for a running emulation were removed by something else (another tool, or `tc qdisc del`). |
| `refusing to accept passwords over plain HTTP on the network` | `wanabee-web --no-tls` on a non-loopback address. Drop `--no-tls`, or listen on `127.0.0.1` and reach it through an SSH tunnel. |
| `token sign-in was removed in WANabee 0.5.0` | `/etc/wanabee/web.conf` still has `--auth` or `--token`. Remove them from `WANABEE_WEB_ARGS` and restart; sign in with a Linux account that has sudo rights. |
| `… isn't allowed to administer this host (needs sudo rights)` | GUI sign-in is for accounts with sudo rights only. |
| `root can't sign in to the web GUI` | root, and any other account with user ID 0, is refused. Sign in with your own account that has sudo rights. |

## Warnings

Warnings don't stop an emulation; they say its results may not match the profile.

| Warning | What to do |
|---|---|
| `backend not answering: nothing to measure, so no compensation` | The backend didn't accept a TCP connection in 10 tries. The emulation is applied uncompensated; clients will fail to connect until the backend answers. Check the address, port and firewalls. |
| `real path already … above the … target; delay can't be removed, applying 0` | The lab path is already slower than the profile. Use a slower profile, a closer backend, or `--compensate off`. |
| `delay … < 3 x jitter …; netem clips negative delays` | The profile's jitter is too large for its delay, so the delivered average and spread will drift. Lower the jitter or raise the delay. Shipped profiles never do this. |
| `/etc/haproxy/haproxy.cfg line N also binds port P, though nothing listens there now` | Proxy mode only. Your HAProxy configuration has a frontend on the same port that isn't active at the moment, for example because HAProxy is stopped. The emulation is applied, but if that frontend starts, the two clash. Choose another port to avoid it. |
| `HAProxy isn't running with WANabee's frontends` | HAProxy was stopped or restarted without WANabee's drop-in. Re-apply, or `sudo systemctl restart haproxy`. |
| `can't disable … (fixed by driver)` (validate) | The NIC driver won't turn some offloads off. Rate limits and loss may be less exact; a different virtual NIC type (for example virtio) usually helps. |
| `… detected: expect a noisier baseline` (validate) | On a cloud VM, real-path measurements vary more; continuous compensation uses longer windows there. Re-measure before each run. |
| `CPU steal …%` (validate) | The hypervisor is taking CPU time from the VM, which distorts netem's timing. Give the VM dedicated CPU, or run when the host is quieter. |

## Accuracy

netem is accurate to well under a millisecond on an idle, dedicated host. Results drift when:

- **The host is busy or starved**: high CPU steal, or many emulations at high rates on few cores.
- **Offloads stay on**: see the warning above.
- **The client leg is long**: WANabee measures from itself to the backend, not from the clients
  to itself. Keep WANabee on the clients' LAN, or enter a manual baseline that includes the
  client side.
- **Jitter is large relative to delay**: see the clipping warning.

To check what clients actually experience, measure from a client over the emulated port,
for example by timing connections or with an application-level test, and compare with
`wanabee status`. `ping` won't show the emulation: only the emulated port is affected.

## The web GUI

- **Can't reach it**: `systemctl status wanabee-web`; it isn't started by default. Check the
  port in `/etc/wanabee/web.conf` and any firewall.
- **Certificate warning**: expected with the self-signed certificate; see
  [Certificates](web-gui.md#certificates).

## Reporting a problem

Please include the output of `wanabee --version`, `sudo wanabee validate`, `wanabee status` and
the exact command or GUI steps. See [CONTRIBUTING.md](https://github.com/sector7g/WANabee/blob/HEAD/CONTRIBUTING.md).
