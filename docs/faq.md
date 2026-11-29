# Frequently asked questions

## Contents

- [How does WANabee™ compare with other emulators?](#how-does-wanabee-compare-with-other-emulators)
- [Why does WANabee use HAProxy? Isn't it a load balancer?](#why-does-wanabee-use-haproxy-isnt-it-a-load-balancer)
- [What overhead or skew does WANabee itself add?](#what-overhead-or-skew-does-wanabee-itself-add)
- [Can WANabee be used alongside an existing HAProxy?](#can-wanabee-be-used-alongside-an-existing-haproxy)
- [Why doesn't WANabee operate as a bridge or router, as other emulators do?](#why-doesnt-wanabee-operate-as-a-bridge-or-router-as-other-emulators-do)
- [What about UDP?](#what-about-udp)
- [Is IPv6 supported?](#is-ipv6-supported)
- [Why doesn't WANabee require a dedicated management interface?](#why-doesnt-wanabee-require-a-dedicated-management-interface)
- [Can I run it on Linux distributions other than Debian and Ubuntu?](#can-i-run-it-on-linux-distributions-other-than-debian-and-ubuntu)
- [Are there Windows or Mac versions?](#are-there-windows-or-mac-versions)
- [Is it better on a type 1 or a type 2 hypervisor?](#is-it-better-on-a-type-1-or-a-type-2-hypervisor)
- [Are there container images?](#are-there-container-images)

## How does WANabee compare with other emulators?

In short, it's the only one that compensates for the network already underneath, it works with
real packets without an appliance in the path, it handles TCP and UDP, and it's free.
[Comparison](comparison.md) covers WANem, Toxiproxy and the commercial emulators point by point.

## Why does WANabee use HAProxy? Isn't it a load balancer?

Every load balancer is a proxy at heart. What makes one a load balancer is a backend with more than
one server behind it, that is, a cluster. WANabee gives each emulation a single backend, so HAProxy
acts purely as a proxy.

HAProxy suits that role because of its long history as a high-performance intermediary. It adds
very little delay of its own, so what you measure comes from the emulation and not from the proxy,
and that keeps the test valid. WANabee also runs HAProxy only in TCP mode (Layer 4), never in HTTP
mode (Layer 7). HAProxy relays the bytes between the client's connection and the server's without
reading or changing them.

An emulation without a backend (local mode, see [apply](cli.md#apply)) doesn't use HAProxy at all.
It impairs a service already listening on the host.

## What overhead or skew does WANabee itself add?

Virtually none. WANabee sets up the Linux kernel's own traffic control (`tc`, its queueing
disciplines and `netem`), and the kernel does the shaping. No packet passes through WANabee's own
code, unlike emulators that relay traffic through a program of their own. WANabee's programs are
written in Rust, which makes them fast and also memory- and type-safe.

Two small things do run alongside an emulation:

- **HAProxy**, when the emulation has a backend. It's one extra hop on the host, and a very light
  one (see the question above). Local mode doesn't use it.
- **`wanabee-tune`**, when the emulation uses continuous compensation. It opens one short TCP
  connection to the backend (or the `--probe` host) every 0.2 s to measure the real path, and adjusts netem at most every
  2 s (see [Continuous compensation](compensation.md#continuous-compensation)). Other modes don't
  run it.

`wanabee-tune` is also a good example of why WANabee is written in Rust. It runs for as long as
the emulation does, timing connections and recalculating medians, jitter and averages for every
emulation, many times a second. Rust compiles to native code and has no garbage collector, so the
program doesn't pause unpredictably while it times a connection, and its own delays don't end up
in the measurements. An interpreted language such as Python runs the same work more slowly and
with less predictable timing, which would add skew to the very numbers compensation depends on.

## Can WANabee be used alongside an existing HAProxy?

Yes, and the simplest way is local mode. Local mode impairs a service already listening on a port
of this host, and an existing HAProxy frontend is exactly that. WANabee then leaves HAProxy alone
entirely, with no changes to its configuration and no reloads or restarts. For example, assuming
the existing frontend listens on `192.0.2.10:8443` and its backend server is `198.51.100.20:443`
(replace them with your own):

```sh
sudo wanabee apply rtt-80 -l --listener 192.0.2.10:8443 --probe 198.51.100.20:443
```

`--probe` points compensation at the backend server, so WANabee can measure the real path and
subtract it. Without `--probe`, local mode isn't compensated.

Keep in mind that an emulation affects everyone who connects to that port. On a HAProxy that
serves real users, they'd get the emulated network too. `--client` doesn't help there, because it
drops every other client's packets to the port rather than letting them through unimpaired. The
better approach is a frontend of its own for testing, on a separate port with the same backend,
added to your `haproxy.cfg`, and the emulation applied to that port.

Local mode impairs the frontend side, the connection between the clients and HAProxy. That delays
the whole round trip, since every request and response crosses it. It can't impair the backend
side on its own, because WANabee matches traffic by the port this host listens on, and HAProxy's
connections to its servers go out to the servers' ports.

WANabee's proxy mode also works on a host with an existing HAProxy. WANabee doesn't run a second
HAProxy and never edits `haproxy.cfg`. It has the existing HAProxy service load WANabee's own file,
`/run/wanabee/haproxy.cfg`, as well. Clearing the last emulation, or rebooting, returns HAProxy to
your configuration alone. Two cautions apply.

- **Ports**: WANabee refuses a port that's already listening, whether HAProxy or anything else has
  it. If your configuration has a frontend on the port that isn't active at the moment, WANabee
  applies the emulation with a warning, since the two would clash once that frontend starts.
- **Restarts**: the first emulation restarts HAProxy, which drops the connections open at the
  time. Later changes are graceful reloads.

## Why doesn't WANabee operate as a bridge or router, as other emulators do?

To avoid unnecessary complexity. Putting a bridge or router into a network path means recabling,
new VLANs or routes, and usually other teams and change requests, all before the first test can
run. WANabee works without any of that, in one of two ways.

- **With HAProxy (proxy mode)**: WANabee is an intermediary appliance like other emulators, but as
  a TCP proxy rather than a bridge or router. Clients connect to the proxy instead of the backend,
  and that's the only change. The network itself stays as it is.
- **Standalone (local mode)**: WANabee runs on the server's own host and impairs a service already
  listening there, as in the previous question. Nothing changes for the clients or the network.

In either mode, traffic WANabee isn't emulating passes through untouched.

## What about UDP?

WANabee emulates UDP as well as TCP. The shaping is done by the Linux kernel's own traffic
control, which handles UDP just as it handles TCP, with the same delay, jitter, rate and loss
settings and the same profiles.

UDP only needs WANabee standalone (local mode), running on the host that serves the traffic, with
UDP, or TCP and UDP together, chosen for the port. For example, assuming the host's address is
`192.0.2.10` and the service uses port `5004` (replace them with your own), this emulates a poor
LTE link for its UDP traffic.

```sh
sudo wanabee apply lte-poor -l --listener 192.0.2.10:5004 --protocol udp
```

In the web GUI, choose **No proxy**, then **UDP** or
**TCP and UDP** under **Traffic to impair**. Compensation works as it does for any local
listener. Give `--probe` a host and TCP port beyond this one, and WANabee measures the real path
and subtracts it.

Proxy mode stays TCP only, since HAProxy proxies TCP.

## Is IPv6 supported?

WANabee accepts IPv6 addresses wherever it takes an address (in brackets with a port, for example
`[2001:db8::10]:8443`), and its tc filters match IPv6 traffic as well as IPv4. Testing so far has
been on IPv4 networks, though, so treat IPv6 as untested until a release says otherwise.
[Reporting a problem](troubleshooting.md#reporting-a-problem) is especially welcome if you try it.

## Why doesn't WANabee require a dedicated management interface?

Because it only touches the ports you emulate. Every emulation is matched by its port, and all
other traffic on the same interface, including your SSH session and the web GUI, goes through an
untouched default path. So one interface is enough, and you can manage the host over the same
interface you're emulating on.

Two cautions apply. Don't emulate the port you're managing the host through (an emulation on port
22 slows your own SSH session too), and the GUI refuses to emulate its own port. You're free to
use a separate management interface if you prefer to keep management traffic apart.

## Can I run it on Linux distributions other than Debian and Ubuntu?

WANabee is tested on Debian 13, and other current Debian and Ubuntu releases are expected to work.
Others, including the Red Hat family, may work but aren't supported yet. The things that would get in the way are:

- **glibc**: the programs need glibc 2.35 or later. Red Hat Enterprise Linux 9 ships
  [glibc 2.34](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html-single/9.2_release_notes/index),
  so they won't start there. Check yours with `ldd --version`.
- **netem**: on RHEL 9 the `sch_netem` module comes in the separate
  [`kernel-modules-extra`](https://support-site.gremlin.com/support/solutions/articles/151000193972-redhat-9-installation-requirements)
  package, and `tc` in `iproute-tc`.
- **The installer**: `install.sh` names Debian packages in its messages and sets up GUI sign-in
  with Debian's PAM files (`common-auth`, `common-account`). Red Hat systems use `system-auth`
  instead, so `install.sh` stops there.
- **HAProxy**: WANabee hooks its configuration into HAProxy through the systemd unit, which is
  tested with Debian's HAProxy package only.

Where the programs do run, `wanabee validate` checks for the kernel modules, `tc` and HAProxy.

## Are there Windows or Mac versions?

No. WANabee is built on the Linux kernel's traffic control (`tc`, its queueing disciplines and
`netem`), which exist only on Linux. To use it from a Windows or Mac machine, run it in a Linux
virtual machine and put that VM in the path you want to test.

## Is it better on a type 1 or a type 2 hypervisor?

Either works. In a virtual machine, WANabee changes only the VM's own virtual network interfaces.
It can't reach the hypervisor host's physical interface, whichever type of hypervisor it is.

What does differ is timing. netem delays packets with kernel timers, so its accuracy depends on
the VM getting CPU time promptly. A type 1 hypervisor (Proxmox VE, VMware ESXi, Hyper-V) usually
gives steadier timing. A type 2 hypervisor (VirtualBox, VMware Workstation) on a busy desktop or
laptop can add jitter of its own, on top of what the profile asks for. WANabee is developed and
tested on Proxmox VE. Whichever you use, give the VM dedicated CPU and avoid overcommitting the
host.

## Are there container images?

Not yet, but they may come in a future release. There's no known incompatibility between WANabee
and containers, but WANabee hasn't been tested in one, and a few things work differently there:

- **Privileges**: the container needs the `NET_ADMIN` capability to change traffic control.
- **Kernel modules**: a container can't load them. `sch_netem`, `sch_htb`, `ifb`, `cls_flower`
  and `act_mirred` must already be loaded on the host.
- **Which interfaces**: WANabee shapes the interfaces in the container's network namespace. With
  host networking (`--network host`), that's the host's own interfaces.
- **Services**: WANabee starts HAProxy and `wanabee-tune` through systemd, and the GUI signs in
  through PAM. Most container images have neither.
- **Shared resources**: netem's queues and timers run in the host's kernel, so they use the host's
  memory and CPU. Fast or long emulations can hold a lot of traffic in memory at once (see
  [Sizing the queue](how-it-works.md#sizing-the-queue)), and that's shared with everything else on
  the host.
