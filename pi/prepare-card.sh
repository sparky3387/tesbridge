#!/bin/sh
# Carve a data partition out of a tesbridge card, with the card out of the Pi.
#
# The overlay that protects the card from losing power with the car discards
# every write, so what the bridge keeps - the configuration, the certificate
# and the stored settings - has to live on a filesystem of its own first. On a
# running Pi there is nowhere to put it: the root filesystem expanded to fill
# the card on first boot. Here there is, because a filesystem that is not
# mounted can be shrunk.
#
# Runs as root in a container rather than asking for root on the machine
# holding the card. A Debian base image carries everything but sfdisk, which
# Debian ships in `fdisk` rather than in util-linux:
#
#   docker run --rm --privileged -v /dev:/dev -v "$PWD/pi:/pi:ro" \
#       debian:bookworm-slim sh -c \
#       'apt-get update -qq && apt-get install -y -qq fdisk && sh /pi/prepare-card.sh /dev/sdX'
#
#   DRY=1 ...        work out the sizes and change nothing
#   SIZE=2048 ...    a larger data partition, in MiB (1024 by default)
#
# Afterwards the card boots exactly as before, with /etc/tesbridge and
# /var/lib/tesbridge mounted from the new partition. Turning the overlay on is
# then one line on the Pi:
#
#   sudo ./pi/setup-overlay.sh --on
set -eu

DEV="${1:-}"
SIZE="${SIZE:-1024}"          # MiB for the data partition
MOUNT=/mnt/tesbridge          # where the card will mount it
LABEL=tesbridge-data

[ "$(id -u)" = 0 ] || { echo "run this as root" >&2; exit 1; }
[ -n "$DEV" ] || { echo "usage: $0 /dev/sdX   (the whole card, not a partition)" >&2; exit 1; }
[ -b "$DEV" ] || { echo "$DEV is not a block device" >&2; exit 1; }

say() { echo "prepare-card: $*"; }
die() { echo "prepare-card: $*" >&2; exit 1; }

# Partitions are named differently on whole-disk devices that end in a digit.
case "$DEV" in
    *[0-9]) PART="${DEV}p" ;;
    *) PART="$DEV" ;;
esac

# --- make quite sure this is the right card ---------------------------------

# The two labels Raspberry Pi OS writes. Anything else and we are looking at
# the wrong device, which here would be unrecoverable.
[ "$(blkid -s LABEL -o value "${PART}1" 2>/dev/null)" = bootfs ] ||
    die "${PART}1 is not the bootfs partition of a Raspberry Pi card"
[ "$(blkid -s LABEL -o value "${PART}2" 2>/dev/null)" = rootfs ] ||
    die "${PART}2 is not the rootfs partition of a Raspberry Pi card"
[ -b "${PART}3" ] && die "${PART}3 already exists; this card has been prepared"

# A mounted filesystem cannot be shrunk, and a card the desktop has picked up
# is mounted whether or not anyone asked it to.
for part in "${PART}1" "${PART}2"; do
    if findmnt -no TARGET --source "$part" >/dev/null 2>&1; then
        say "unmounting $part"
        umount "$part"
    fi
done

# --- work out the new sizes --------------------------------------------------

# Everything in 512 byte sectors, aligned to a mebibyte, which is what the
# card was partitioned on and what its erase blocks like.
disk_sectors=$(blockdev --getsz "$DEV")
root_start=$(partx -g -o START -n 2 "$DEV" | tr -d ' ')
data_sectors=$(( SIZE * 2048 ))
data_start=$(( (disk_sectors - data_sectors) / 2048 * 2048 ))
# A mebibyte of slack between the end of the root filesystem and the start of
# the data partition, so a rounding disagreement cannot eat the last block.
root_sectors=$(( data_start - root_start - 2048 ))
root_mib=$(( root_sectors / 2048 ))

[ "$root_mib" -gt 256 ] || die "a ${SIZE}MiB data partition leaves no room for the root filesystem"

say "checking the root filesystem"
e2fsck -fy "${PART}2" || true   # 1 means errors were found and corrected

block_size=$(dumpe2fs -h "${PART}2" 2>/dev/null | awk -F: '/Block size/{print $2+0}')
blocks=$(dumpe2fs -h "${PART}2" 2>/dev/null | awk -F: '/Block count/{print $2+0}')
free=$(dumpe2fs -h "${PART}2" 2>/dev/null | awk -F: '/Free blocks/{print $2+0}')
used_mib=$(( (blocks - free) * block_size / 1048576 ))
disk_mib=$(( disk_sectors / 2048 ))

say "card ${disk_mib}MiB: root filesystem uses ${used_mib}MiB, resizing it to ${root_mib}MiB"
say "data partition ${SIZE}MiB starting at sector ${data_start}"
[ "$root_mib" -gt $(( used_mib + 256 )) ] ||
    die "that would leave under 256MiB free on the root filesystem; ask for a smaller SIZE"

if [ "${DRY:-0}" = 1 ]; then
    say "DRY=1, so nothing was changed"
    exit 0
fi

# --- shrink, split, format ---------------------------------------------------

say "shrinking the root filesystem"
resize2fs "${PART}2" "${root_mib}M"

# sfdisk rather than parted: it is in every base image, it speaks in sectors
# so there is no rounding to argue with, and rewriting the whole table from
# its own dump keeps the disk identifier - and so the PARTUUID the card boots
# by - exactly as it was.
say "shrinking the root partition and adding the data partition"
table=$(sfdisk --dump "$DEV")
printf '%s\n' "$table" |
    sed -e "s#^\(${PART}2 *: *start= *[0-9]*, *size= *\)[0-9]*#\1${root_sectors}#" > /tmp/table
printf '%s : start= %s, size= %s, type=83\n' "${PART}3" "$data_start" \
    "$(( disk_sectors - data_start ))" >> /tmp/table
sfdisk --no-reread --force "$DEV" < /tmp/table
partx -u "$DEV" 2>/dev/null || blockdev --rereadpt "$DEV" 2>/dev/null || true
sleep 2

say "making the data filesystem"
mkfs.ext4 -q -F -L "$LABEL" "${PART}3"
# Every shutdown this card ever gets will be the car cutting the power, so a
# journal replay is the normal case rather than the exceptional one. Ext4 is
# shipped checking only when it feels like it; here it checks every mount,
# which on a filesystem this small is lost in the noise of booting.
tune2fs -c 1 "${PART}3" >/dev/null

# --- move the bridge's data onto it ------------------------------------------

root_mnt=$(mktemp -d)
data_mnt=$(mktemp -d)
mount "${PART}2" "$root_mnt"
mount "${PART}3" "$data_mnt"

mkdir -p "$root_mnt$MOUNT"

# What has to outlive a reboot once the root is an overlay, listed beside
# this script rather than written out twice.
PATHS="${PATHS:-$(dirname "$0")/persist-paths}"
persisted() { sed -e 's/#.*//' -e '/^[[:space:]]*$/d' "$PATHS"; }

persisted | while IFS=: read -r sub target; do
    from="$root_mnt${target}"
    to="$data_mnt/$sub"
    mkdir -p "$to"
    if [ -d "$from" ]; then
        say "copying $target onto the data partition"
        # -a, because NetworkManager refuses a world readable profile and
        # bluetooth refuses a world readable bond.
        cp -a "$from/." "$to/" 2>/dev/null || true
        chmod --reference="$from" "$to" 2>/dev/null || true
    fi
    mkdir -p "$from"
done

uuid=$(blkid -s UUID -o value "${PART}3")
fstab="$root_mnt/etc/fstab"
add() {
    target=$(echo "$1" | awk '{print $2}')
    grep -qE "^[^#]*[[:space:]]$target[[:space:]]" "$fstab" && return 0
    say "adding $target to the card's fstab"
    printf '%s\n' "$1" >> "$fstab"
}
# nofail so that a card which somehow comes up without its data partition
# still boots far enough to be fixed; the bridge says loudly when it finds
# its settings on an overlay instead.
add "UUID=$uuid $MOUNT ext4 defaults,noatime,nofail 0 2"
persisted | while IFS=: read -r sub target; do
    add "$MOUNT/$sub $target none bind,nofail 0 0"
done

sync
umount "$data_mnt" "$root_mnt"
rmdir "$data_mnt" "$root_mnt"

say "done - boot the Pi, check 'findmnt /etc/tesbridge', then run setup-overlay.sh --on"
