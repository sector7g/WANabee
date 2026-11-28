#!/usr/bin/env bash
# © 2026 Gregory Butler & Sector 7G Consulting LLC
# SPDX-License-Identifier: MIT
# Install or upgrade WANabee on a Debian/Ubuntu host: sudo ./install.sh
# Expects the wanabee, wanabee-tune and wanabee-web binaries and the profiles/ folder next to this script.
# Only needed for a first install, or when the services or PAM file change; to update, swap the binaries.
set -euo pipefail
[ "$(id -u)" -eq 0 ] || { echo "run with sudo"; exit 1; }
cd "$(dirname "$0")"
BINS="wanabee wanabee-tune wanabee-web"
for b in $BINS; do
  [ -f "$b" ] || { echo "no '$b' binary next to install.sh"; exit 1; }
  [ -x "$b" ] || chmod +x "$b"      # a copy from Windows loses the execute bit
done
ls profiles/*.yaml >/dev/null 2>&1 || { echo "no profiles/ folder next to install.sh"; exit 1; }

# Prerequisites: checked, never installed. Install anything missing yourself, then re-run.
missing=()
need() {  # need <command> <Debian package>
  command -v "$1" >/dev/null 2>&1 || missing+=("$1 (package $2)")
}
need haproxy   haproxy
need tc        iproute2
need ip        iproute2
need ss        iproute2
need ethtool   ethtool
need ping      iputils-ping
need openssl   openssl
need sudo      sudo
need modprobe  kmod
need modinfo   kmod
need systemctl systemd
ldconfig -p 2>/dev/null | grep 'libpam\.so\.0' >/dev/null || missing+=("libpam.so.0 (package libpam0g)")
[ -f /etc/pam.d/common-auth ] || missing+=("/etc/pam.d/common-auth (package libpam-runtime)")
if command -v haproxy >/dev/null 2>&1; then
  hv=$(haproxy -v 2>/dev/null | sed -n 's/.*version \([0-9]*\)\.\([0-9]*\).*/\1 \2/p' | head -1)
  set -- $hv
  if [ -z "${1:-}" ] || [ "$1" -lt 2 ] || { [ "$1" -eq 2 ] && [ "$2" -lt 4 ]; }; then
    missing+=("HAProxy 2.4 or later (found: ${1:-?}.${2:-?})")
  fi
fi
./wanabee --version >/dev/null 2>&1 || missing+=("a system that can run this build (glibc 2.35 or later, x86_64)")
if [ ${#missing[@]} -gt 0 ]; then
  echo "WANabee can't be installed yet. Missing:"
  printf '  - %s\n' "${missing[@]}"
  echo "Nothing was changed."
  exit 1
fi

# An older WANabee kept its emulation state in /var/lib/wanabee and /etc: clear it with the old
# program before replacing it, so nothing it set up is left behind.
if [ -f /var/lib/wanabee/state.json ] && [ -x /usr/local/bin/wanabee ]; then
  /usr/local/bin/wanabee clear || echo "warning: the old version's 'wanabee clear' failed; check: tc qdisc show"
fi

# The programs: the CLI, continuous compensation, and the optional web GUI
for b in $BINS; do
  install -m 755 "$b" "/usr/local/bin/$b.new"
  mv -f "/usr/local/bin/$b.new" "/usr/local/bin/$b"
done
mkdir -p /etc/wanabee/profiles/default /var/lib/wanabee

# Profiles are configuration: plain files in /etc/wanabee/profiles, nothing compiled in.
# /etc/wanabee/profiles/default always holds a pristine copy of the shipped set (replaced on
# every install; WANabee does not load from it). A profile in /etc/wanabee/profiles is copied
# in only if it is missing, so your edits are never overwritten.
rm -f /etc/wanabee/profiles/default/*.yaml
for f in profiles/*.yaml; do
  install -m 444 "$f" "/etc/wanabee/profiles/default/$(basename "$f")"
  dst=/etc/wanabee/profiles/$(basename "$f")
  [ -e "$dst" ] || install -m 644 "$f" "$dst"
  [ -e "$dst.dist" ] && rm -f "$dst.dist"   # replaced by profiles/default (0.2.10 and earlier)
done

# Web GUI options live with the rest of the configuration (moved from /etc/default)
[ -f /etc/default/wanabee-web ] && [ ! -f /etc/wanabee/web.conf ] && mv /etc/default/wanabee-web /etc/wanabee/web.conf

# Web GUI sign-in: the host's normal password checks (Debian common-auth/account)
if [ ! -f /etc/pam.d/wanabee ]; then
  printf '# WANabee web GUI sign-in\n@include common-auth\n@include common-account\n' > /etc/pam.d/wanabee
fi

# Services: installed, never enabled. `wanabee apply` starts what it needs for the current boot and
# `wanabee clear` stops it, so a reboot always returns the host to its default state (D-28).
if [ ! -f /etc/wanabee/web.conf ]; then
  cat > /etc/wanabee/web.conf <<'CONF'
# Options for wanabee-web (the optional GUI), e.g.:
#   WANABEE_WEB_ARGS="--listen 0.0.0.0:8080"
#   WANABEE_WEB_ARGS="--cert /etc/ssl/certs/me.pem --key /etc/ssl/private/me.key"
WANABEE_WEB_ARGS=""
CONF
fi
cat > /etc/systemd/system/wanabee-web.service <<'UNIT'
[Unit]
Description=WANabee web GUI (optional)
After=network-online.target haproxy.service
Wants=network-online.target

[Service]
Type=notify
EnvironmentFile=-/etc/wanabee/web.conf
ExecStart=/usr/local/bin/wanabee-web $WANABEE_WEB_ARGS
Restart=always
RestartSec=2
Environment=NO_COLOR=1

[Install]
WantedBy=multi-user.target
UNIT
cat > /etc/systemd/system/wanabee-tune.service <<'UNIT'
[Unit]
Description=WANabee continuous compensation
After=network-online.target haproxy.service
Wants=network-online.target

[Service]
Type=notify
ExecStart=/usr/local/bin/wanabee-tune
Restart=always
RestartSec=2
Environment=NO_COLOR=1

[Install]
WantedBy=multi-user.target
UNIT

# Left by older versions: anything that survived reboots
if [ -f /etc/systemd/system/wanabee-controller.service ]; then
  systemctl disable --now wanabee-controller 2>/dev/null || true
  rm -f /etc/systemd/system/wanabee-controller.service
fi
haproxy_had_old=0
for pid in $(pgrep -x haproxy 2>/dev/null); do
  tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep '/etc/haproxy/wanabee\.cfg' >/dev/null && haproxy_had_old=1
done
rm -f /etc/systemd/system/haproxy.service.d/wanabee.conf /etc/haproxy/wanabee.cfg \
      /etc/modules-load.d/wanabee.conf /var/lib/wanabee/state.json /var/lib/wanabee/.lock
rmdir /etc/systemd/system/haproxy.service.d 2>/dev/null || true
systemctl daemon-reload
if [ $haproxy_had_old -eq 1 ]; then
  systemctl restart haproxy && echo "restarted haproxy without WANabee's old files" \
    || echo "warning: haproxy didn't restart; see: systemctl status haproxy"
fi

# Off at boot. Running services are restarted on the new binaries; stopped ones stay stopped.
systemctl disable --quiet wanabee-tune wanabee-web 2>/dev/null || true
for svc in wanabee-tune wanabee-web; do
  systemctl is-active --quiet "$svc" && systemctl restart "$svc"
done
haproxy_boot=$(systemctl is-enabled haproxy 2>/dev/null || true)

echo "Installed: $(wanabee --version)"
echo "Nothing runs until you apply: wanabee apply starts HAProxy and wanabee-tune as needed; wanabee clear stops them."
echo "Optional web GUI, until the next reboot: sudo systemctl start wanabee-web   (https://<this-host>:8080)"
[ "$haproxy_boot" = enabled ] && echo "Note: haproxy is enabled at boot; for a reboot to leave it off: sudo systemctl disable haproxy"
echo "Next:  wanabee validate"
