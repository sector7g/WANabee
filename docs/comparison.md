# Comparison

How WANabee™ compares with the emulators people usually look at first. Facts about other products
come from their own public pages and resellers' listings (see [Sources](#sources)), not from
hands-on testing, and were checked in November 2026.

## Contents

- [In short](#in-short)
- [WANem](#wanem)
- [Toxiproxy](#toxiproxy)
- [Commercial emulators](#commercial-emulators)
- [Sources](#sources)

## In short

What sets WANabee apart from all of them:

- **Baseline compensation.** WANabee measures the real network underneath and adds only the
  difference, continuously. None of the others accounts for the network that's already there.
- **Real packets, no appliance.** The Linux kernel impairs real packets, through a proven proxy
  (HAProxy) or on the server itself. There's nothing to cable in and no network change to request.
- **TCP and UDP**, with 30 profiles that cite their sources.
- **Secure by default**: Rust, sign-in for administrators only, nothing running at boot, and a
  web GUI reviewed against the OWASP Top 10.
- **Free**, under the MIT License.

## WANem

[WANem](https://wanem.sourceforge.net/main.html) was the go-to free WAN emulator for years. It's
been abandoned.

- Its newest release is still the **3.0 beta**, a remastered Knoppix live CD.
- Users on its forum are [asking when a version with security patches](https://sourceforge.net/p/wanem/activity)
  will come. None has.
- It works as a bridge or router, so it has to be cabled or routed into the path.
- It has no compensation for the real network.

## Toxiproxy

[Toxiproxy](https://github.com/Shopify/toxiproxy) is maintained by Shopify, and it's good at what
it was built for, which is developers injecting faults into one service's connections from inside an
automated test suite. It runs on Linux, macOS and Windows, and has client libraries in about ten
languages. If that's the job, it does it well.

WANabee goes further:

- **Packets, not a byte stream.** Toxiproxy is a TCP proxy written in Go, and it impairs the data
  inside its own proxy. It can't lose, reorder, duplicate or corrupt real packets, so TCP never
  has to recover from anything. WANabee has the kernel do all of that to real packets.
- **UDP.** Toxiproxy proxies TCP only. WANabee emulates UDP too, in standalone mode.
- **Compensation.** Toxiproxy has no model of the real network underneath.
- **The proxy is optional.** Toxiproxy only works as a proxy, and it's its own. WANabee's proxy mode
  uses HAProxy, a proven proxy, and it's optional. Standalone mode needs no proxy at all. netem
  works on the frames leaving and entering the server's own network interface, in effect
  emulating the link itself, which is also how WANabee handles UDP. netem could impair every
  frame on the interface; WANabee narrows it to one port (and optionally one client) by design,
  to keep tests focused and management traffic such as SSH unaffected.
- **Security.** Toxiproxy's control API has no sign-in. WANabee's GUI accepts only administrators,
  signing in as themselves, and logs every change under their name.
- **No code to write.** Toxiproxy is driven from test code. WANabee drops onto a host like an
  appliance and is run from a command line or a web GUI, which suits IT, network and test teams.

## Commercial emulators

The commercial emulators, such as [Apposite Netropy](https://www.apposite-tech.com/?p=1694),
[iTrinegy NE-ONE](https://www.neox-networks.com/downloads/NE-ONE-Family%20Flex-Product-Sheet.pdf)
and [Keysight Network Emulator 3](https://keysight.com/it/en/products/network-test/network-test-hardware/network-emulator-3.html),
are appliances or virtual machines that sit inline between network segments.

Where they lead:

- **Line rate**: up to 100 Gbit/s on dedicated hardware.
- **Scripted scenarios**: conditions that change over time, outages, recorded network profiles.
- **Packet capture** and background traffic, on some models.
- **Vendor support**, under a yearly maintenance contract.

What they cost:

- An Apposite Netropy N91 for 1 Gbit/s lists at **&#36;34,495**, and a Netropy 100G2 at
  **&#36;161,668**, through a public reseller.
- Most others are sold by quote only, so you have to call to find out.
- Their public product material doesn't describe compensating for the real network.

If you need 100 gigabits at line rate, buy the hardware. If you need realistic WAN conditions in
front of an application, try WANabee before spending tens of thousands of dollars. It likely
does everything you need, and it delivers the conditions you asked for, compensated for the
network underneath.

## Sources

- WANem: [project home page](https://wanem.sourceforge.net/main.html) (release 3.0 beta, Knoppix
  based) and [SourceForge activity](https://sourceforge.net/p/wanem/activity) (forum requests for
  security updates).
- Toxiproxy: [repository](https://github.com/Shopify/toxiproxy) and
  [package documentation](https://pkg.go.dev/github.com/Shopify/Toxiproxy@v1.2.0) ("a TCP proxy
  written in Go").
- Apposite Netropy list prices: SHI listings for the
  [Netropy N91, 1 Gbit/s](https://texas.gs.shi.com/product/27606380/NETROPY-N91-WAN-EMULATOR-1GPRODUCT-LICENSE-REQUIRED-WPURCHASE)
  and the [Netropy 100G2](https://texas.gs.shi.com/product/50231063/NETROPY-100G2-100G-100GBPS-NETWORK-EMULATION-HARDWARE-4PS).
- Product features: the vendors' pages linked above.
