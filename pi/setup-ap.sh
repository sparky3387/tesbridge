#!/bin/sh
# Bring up the 5 GHz access point wireless Android Auto needs, on Raspberry Pi
# OS (Bookworm or later, where NetworkManager owns the interface).
#
# tesbridge does not create the access point itself - it only tells the phone,
# over Bluetooth, which network to join and where to dial back. So the SSID,
# passphrase and address here have to match the `[wireless]` section of
# tesbridge.toml. The BSSID does not: the bridge reads that from the interface
# named there, which is the one value the hardware rather than the operator
# decides.
#
# Run as root on the Pi. Idempotent: re-running updates the profile in place.
set -eu

IFACE="${IFACE:-wlan0}"
SSID="${SSID:-tesbridge}"
PSK="${PSK:-change-me-please}"
ADDR="${ADDR:-10.42.0.1/24}"
COUNTRY="${COUNTRY:-US}"
# Which channel matters more than it looks: a car lists only the 5 GHz channels
# its own region table allows, and a network on any other one is simply absent
# - not weak, not refused, just not there. 149 is the bottom of the upper band,
# it is not a DFS channel so the radio can transmit immediately rather than
# listening for radar first, and it is permitted the highest power of any of
# them. Teslas list their supported channels under Wi-Fi in the owner's manual;
# if the network does not appear, that table is the first place to look, and
# 36-48 is the usual alternative.
CHANNEL="${CHANNEL:-149}"
PROFILE="${PROFILE:-tesbridge-ap}"

[ "$(id -u)" = 0 ] || { echo "run this as root" >&2; exit 1; }

# The radio is soft blocked until the regulatory domain is known, and 5 GHz in
# particular stays unavailable without it.
if command -v raspi-config >/dev/null 2>&1; then
    raspi-config nonint do_wifi_country "$COUNTRY"
fi
iw reg set "$COUNTRY" || true
rfkill unblock wifi || true

if ! nmcli -t -f NAME connection show | grep -qx "$PROFILE"; then
    nmcli connection add type wifi ifname "$IFACE" con-name "$PROFILE" ssid "$SSID"
fi

nmcli connection modify "$PROFILE" \
    802-11-wireless.ssid "$SSID" \
    802-11-wireless.mode ap \
    802-11-wireless.band a \
    802-11-wireless.channel "$CHANNEL" \
    802-11-wireless.hidden no \
    802-11-wireless.powersave 2 \
    802-11-wireless.cloned-mac-address permanent \
    802-11-wireless-security.key-mgmt wpa-psk \
    802-11-wireless-security.proto rsn \
    802-11-wireless-security.pairwise ccmp \
    802-11-wireless-security.group ccmp \
    802-11-wireless-security.pmf 1 \
    802-11-wireless-security.psk "$PSK" \
    ipv4.method shared \
    ipv4.addresses "$ADDR" \
    ipv6.method ignore \
    connection.autoconnect yes \
    connection.autoconnect-priority 10

# pmf 1 is "disable", and it is the difference between a network the car can
# see and one it cannot. Left at the default, NetworkManager offers management
# frame protection, which makes this a WPA2/WPA3 transition access point - a
# phone reports it as WPA3-Personal and joins over SAE quite happily, while the
# car, whose wifi predates WPA3, does not list it at all. Turning protection
# off leaves plain WPA2-PSK with CCMP, which both ends understand. The network
# it guards has one passphrase, two devices and no uplink, so there is little
# for the protection to be worth here.

# `ipv4.method shared` is what gets the phone an address at all: NetworkManager
# runs a dnsmasq for the subnet and NATs it out whatever the default route is.
# Without it the phone associates and then sits there with no IP.

nmcli connection up "$PROFILE"

echo
echo "access point up on $IFACE:"
nmcli -f GENERAL.STATE,IP4.ADDRESS connection show "$PROFILE" || true
echo
echo "put these in tesbridge.toml under [wireless]:"
echo "  interface = \"$IFACE\""
echo "  ssid = \"$SSID\""
echo "  psk = \"$PSK\""
echo "  ip = \"${ADDR%/*}\""
echo
echo "the bssid the phone is told to look for is read from $IFACE on each"
echo "session, and right now reads $(tr 'a-f' 'A-F' < "/sys/class/net/$IFACE/address")"
