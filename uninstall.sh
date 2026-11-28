#!/usr/bin/env bash
# © 2026 Gregory Butler & Sector 7G Consulting LLC
# SPDX-License-Identifier: MIT
# Remove WANabee from this host, the way Linux package managers do:
#
#   sudo ./uninstall.sh           remove WANabee, keep its configuration and the conditions log
#   sudo ./uninstall.sh --purge   remove everything, configuration and conditions log included
#
# Either way it clears every emulation (restoring NIC offloads), stops and removes the services,
# detaches WANabee from HAProxy (restarting HAProxy only if it was running with WANabee's file),
# and removes the programs. --purge also deletes /etc/wanabee (profiles, web.conf, certificate),
# /etc/pam.d/wanabee and /var/lib/wanabee (the conditions log). HAProxy itself,
# /etc/haproxy/haproxy.cfg and anything outside these paths are never touched.
set -uo pipefail

PURGE=0
case "${1:-}" in
  "") ;;
  --purge) PURGE=1 ;;
  -h|--help) sed -n '4,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
  *) echo "unknown option '$1'"; echo "usage: sudo ./uninstall.sh [--purge]"; exit 2 ;;
esac
[ $# -le 1 ] || { echo "usage: sudo ./uninstall.sh [--purge]"; exit 2; }
[ "$(id -u)" -eq 0 ] || { echo "run with sudo"; exit 1; }

BIN=/usr/local/bin/wanabee
BINS="/usr/local/bin/wanabee /usr/local/bin/wanabee-tune /usr/local/bin/wanabee-web"
STATE=/run/wanabee/state.json
LOG=/var/lib/wanabee/conditions.log

step() { echo; echo "== $*"; }
say() { echo "   $*"; }
# remove <path> <what it is>: removes a file or folder and says so; silent if it isn't there
remove() {
  [ -e "$1" ] || [ -L "$1" ] || return 0
  rm -rf -- "$1" && say "removed $1  ($2)" || say "could not remove $1"
}

# What the configuration holds, for the messages: "30 profiles, 2 of them yours or edited"
profiles_summary() {
  local total=0 own=0 f base
  for f in /etc/wanabee/profiles/*.yaml; do
    [ -e "$f" ] || continue
    total=$((total + 1))
    base=/etc/wanabee/profiles/default/$(basename "$f")
    if [ ! -f "$base" ] || ! cmp -s "$f" "$base"; then own=$((own + 1)); fi
  done
  if [ $own -eq 0 ]; then echo "$total profiles, all as shipped"
  elif [ $own -eq 1 ]; then echo "$total profiles, 1 of them yours or edited"
  else echo "$total profiles, $own of them yours or edited"; fi
}
log_summary() {
  local n
  n=$(wc -l < "$LOG" 2>/dev/null || echo 0)
  echo "$n records"
}

if [ $PURGE -eq 1 ]; then
  echo "Purging WANabee: removing it completely, including its configuration and the conditions log."
  if [ -d /etc/wanabee ] || [ -e "$LOG" ]; then
    echo "This deletes:"
    [ -d /etc/wanabee/profiles ] && say "/etc/wanabee/profiles  ($(profiles_summary))"
    [ -e /etc/wanabee/web.conf ] && say "/etc/wanabee/web.conf  (web GUI options)"
    [ -d /etc/wanabee/tls ] && say "/etc/wanabee/tls  (the web GUI's self-signed certificate)"
    [ -e "$LOG" ] && say "$LOG  ($(log_summary))"
  fi
else
  echo "Removing WANabee. Its configuration and the conditions log are kept;"
  echo "run 'sudo ./uninstall.sh --purge' to delete those too."
fi

# 1. Emulations. `wanabee clear` tears down the tc tree and restores the offloads it saved.
step "Clearing emulations"
if [ -x "$BIN" ] && "$BIN" clear 2>&1 | sed 's/^/   /'; then
  :
else
  say "wanabee clear unavailable or failed; removing the tc trees directly"
  ifaces=$(grep -ho '"iface": *"[^"]*"' "$STATE" /var/lib/wanabee/state.json 2>/dev/null | sed 's/.*"\([^"]*\)"$/\1/' | sort -u)
  for i in $ifaces; do
    tc qdisc del dev "$i" root 2>/dev/null && say "removed the tc rules on $i"
    tc qdisc del dev "$i" ingress 2>/dev/null
  done
  [ -n "$ifaces" ] && say "NIC offloads were not restored; turn them back on with ethtool -K if needed"
fi
tc qdisc del dev ifb0 root 2>/dev/null
ip link del ifb0 2>/dev/null && say "removed the ifb0 device"

# 2. Services
step "Removing services"
for svc in wanabee-web wanabee-tune wanabee-controller; do
  unit=/etc/systemd/system/$svc.service
  [ -e "$unit" ] || continue
  if systemctl is-active --quiet "$svc" 2>/dev/null; then
    systemctl stop "$svc" 2>/dev/null && say "stopped $svc"
  fi
  systemctl disable --quiet "$svc" 2>/dev/null
  remove "$unit" "the $svc service"
done
remove /run/wanabee "running state"

# 3. HAProxy: WANabee's file and the drop-in that loads it (in /run; older versions used /etc)
step "Detaching HAProxy"
haproxy_had=0
for pid in $(pgrep -x haproxy 2>/dev/null); do
  tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep 'wanabee\.cfg\|/run/wanabee/' >/dev/null && haproxy_had=1
done
remove /run/systemd/system/haproxy.service.d/wanabee.conf "makes HAProxy load WANabee's file"
remove /etc/haproxy/wanabee.cfg "WANabee's HAProxy file from an older version"
remove /etc/systemd/system/haproxy.service.d/wanabee.conf "drop-in from an older version"
rmdir /run/systemd/system/haproxy.service.d /etc/systemd/system/haproxy.service.d 2>/dev/null
systemctl daemon-reload 2>/dev/null
# Restart only a HAProxy that was running with WANabee's file; a stopped one stays stopped
if [ $haproxy_had -eq 1 ]; then
  systemctl restart haproxy && say "restarted HAProxy without WANabee's frontends" \
    || say "HAProxy didn't restart; see: systemctl status haproxy"
else
  say "HAProxy wasn't running with WANabee's frontends; left as it was"
fi

# 4. Programs
step "Removing programs"
for b in $BINS; do remove "$b" "program"; done
remove /etc/modules-load.d/wanabee.conf "module list from an older version"

# 5. Configuration and the conditions log: only with --purge
if [ $PURGE -eq 1 ]; then
  step "Removing configuration and the conditions log"
  remove /etc/wanabee "profiles, web.conf and certificate"
  remove /etc/pam.d/wanabee "web GUI sign-in"
  remove /etc/default/wanabee-web "web GUI options from an older version"
  remove /var/lib/wanabee "the conditions log"
fi

# 6. Verify
step "Checking"
left=0
check="$BINS /run/wanabee /etc/haproxy/wanabee.cfg /run/systemd/system/haproxy.service.d/wanabee.conf
       /etc/systemd/system/haproxy.service.d/wanabee.conf /etc/modules-load.d/wanabee.conf
       /etc/systemd/system/wanabee-web.service /etc/systemd/system/wanabee-tune.service
       /etc/systemd/system/wanabee-controller.service"
[ $PURGE -eq 1 ] && check="$check /etc/wanabee /etc/pam.d/wanabee /etc/default/wanabee-web /var/lib/wanabee"
for p in $check; do
  [ -e "$p" ] && { say "still present: $p"; left=1; }
done
systemctl list-units --all --no-legend 'wanabee*' 2>/dev/null | grep . >/dev/null && { say "a wanabee unit is still loaded"; left=1; }
for pid in $(pgrep -x haproxy 2>/dev/null); do
  tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep 'wanabee\.cfg\|/run/wanabee/' >/dev/null && { say "haproxy (pid $pid) still runs with WANabee's file"; left=1; break; }
done
if tc qdisc show 2>/dev/null | grep 'netem' >/dev/null; then say "a netem qdisc remains (tc qdisc show); not necessarily WANabee's"; fi
[ $left -eq 0 ] && say "nothing of WANabee's is left running or loaded"

# 7. Summary
echo
if [ $PURGE -eq 0 ]; then
  kept=0
  for p in /etc/wanabee /etc/pam.d/wanabee /etc/default/wanabee-web "$LOG"; do [ -e "$p" ] && kept=1; done
  if [ $kept -eq 1 ]; then
    echo "Kept (installing WANabee again picks these up):"
    [ -d /etc/wanabee/profiles ] && say "/etc/wanabee/profiles  ($(profiles_summary))"
    [ -e /etc/wanabee/web.conf ] && say "/etc/wanabee/web.conf  (web GUI options)"
    [ -d /etc/wanabee/tls ] && say "/etc/wanabee/tls  (the web GUI's self-signed certificate)"
    [ -e /etc/pam.d/wanabee ] && say "/etc/pam.d/wanabee  (web GUI sign-in)"
    [ -e /etc/default/wanabee-web ] && say "/etc/default/wanabee-web  (web GUI options from an older version)"
    [ -e "$LOG" ] && say "$LOG  ($(log_summary))"
    echo "To delete them too: sudo ./uninstall.sh --purge"
  fi
fi
echo "Left alone: HAProxy and /etc/haproxy/haproxy.cfg, the packages WANabee needed, any"
echo "certificate or key kept outside /etc/wanabee (for example in /etc/ssl), and this folder."
if [ $left -eq 0 ]; then
  [ $PURGE -eq 1 ] && echo "WANabee purged." || echo "WANabee removed."
else
  echo "WANabee removed, with the leftovers listed above."
  exit 1
fi
