#!/bin/sh
# Make the card survive the power going away with the car.
#
# A Pi in a Tesla is powered from a USB port that stops without warning when
# the car sleeps, and an SD card mounted read-write is what that corrupts.
# Raspberry Pi OS can run the root filesystem as an overlay, so nothing the
# running system writes ever reaches the card - but that cuts both ways, and
# everything tesbridge keeps would be discarded at the next boot along with
# the damage.
#
# So this does the two halves in the order that is safe: move everything in
# persist-paths onto a filesystem of its own - the configuration and the
# certificate, but also the Bluetooth bonds and the lingering that runs the
# audio stack, because a head unit that forgets those is a head unit a phone
# pairs with and immediately drops - and only then turn the overlay on. It
# refuses to turn it on otherwise.
#
#   sudo DATA_DEV=/dev/sda1 FORMAT=1 ./pi/setup-overlay.sh   # first time
#   sudo ./pi/setup-overlay.sh                               # report only
#   sudo ./pi/setup-overlay.sh --on                          # with data moved
#   sudo ./pi/setup-overlay.sh --persist                     # bind what must survive
#   sudo ./pi/setup-overlay.sh --off                         # card writable
#
# A USB stick or SSD is the usual device. A second partition on the card works
# too, but it has to be made before the root filesystem has filled the card -
# which in practice means at flashing time, not here.
set -eu

MOUNT="${MOUNT:-/mnt/tesbridge}"
LABEL="${LABEL:-tesbridge-data}"
CONF_DIR=/etc/tesbridge
STATE_DIR=/var/lib/tesbridge
CMDLINE=/boot/firmware/cmdline.txt
# Beside this script on the card, or beside it in the repository.
PATHS="${PATHS:-$(dirname "$0")/persist-paths}"

# The directories that have to survive a reboot, as <subdirectory>:<target>.
persisted() {
    [ -f "$PATHS" ] || return 0
    sed -e 's/#.*//' -e '/^[[:space:]]*$/d' "$PATHS"
}

[ "$(id -u)" = 0 ] || { echo "run this as root" >&2; exit 1; }

say() { echo "tesbridge-overlay: $*"; }
die() { echo "tesbridge-overlay: $*" >&2; exit 1; }

# raspi-config reports these as the exit status of a grep, so zero means on.
overlay_now() { [ "$(raspi-config nonint get_overlay_now)" = 0 ]; }
overlay_next() { [ "$(raspi-config nonint get_overlay_conf)" = 0 ]; }

# The whole safety property in one question: is what tesbridge writes on a
# different filesystem from the one about to be made read-only?
data_is_separate() {
    root_dev=$(stat -c %d /)
    [ "$(stat -c %d "$CONF_DIR" 2>/dev/null || echo "$root_dev")" != "$root_dev" ] &&
        [ "$(stat -c %d "$STATE_DIR" 2>/dev/null || echo "$root_dev")" != "$root_dev" ]
}

status() {
    if overlay_now; then say "overlay is active: the card is not being written"
    else say "overlay is off: the card is being written"
    fi
    if overlay_next; then say "overlay will be active after the next reboot"
    else say "overlay will be off after the next reboot"
    fi
    if overlay_now && ! grep -q "recurse=0" /proc/cmdline; then
        say "WARNING: the overlay is covering every filesystem, this one included -"
        say "         nothing written to $STATE_DIR survives a reboot. Run --on again."
    fi
    if data_is_separate; then
        say "$CONF_DIR and $STATE_DIR are on their own filesystem, so they persist"
    else
        say "$CONF_DIR and $STATE_DIR are on the root filesystem"
        overlay_now && say "WARNING: with the overlay on, every change to them is discarded"
    fi
    mountpoint -q "$MOUNT" && say "data filesystem mounted at $MOUNT"
    persisted | while IFS=: read -r sub target; do
        mountpoint -q "$target" ||
            say "WARNING: $target is not persisted; run --persist"
    done
    exit 0
}

# Move the two directories onto the data filesystem and bind them back where
# the bridge expects them. Bind mounts rather than symlinks: the overlay would
# happily let a symlink be replaced, and fstab makes the arrangement survive a
# reboot without anything having to run.
move_data() {
    device="$1"

    if [ "${FORMAT:-0}" = 1 ]; then
        say "making an ext4 filesystem on $device labelled $LABEL"
        mkfs.ext4 -q -F -L "$LABEL" "$device"
    fi

    uuid=$(blkid -s UUID -o value "$device") ||
        { echo "no filesystem on $device; pass FORMAT=1 to make one" >&2; exit 1; }

    mkdir -p "$MOUNT"
    mountpoint -q "$MOUNT" || mount "$device" "$MOUNT"
    mkdir -p "$MOUNT/config" "$MOUNT/state"

    # noatime because none of this cares when it was last read, and the write
    # it saves is a write to a card in a car.
    fstab_add "UUID=$uuid $MOUNT ext4 defaults,noatime,nofail 0 2"

    persisted | while IFS=: read -r sub target; do
        mkdir -p "$MOUNT/$sub"
        # Only the first run copies: a second would overwrite the live data
        # with whatever the root filesystem still has underneath the bind.
        if [ -d "$target" ] && [ -z "$(ls -A "$MOUNT/$sub" 2>/dev/null)" ]; then
            say "copying $target to $MOUNT/$sub"
            # -a, because NetworkManager refuses a world readable profile and
            # bluetooth refuses a world readable bond.
            cp -a "$target/." "$MOUNT/$sub/" 2>/dev/null || true
            [ -d "$target" ] && chmod --reference="$target" "$MOUNT/$sub"
        fi
        mkdir -p "$target"
        fstab_add "$MOUNT/$sub $target none bind,nofail 0 0"
    done

    systemctl daemon-reload
    mount -a
}

# fstab is on the root filesystem, which is read-only once the overlay is on,
# and a write that lands on the overlay instead is a line that disappears at
# the next boot - taking the mount it describes with it. So when the overlay
# is up, the line goes through the chroot that mounts the real root.
fstab_add() {
    line="$1"
    target=$(echo "$line" | awk '{print $2}')
    real=/etc/fstab
    overlay_now && real=/media/root-ro/etc/fstab

    if grep -qE "^[^#]*[[:space:]]$target[[:space:]]" "$real"; then
        return 0
    fi
    say "adding $target to fstab"
    if overlay_now; then
        overlayroot-chroot sh -c "printf '%s\n' '$line' >> /etc/fstab"
    else
        printf '%s\n' "$line" >> /etc/fstab
    fi
}

# Everything in persist-paths, moved onto the data partition and bound back
# where it belongs - now, as well as at the next boot.
persist_now() {
    mountpoint -q "$MOUNT" || die "$MOUNT is not mounted; there is nowhere to persist to"

    persisted | while IFS=: read -r sub target; do
        mkdir -p "$MOUNT/$sub"
        if [ -d "$target" ] && [ -z "$(ls -A "$MOUNT/$sub" 2>/dev/null)" ]; then
            say "copying $target to $MOUNT/$sub"
            cp -a "$target/." "$MOUNT/$sub/" 2>/dev/null || true
            chmod --reference="$target" "$MOUNT/$sub" 2>/dev/null || true
        fi
        mkdir -p "$target"
        fstab_add "$MOUNT/$sub $target none bind,nofail 0 0"
        if ! mountpoint -q "$target"; then
            say "binding $target"
            mount --bind "$MOUNT/$sub" "$target"
        fi
    done
    say "done; what is written to these now stays written"
}

turn_on() {
    if ! data_is_separate; then
        cat >&2 <<EOF
Refusing to enable the overlay: $CONF_DIR and $STATE_DIR are still on the root
filesystem. With the overlay on, the certificate renewed overnight and every
setting changed through the web pages would be discarded at the next boot, and
nothing would say so.

Give them a filesystem of their own first:

    sudo DATA_DEV=/dev/sda1 FORMAT=1 $0
EOF
        exit 1
    fi

    # raspi-config installs the overlayroot package on the way past, and a Pi
    # in a car has no internet to install it from - but it writes the kernel
    # command line and returns success either way. The result is a card that
    # boots with overlayroot=tmpfs and nothing to act on it: no protection,
    # and nothing to say so. Check for it here instead.
    if ! dpkg -s overlayroot >/dev/null 2>&1; then
        cat >&2 <<EOF
Refusing to enable the overlay: the overlayroot package is not installed, and
raspi-config would write the kernel command line anyway and report success.

It needs a route to the internet, once:

    sudo apt-get install overlayroot
EOF
        exit 1
    fi

    # The bridge is stopped first so that its settings file is closed and
    # complete before the filesystem underneath it stops accepting writes.
    systemctl stop tesbridge 2>/dev/null || true
    raspi-config nonint enable_overlayfs

    if ! overlay_next; then
        die "raspi-config reported success but the kernel command line is unchanged"
    fi

    # Left to itself overlayroot overlays every filesystem it finds, not just
    # the root - including the one holding the certificate and the settings,
    # which it mounts read-only and covers with a tmpfs. Everything then
    # appears to work and nothing survives a reboot. recurse=0 confines it to
    # the root, which is the only filesystem that wanted protecting.
    if ! grep -q "overlayroot=tmpfs:recurse=0" "$CMDLINE"; then
        say "confining the overlay to the root filesystem"
        sed -i -e "s/overlayroot=tmpfs\([^:]\)/overlayroot=tmpfs:recurse=0\1/" \
            -e "s/overlayroot=tmpfs$/overlayroot=tmpfs:recurse=0/" "$CMDLINE"
        grep -q "overlayroot=tmpfs:recurse=0" "$CMDLINE" ||
            die "cannot add recurse=0 to $CMDLINE; the data partition would be discarded"
    fi

    sync
    say "overlay enabled; reboot for it to take effect"
}

turn_off() {
    raspi-config nonint disable_overlayfs
    say "overlay disabled; reboot for it to take effect"
}

case "${1:-}" in
    --status|"")
        [ -n "${DATA_DEV:-}" ] || status
        ;;
    --on) [ -n "${DATA_DEV:-}" ] || { persist_now; turn_on; exit 0; } ;;
    --off) turn_off; exit 0 ;;
    --persist) persist_now; exit 0 ;;
    *) echo "usage: $0 [--status|--on|--persist|--off]   (DATA_DEV=... to move the data)" >&2; exit 1 ;;
esac

[ -b "$DATA_DEV" ] || { echo "$DATA_DEV is not a block device" >&2; exit 1; }
move_data "$DATA_DEV"
turn_on
