#!/bin/sh
# Install tesbridge on a Raspberry Pi from a payload staged on the boot
# partition, and bring up the two networks it needs.
#
# Written to be run by cloud-init on a Pi with no uplink, so it installs only
# from what is already on the card and never reaches for a package. Idempotent:
# running it again upgrades the binary and the frontend in place and leaves the
# configuration and stored settings alone.
#
#   sudo /boot/firmware/tesbridge/install.sh
set -eu

SRC="${SRC:-$(dirname "$0")}"
CONF=/etc/tesbridge/tesbridge.toml
# Static on both ends rather than DHCP: the gadget link is point to point, and a
# DHCP server here would hand the laptop a default route through a Pi that has
# no uplink, quietly breaking its internet for as long as the cable is in.
USB_ADDR="${USB_ADDR:-10.55.0.1/24}"

[ "$(id -u)" = 0 ] || { echo "run this as root" >&2; exit 1; }

say() { echo "tesbridge-install: $*"; }

# --- the software ------------------------------------------------------------

say "installing the binary and the frontend"
install -Dm755 "$SRC/tesbridge" /usr/local/bin/tesbridge
mkdir -p /usr/local/share/tesbridge
rm -rf /usr/local/share/tesbridge/web.new
cp -r "$SRC/web" /usr/local/share/tesbridge/web.new
rm -rf /usr/local/share/tesbridge/web
mv /usr/local/share/tesbridge/web.new /usr/local/share/tesbridge/web

mkdir -p /etc/tesbridge /var/lib/tesbridge
if [ -f "$CONF" ]; then
    say "keeping the existing $CONF"
else
    install -m644 "$SRC/tesbridge.toml" "$CONF"
fi
install -Dm644 "$SRC/tesbridge.service" /etc/systemd/system/tesbridge.service

# --- the access point --------------------------------------------------------

# Read back from the installed config rather than the staged one, so that an
# access point created here always describes the file the bridge will read.
toml_wireless() {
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

IFACE=$(toml_wireless interface)
SSID=$(toml_wireless ssid)
PSK=$(toml_wireless psk)
IP=$(toml_wireless ip)

if [ -n "$SSID" ] && [ -n "$PSK" ] && [ -n "$IP" ]; then
    say "access point $SSID on ${IFACE:-wlan0} at $IP"
    IFACE="${IFACE:-wlan0}" SSID="$SSID" PSK="$PSK" ADDR="$IP/24" \
        sh "$SRC/setup-ap.sh"
else
    say "no [wireless] ssid, psk and ip in $CONF - skipping the access point"
fi

# --- the gadget link ---------------------------------------------------------

# usb0 only exists once the board has booted with the dwc2 overlay in
# peripheral mode, but the profile can be created ahead of the interface and
# NetworkManager will apply it when it appears.
say "usb gadget link on $USB_ADDR"
if ! nmcli -t -f NAME connection show | grep -qx tesbridge-usb; then
    nmcli connection add type ethernet ifname usb0 con-name tesbridge-usb
fi
nmcli connection modify tesbridge-usb \
    connection.autoconnect yes \
    ipv4.method manual \
    ipv4.addresses "$USB_ADDR" \
    ipv4.never-default yes \
    ipv6.method ignore
nmcli connection up tesbridge-usb 2>/dev/null \
    || say "usb0 is not up yet; it will come up on the next boot"

# --- start it ----------------------------------------------------------------

say "enabling the service"
systemctl daemon-reload
systemctl enable tesbridge.service
systemctl restart tesbridge.service

say "done; frontend on http://${USB_ADDR%/*}:8080/ over the usb cable"
