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

# --- packages the image carries ----------------------------------------------

# A Pi in a car has no uplink, so anything apt would have fetched has to
# arrive on the card. The image builder puts the overlay machinery here,
# because enabling the overlay without it writes a kernel command line that
# nothing acts on - protection that is not there and does not say so.
for dir in "$SRC/debs" /opt/tesbridge/debs; do
    ls "$dir"/*.deb >/dev/null 2>&1 || continue
    say "installing the packages staged in $dir"
    # Twice, because dpkg installs in the order given and the order given is
    # alphabetical: the second pass configures whatever the first left
    # waiting for a dependency it had not reached yet.
    dpkg -i "$dir"/*.deb >/dev/null 2>&1
    dpkg -i "$dir"/*.deb >/dev/null 2>&1 ||
        say "some staged packages did not install; carrying on"
done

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

# --- the car's idea of the internet -------------------------------------------

# A Tesla checks that the internet is there before it will keep a network, and
# its browser will not open a private address at all. Neither is negotiable, so
# both are answered locally; setup-offline.sh explains how.
say "names and nat for a car that checks before it connects"
install -Dm755 "$SRC/online-check.py" /usr/local/bin/tesbridge-online-check
install -Dm755 "$SRC/setup-offline.sh" /usr/local/bin/tesbridge-offline
install -Dm644 "$SRC/tesbridge-online.service" \
    /etc/systemd/system/tesbridge-online.service
install -Dm644 "$SRC/tesbridge-offline.service" \
    /etc/systemd/system/tesbridge-offline.service
systemctl daemon-reload
systemctl enable --now tesbridge-online.service
systemctl enable tesbridge-offline.service
# Not --now: the access point has only just come up, and the bounce this does
# when the names change would throw off anything that had just joined it.
BOUNCE=0 sh /usr/local/bin/tesbridge-offline || \
    say "offline names are not in place; the car will not reach the frontend"

# --- the gadget link ---------------------------------------------------------

# Owned by a systemd unit rather than NetworkManager, because this link is the
# only way in to a Pi whose wlan0 is an access point. NetworkManager waits for
# carrier before activating a profile, and on a USB gadget the carrier it is
# waiting for is asserted by the peer only once this end is up - so a host that
# power cycles a few times exhausts NM's retries and leaves the machine
# unreachable, with no way in to tell it to try again. Learned the hard way.
say "usb gadget link on $USB_ADDR"
install -Dm644 "$SRC/nm-unmanage-usb0.conf" \
    /etc/NetworkManager/conf.d/10-tesbridge-usb0.conf
install -Dm644 "$SRC/tesbridge-usb0.service" \
    /etc/systemd/system/tesbridge-usb0.service

# The address is the unit's, so keep them in step if USB_ADDR is overridden.
sed -i "s|ip addr replace [0-9./]*|ip addr replace $USB_ADDR|" \
    /etc/systemd/system/tesbridge-usb0.service

# Any older NetworkManager profile for the same interface has to go, or the two
# fight over the address.
nmcli connection delete tesbridge-usb 2>/dev/null || true

systemctl daemon-reload
systemctl enable tesbridge-usb0.service
systemctl reload NetworkManager 2>/dev/null || true
systemctl start tesbridge-usb0.service 2>/dev/null \
    || say "usb0 does not exist yet; it will come up when the cable does"

# --- bluetooth audio, which wireless Android Auto depends on -----------------

# Not for the audio. Android Auto carries its own, but it will not start
# wireless projection unless the head unit holds an HFP connection, and HFP on
# Linux comes from the audio stack. Without it BlueZ advertises nothing a phone
# can connect to and the handshake never begins.
install -Dm644 "$SRC/wireplumber-headless.conf" \
    /etc/wireplumber/wireplumber.conf.d/50-headless-bluetooth.conf

# BlueZ will not complete a pairing it has nobody to ask about, and a head
# unit has nobody: every pairing that has ever worked here worked because
# someone had bluetoothctl open, which registers an agent while it runs. In a
# car there is no such person, and the phone sees a head unit that refuses to
# pair.
if [ -x /usr/bin/bt-agent ]; then
    install -Dm644 "$SRC/tesbridge-btagent.service" \
        /etc/systemd/system/tesbridge-btagent.service
    systemctl daemon-reload
    systemctl enable --now tesbridge-btagent.service
else
    say "bluez-tools is not installed, so nothing will answer a pairing"
    say "request and no new phone can be paired. With the Pi online once:"
    say "  apt install bluez-tools"
fi

if [ -x /usr/bin/wireplumber ]; then
    say "enabling bluetooth audio for the head unit"
    # The audio stack is a user service, so it needs lingering to start on a
    # machine nobody logs in to.
    loginctl enable-linger "${TESBRIDGE_USER:-tesbridge}" || true
    runuser -u "${TESBRIDGE_USER:-tesbridge}" -- \
        systemctl --user enable --now pipewire wireplumber 2>/dev/null \
        || say "start pipewire and wireplumber as ${TESBRIDGE_USER:-tesbridge} to finish this"
else
    say "pipewire is not installed, so there is no HFP and wireless Android"
    say "Auto will not start. With the Pi online once:"
    say "  apt install pipewire wireplumber libspa-0.2-bluetooth"
    say "then re-run this script. USB Android Auto is unaffected."
fi

# --- certificates ------------------------------------------------------------

mkdir -p /etc/tesbridge /var/lib/tesbridge/acme
chmod 700 /var/lib/tesbridge/acme

if [ -x /usr/bin/acme.sh ] || [ -x /usr/local/bin/acme.sh ]; then
    say "acme.sh is present, so the settings page can issue a certificate"
    install -Dm644 "$SRC/tesbridge-cert-renew.service" \
        /etc/systemd/system/tesbridge-cert-renew.service
    install -Dm644 "$SRC/tesbridge-cert-renew.timer" \
        /etc/systemd/system/tesbridge-cert-renew.timer
    systemctl daemon-reload
    systemctl enable --now tesbridge-cert-renew.timer
else
    say "acme.sh is not installed, so https cannot be set up and the browser"
    say "will not share its location, leaving the phone without gps. With the"
    say "Pi online once:  apt install acme.sh"
fi

# --- start it ----------------------------------------------------------------

say "enabling the service"
systemctl daemon-reload
systemctl enable tesbridge.service
systemctl restart tesbridge.service

# --- the journal -------------------------------------------------------------

# Only worth keeping because /var/log/journal is one of the persisted paths.
# Capped, because the partition it lands on is a gigabyte and the failures
# worth reading about happen in a car, hours from a cable.
install -Dm644 /dev/stdin /etc/systemd/journald.conf.d/50-tesbridge.conf <<'EOF'
[Journal]
Storage=persistent
SystemMaxUse=64M
SystemMaxFileSize=8M
EOF
systemctl restart systemd-journald 2>/dev/null || true

# --- the card ----------------------------------------------------------------

# The power stops with the car, so the card is read-only in normal running.
# Only once what the bridge writes is on a filesystem of its own, which the
# image builder arranges and setup-overlay.sh checks for itself.
if [ -x "$SRC/setup-overlay.sh" ] && mountpoint -q /mnt/tesbridge; then
    if [ "$(raspi-config nonint get_overlay_conf)" != 0 ]; then
        sh "$SRC/setup-overlay.sh" --on ||
            say "the overlay is not on; the card is being written"
    fi
fi

say "done; frontend on http://${USB_ADDR%/*}:8080/ over the usb cable"
