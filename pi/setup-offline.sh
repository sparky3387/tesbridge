#!/bin/sh
# Make a bridge with no uplink look enough like the internet that a car will
# stay on its access point, and give the frontend a name the car's browser is
# willing to open.
#
# Two problems, both of them the car's rules rather than ours, and both solved
# with a few dnsmasq records and one nat rule.
#
# The first is that a Tesla will not keep a network that cannot prove the
# internet is there. It resolves a handful of well known names, fetches
# http://connman.vn.tesla.services/online/status.html, and on any failure tells
# the driver "The Internet is unreachable" and releases its lease. The names
# below are pointed at an address this Pi answers for, and online-check.py
# answers them.
#
# The second is that the browser will not open a private address at all - it
# does not refuse the connection, it never opens one. So the frontend's name
# resolves to a public looking address too, and that address is sent straight
# back here.
#
# Both addresses come from 203.0.113.0/24, which is reserved for documentation
# and so belongs to nobody: if a Pi ever does get an uplink, traffic aimed at
# them has no third party to reach.
#
# Run as root on the Pi. Idempotent, and run again on every boot by
# tesbridge-offline.service.
set -eu

CONF="${CONF:-/etc/tesbridge/tesbridge.toml}"
STATE="${STATE:-/var/lib/tesbridge/tesbridge-state.json}"
DNSMASQ=/etc/NetworkManager/dnsmasq-shared.d/50-tesbridge-offline.conf
RULES=/etc/tesbridge/offline.nft

# The address the frontend's own name resolves to, and the one the car's
# connectivity checks resolve to. Two rather than one only so the logs say
# which of the two jobs a request belongs to.
FRONTEND_IP="${FRONTEND_IP:-203.0.113.1}"
CHECK_IP="${CHECK_IP:-203.0.113.2}"

# What the car looks up before it will believe in the internet. The first is
# connman's own check; the rest are the dash's second opinion, and a failure
# on any of them is enough to lose the network.
CHECK_NAMES="connman.vn.tesla.services
www.tesla.com
www.teslamotors.com
hermes-prd.vn.tesla.services
www.google.com
www.apple.com
www.microsoft.com"

[ "$(id -u)" = 0 ] || { echo "run this as root" >&2; exit 1; }

say() { echo "tesbridge-offline: $*"; }

toml_wireless() {
    [ -f "$CONF" ] || return 0
    awk -v key="$1" '
        /^\[/ { want = ($0 ~ /^\[wireless\]/) }
        want && $1 == key {
            sub(/^[^=]*=[[:space:]]*/, "")
            sub(/[[:space:]]*#.*$/, "")
            gsub(/"/, "")
            print
            exit
        }
    ' "$CONF"
}

IFACE=$(toml_wireless interface); IFACE="${IFACE:-wlan0}"
AP_IP=$(toml_wireless ip); AP_IP="${AP_IP:-10.42.0.1}"

# The name the certificate was issued for, which is the only name the car can
# open the frontend by. Set through the settings page, so it is read from what
# the bridge stored rather than from anything configured here.
hostname=$(python3 - "$STATE" <<'PY' 2>/dev/null || true
import json
import sys

try:
    with open(sys.argv[1]) as handle:
        print(json.load(handle)["certificate"]["hostname"].strip())
except Exception:
    pass
PY
)

# --- the names ---------------------------------------------------------------

mkdir -p "$(dirname "$DNSMASQ")" /etc/tesbridge
new=$(mktemp)
{
    echo "# Written by setup-offline.sh. Do not edit; it is rewritten on boot."
    for name in $CHECK_NAMES; do
        echo "address=/$name/$CHECK_IP"
    done
    if [ -n "$hostname" ]; then
        echo "address=/$hostname/$FRONTEND_IP"
    fi
} > "$new"

changed=1
if [ -f "$DNSMASQ" ] && cmp -s "$new" "$DNSMASQ"; then
    changed=0
fi
install -m644 "$new" "$DNSMASQ"
rm -f "$new"

if [ -n "$hostname" ]; then
    say "frontend answers to $hostname at $FRONTEND_IP"
else
    say "no certificate hostname stored yet, so the frontend has no name"
    say "set one on the settings page; until then the car has only $AP_IP"
fi

# --- sending those addresses back here ---------------------------------------

cat > "$RULES" <<EOF
# Written by setup-offline.sh. Do not edit; it is rewritten on boot.
add table ip tesbridge_offline
flush table ip tesbridge_offline
table ip tesbridge_offline {
    chain prerouting {
        type nat hook prerouting priority dstnat; policy accept;
        iifname "$IFACE" ip daddr $FRONTEND_IP tcp dport { 80, 443 } dnat to $AP_IP
        iifname "$IFACE" ip daddr $CHECK_IP tcp dport 80 dnat to $AP_IP
    }
}
EOF

if command -v nft >/dev/null 2>&1; then
    nft -f "$RULES"
    say "nat rules loaded for $FRONTEND_IP and $CHECK_IP on $IFACE"
else
    say "nftables is not installed, so nothing sends those addresses back here"
    say "and the car will not reach the frontend. With the Pi online once:"
    say "  apt install nftables"
fi

# --- dnsmasq ------------------------------------------------------------------

# dnsmasq reads address= at startup only, and NetworkManager owns the one
# serving this network, so a changed file means restarting the access point.
# Only when it changed: on an ordinary boot it has not, and the car should not
# be thrown off a network that was about to come up correctly anyway.
if [ "$changed" = 1 ] && [ "${BOUNCE:-1}" = 1 ]; then
    profile="${PROFILE:-tesbridge-ap}"
    if nmcli -t -f NAME connection show --active 2>/dev/null | grep -qx "$profile"; then
        say "names changed, restarting the access point so dnsmasq rereads them"
        nmcli connection down "$profile" >/dev/null 2>&1 || true
        sleep 2
        nmcli connection up "$profile" >/dev/null 2>&1 || true
    fi
fi

say "done"
