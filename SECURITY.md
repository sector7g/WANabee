# Security

## Supported versions

WANabee™ is in beta. Security fixes go into the latest release only.

## Reporting a vulnerability

Please report security problems privately, through GitHub: on the repository's **Security**
tab, choose **Report a vulnerability**. Don't open a public issue.

Include what you found, how to reproduce it, and the version (`wanabee --version`). You'll get a
reply acknowledging the report, and a fix or a plan in a timely manner, depending on severity.

## Scope and design notes

WANabee changes a host's network configuration, so it is built for administrators on a lab or
test network:

- `apply` and `clear` need root.
- The web GUI accepts only Linux accounts with sudo rights, checked through PAM. `root` (and any
  other account with user ID 0) can't sign in, and its password is never checked. There are no
  shared passwords or tokens, and every change is logged under the person's name.
- HTTPS by default (HTTP requests are redirected to it); passwords are never accepted over plain
  HTTP except on loopback.
- Sessions: random 256-bit IDs in `HttpOnly`, `SameSite=Strict` (and, over HTTPS, `Secure`)
  cookies, ending after 8 hours or on sign-out. Repeated failed sign-ins from one address are
  locked out for a few minutes.
- Every state-changing request needs a custom header (cross-site request forgery protection), and
  responses carry a strict Content Security Policy and anti-framing, no-sniff and no-cache headers.
- Inputs are checked before use: backends must be a valid host and port, profiles are chosen by
  name from the profiles folder only, and commands are run directly, never through a shell.
- Request size, time to send a request, and concurrent connections are limited.
- Anyone signed in can change the host's network configuration and make test connections to any
  host and port (to measure paths). Don't expose the GUI beyond networks you trust.

## OWASP Top 10 review

The web GUI and its service (`wanabee-web`) were reviewed against the
[OWASP Top 10:2025](https://owasp.org/Top10/2025/) for release 0.5.0 (November 2026). The review
read the server, sign-in and page code, fixed what it found, and added automated tests for each
fix; those tests run with `cargo test`. The results below are after remediation. The GUI was also
exercised in a browser: sign-in through PAM, failed sign-in, error pages, the HTTPS redirect, and
the page working under the Content Security Policy.

| Category | Result | How it is addressed | Tests |
|---|---|---|---|
| A01 Broken Access Control (including SSRF) | Pass | Every API request needs a signed-in session; only accounts with sudo rights can sign in, and never root. Profiles are chosen by name from the profiles folder only, never by path (fixed in 0.5.0). Making test connections to any host and port (Measure a path) is intended for signed-in administrators. | `page_me_and_auth_gates`, `the_gui_takes_profile_names_never_paths`, `sudo_rules` |
| A02 Security Misconfiguration | Pass | HTTPS by default, and `http://` redirects to it; plain HTTP is only allowed on loopback. Strict Content Security Policy (added in 0.5.0), `X-Frame-Options: DENY`, `nosniff`, `no-store`, `no-referrer` and HSTS headers. Errors shown to browsers reveal no internals. | `browsers_get_pages_and_the_api_keeps_json`, `plain_http_on_the_https_port_is_sent_to_https`, `http_parsing` |
| A03 Software Supply Chain Failures | Pass, with one check pending | A small set of dependencies, pinned by `Cargo.lock` and built from vendored sources; their licenses are listed in `NOTICE`. **Pending:** an automated scan against the RustSec advisory database (`cargo audit`), to run once the repository is public. | |
| A04 Cryptographic Failures | Pass | TLS through rustls (TLS 1.2 and 1.3 only). Session IDs are 256 bits from the kernel's random source. Cookies are `HttpOnly`, `SameSite=Strict` and `Secure` over HTTPS. The self-signed key is kept in a root-only folder. No passwords are stored: they are checked by PAM. | `tokens`, `pam_login_cookie_and_logout` |
| A05 Injection | Pass | Commands run directly, never through a shell. Backends must be a valid IP address or host name and a port from 1 to 65535, so nothing can be added to HAProxy's configuration (fixed in 0.5.0). Addresses, client blocks, profile names and user names are checked before use. Everything the page displays is escaped. | `host_port`, `dry_run_and_validation`, `usernames` |
| A06 Insecure Design | Pass | Only sudo-capable accounts, each signing in as themselves (shared-token sign-in removed in 0.5.0). One change at a time. A failed apply restores the previous state. No emulation survives a reboot. | `login_flow` |
| A07 Authentication Failures | Pass | PAM with the system's own password rules. Ten failed attempts from one address lock it out for a few minutes, and each failure is slowed down. Sessions are new on every sign-in, expire after 8 hours and end on sign-out. | `sessions_and_lockout`, `pam_login_cookie_and_logout`, `pam_rejects_unknown_service_without_crashing`, `root_never_signs_in` |
| A08 Software or Data Integrity Failures | Pass | Requests that change anything need a custom header and a same-site cookie (cross-site request forgery protection). Input is parsed strictly: JSON with size limits, and profile files with a strict YAML subset that rejects anything unexpected. | `page_me_and_auth_gates`, `http_parsing` |
| A09 Security Logging & Alerting Failures | Pass | The conditions log records sign-ins, failed sign-ins (with the source address), and every apply, clear, profile save and delete, under the person's name. Records are JSON, so they can't be forged with crafted input. | `pam_login_cookie_and_logout` |
| A10 Mishandling of Exceptional Conditions | Pass | Errors fail closed: no session means no access. A failing request returns an error without taking the server down. Request size, the time to send a request (20 seconds, added in 0.5.0) and concurrent connections are all limited. Slow or stalled clients can't block others. | `a_request_must_arrive_within_the_deadline`, `stalled_client_does_not_block_https`, `http_parsing` |

This review covers the web GUI and its service. The command line and `wanabee-tune` run only as
root on the host itself and take no network input, apart from the measurements they make.
