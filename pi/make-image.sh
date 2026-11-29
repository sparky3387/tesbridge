#!/bin/sh
# Build a card image that boots into a working head unit.
#
# Raspberry Pi OS Lite, with the bridge and the frontend staged on the boot
# partition, cloud-init pointed at the installer, a partition of its own for
# everything the bridge writes, and the overlay machinery on board so the
# first boot can make the card read-only without an uplink.
#
# Build the binary first - `docker build --target artifact --output
# type=local,dest=dist .` - and then run this in a container privileged
# enough to own a loop device, which `docker build` is not:
#
#   docker run --rm --privileged -v /dev:/dev -v "$PWD:/src" -w /src \
#       -e SSH_KEY="$(cat ~/.ssh/id_ed25519.pub)" -e PSK=... \
#       debian:trixie-slim sh pi/make-image.sh
#
# It installs what it needs on the way past, so the container can be an empty
# Debian and stay that way.
#
# Settings, all optional except a way in:
#
#   SSH_KEY      public key for the tesbridge user (or PASSWORD)
#   PASSWORD     password for it instead, hashed on the way in
#   PSK          the access point passphrase; the placeholder is refused
#   PI_HOSTNAME  tesbridge
#   COUNTRY      AU - the regulatory domain, without which there is no 5 GHz
#   TIMEZONE     Australia/Brisbane
#   DATA_SIZE    1024, mebibytes for the bridge's own filesystem
#   ROOT_EXTRA   2048, mebibytes added to the root filesystem
#   BASE         a local base image, if you would rather not download one
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="${OUT:-$ROOT/dist/tesbridge.img}"
BIN="${BIN:-$ROOT/dist/tesbridge}"
BASE_URL="${BASE_URL:-https://downloads.raspberrypi.com/raspios_lite_arm64_latest}"
# Not HOSTNAME: inside a container that is already set, to the container id,
# and the image would arrive calling itself 3b930a76c168.
PI_HOSTNAME="${PI_HOSTNAME:-tesbridge}"
USERNAME="${USERNAME:-tesbridge}"
COUNTRY="${COUNTRY:-AU}"
TIMEZONE="${TIMEZONE:-Australia/Brisbane}"
DATA_SIZE="${DATA_SIZE:-1024}"
ROOT_EXTRA="${ROOT_EXTRA:-2048}"
INSTANCE="${INSTANCE:-tesbridge-$(date -u +%Y%m%d%H%M%S)}"

say() { echo "make-image: $*"; }
die() { echo "make-image: $*" >&2; exit 1; }

[ "$(id -u)" = 0 ] || die "run this as root, which in practice means in a container"
[ -f "$BIN" ] || die "no binary at $BIN; build it first with the Dockerfile's artifact target"
[ -n "${SSH_KEY:-}${PASSWORD:-}" ] || die "set SSH_KEY or PASSWORD, or the image has no way in"

# Debian base images carry losetup but not sfdisk, which lives in `fdisk`,
# nor the tools that fetch, unpack and make filesystems.
missing=
command -v sfdisk >/dev/null 2>&1 || missing="$missing fdisk"
command -v xz >/dev/null 2>&1 || missing="$missing xz-utils"
command -v curl >/dev/null 2>&1 || missing="$missing curl ca-certificates"
command -v openssl >/dev/null 2>&1 || missing="$missing openssl"
command -v resize2fs >/dev/null 2>&1 || missing="$missing e2fsprogs"
if [ -n "$missing" ]; then
    command -v apt-get >/dev/null 2>&1 || die "this container is missing:$missing"
    say "installing$missing"
    apt-get update -qq >/dev/null
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq $missing >/dev/null
fi

mkdir -p "$(dirname "$OUT")"
work=$(mktemp -d)
boot="$work/boot"; root="$work/root"; data="$work/data"
mkdir -p "$boot" "$root" "$data"
loop=""

cleanup() {
    for m in "$data" "$root/mnt/tesbridge" "$root" "$boot"; do
        mountpoint -q "$m" 2>/dev/null && umount "$m"
    done
    [ -n "$loop" ] && losetup -d "$loop" 2>/dev/null
    rm -rf "$work"
}
trap cleanup EXIT INT TERM

# --- the base image ----------------------------------------------------------

# Kept beside the output rather than in the work directory: it is most of a
# gigabyte, and a second run should not fetch it again.
BASE="${BASE:-$ROOT/dist/raspios-lite-arm64.img.xz}"
if [ -f "$BASE" ]; then
    say "starting from $BASE"
else
    say "downloading Raspberry Pi OS Lite to $BASE"
    curl -fL --progress-bar -o "$BASE.part" "$BASE_URL"
    mv "$BASE.part" "$BASE"
fi

say "writing $OUT"
case "$BASE" in
    *.xz) xz -dc "$BASE" > "$OUT" ;;
    *) cp "$BASE" "$OUT" ;;
esac

# --- room for the root filesystem to breathe, and a partition of our own -----

# Pi OS expands the root filesystem to fill the card on first boot, which
# would swallow the partition added below - so that is turned off in
# cmdline.txt and in cloud-init, and the growing happens here instead where
# the sizes are known.
say "growing the image by ${ROOT_EXTRA}MiB of root and ${DATA_SIZE}MiB of data"
truncate -s "+$(( (ROOT_EXTRA + DATA_SIZE + 8) * 1024 * 1024 ))" "$OUT"

root_start=$(sfdisk -d "$OUT" | awk '/2 :/ {gsub(",", ""); print $4}')
root_sectors=$(sfdisk -d "$OUT" | awk '/2 :/ {gsub(",", ""); print $6}')
new_root_sectors=$(( root_sectors + ROOT_EXTRA * 2048 ))
data_start=$(( (root_start + new_root_sectors + 2048) / 2048 * 2048 ))

table="$work/table"
sfdisk -d "$OUT" |
    sed -e "s#^\(.*2 *: *start= *[0-9]*, *size= *\)[0-9]*#\1${new_root_sectors}#" > "$table"
printf '%s3 : start= %s, size= %s, type=83\n' \
    "$(sfdisk -d "$OUT" | awk '/1 :/ {print $1}' | sed 's/1$//')" \
    "$data_start" "$(( DATA_SIZE * 2048 ))" >> "$table"
sfdisk --no-reread --force "$OUT" < "$table" >/dev/null

loop=$(losetup --find --show --partscan "$OUT")
say "attached as $loop"
sleep 1

say "growing the root filesystem and making the data filesystem"
e2fsck -pf "${loop}p2" >/dev/null 2>&1 || true
resize2fs "${loop}p2" >/dev/null
mkfs.ext4 -q -F -L tesbridge-data "${loop}p3"
# Every shutdown is the car cutting the power, so check it every mount.
tune2fs -c 1 "${loop}p3" >/dev/null

mount "${loop}p1" "$boot"
mount "${loop}p2" "$root"
mount "${loop}p3" "$data"

# --- what the first boot reads -----------------------------------------------

say "pointing cloud-init at the installer"

# The instance id has to match in both places, and has to be one cloud-init
# has not configured before, or none of this runs.
sed -i -e "s/ds=nocloud[^ ]*/ds=nocloud;i=$INSTANCE/" "$boot/cmdline.txt"
grep -q "ds=nocloud" "$boot/cmdline.txt" ||
    sed -i "s|\$| ds=nocloud;i=$INSTANCE|" "$boot/cmdline.txt"
# Pi OS expands the root filesystem on first boot - `resize` on trixie, an
# init= hook on older images - which here would run straight into the
# partition holding everything the bridge keeps. The sizes were decided
# above; nothing is left to grow into.
sed -i -e "s| resize\b||" \
    -e "s| init=/usr/lib/raspberrypi-sys-mods/firstboot||" "$boot/cmdline.txt"
grep -q "cfg80211.ieee80211_regdom" "$boot/cmdline.txt" ||
    sed -i "s|\$| cfg80211.ieee80211_regdom=$COUNTRY|" "$boot/cmdline.txt"

printf 'instance-id: %s\nlocal-hostname: %s\n' "$INSTANCE" "$PI_HOSTNAME" > "$boot/meta-data"

if [ -n "${PASSWORD:-}" ]; then
    hash=$(openssl passwd -6 "$PASSWORD") || die "openssl is needed to hash PASSWORD"
    credential="    hashed_passwd: $hash
    lock_passwd: false"
else
    credential="    ssh_authorized_keys:
      - $SSH_KEY
    lock_passwd: true"
fi

cat > "$boot/user-data" <<EOF
#cloud-config
hostname: $PI_HOSTNAME
timezone: $TIMEZONE

# Both off deliberately: the root filesystem was sized when this image was
# built, and growing it here would run over the partition holding everything
# the bridge keeps.
growpart:
  mode: off
resize_rootfs: false

users:
  - name: $USERNAME
    groups: [adm, sudo, audio, video, netdev, bluetooth, gpio, i2c, spi]
    shell: /bin/bash
    sudo: ALL=(ALL) NOPASSWD:ALL
$credential

# Through sh rather than directly: FAT carries no execute bit, so whether the
# installer looks executable depends on how /boot/firmware is mounted.
runcmd:
  - [ sh, -c, "sh /boot/firmware/tesbridge/install.sh > /var/log/tesbridge-install.log 2>&1" ]

# The installer turns the card read-only, which only takes effect on a reboot.
power_state:
  mode: reboot
  condition: test -f /var/log/tesbridge-install.log
EOF

# --- the bridge --------------------------------------------------------------

say "staging the bridge and the frontend"
PREBUILT="$BIN" sh "$ROOT/pi/stage.sh" "$boot" >/dev/null

if [ -n "${PSK:-}" ]; then
    sed -i "s|^psk = .*|psk = \"$PSK\"|" "$boot/tesbridge/tesbridge.toml"
fi
if grep -q '^psk = "change-me-please"' "$boot/tesbridge/tesbridge.toml"; then
    say "WARNING: the access point still has the placeholder passphrase; set PSK"
fi

# dpkg installs these on the Pi, so they have to be built for the release the
# image is rather than the release this container happens to be. Mixing them
# gets as far as a dependency error on first boot, by which time nobody is
# watching.
image_release=$(awk -F= '/^VERSION_CODENAME/ {print $2}' "$root/etc/os-release")
here_release=$(awk -F= '/^VERSION_CODENAME/ {print $2}' /etc/os-release)

# Installing them into the image is better than leaving debs for the first
# boot to unpack: the packages arrive configured, by the image's own apt
# against Raspberry Pi's own archive, and the first boot has that much less
# to go wrong at. It needs an aarch64 interpreter registered with the kernel,
# which a privileged container can do and an ordinary one cannot.
install_into_image() {
    command -v qemu-aarch64-static >/dev/null 2>&1 ||
        DEBIAN_FRONTEND=noninteractive apt-get install -y -qq qemu-user-static >/dev/null 2>&1 ||
        return 1

    mountpoint -q /proc/sys/fs/binfmt_misc ||
        mount -t binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc 2>/dev/null ||
        return 1

    # The F flag has the kernel open the interpreter now and hold it, so it
    # keeps working inside the chroot where that path does not exist.
    if [ ! -e /proc/sys/fs/binfmt_misc/qemu-aarch64-tesbridge ]; then
        printf ':qemu-aarch64-tesbridge:M::\\x7fELF\\x02\\x01\\x01\\x00\\x00\\x00\\x00\\x00\\x00\\x00\\x00\\x00\\x02\\x00\\xb7\\x00:\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\x00\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\xff\\xfe\\xff\\xff\\xff:%s:F' \
            "$(command -v qemu-aarch64-static)" > /proc/sys/fs/binfmt_misc/register 2>/dev/null || return 1
        registered=yes
    fi

    mount --bind /dev "$root/dev"
    mount --bind /dev/pts "$root/dev/pts" 2>/dev/null || true
    mount -t proc proc "$root/proc"
    mount -t sysfs sys "$root/sys"
    # The initramfs hook copies what it builds here, which is also where the
    # overlay's kernel command line lives.
    mount --bind "$boot" "$root/boot/firmware"
    cp /etc/resolv.conf "$root/etc/resolv.conf.tesbridge" 2>/dev/null || true
    mv "$root/etc/resolv.conf" "$root/etc/resolv.conf.image" 2>/dev/null || true
    cp /etc/resolv.conf "$root/etc/resolv.conf"

    chroot "$root" /bin/sh -c '
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq >/dev/null 2>&1
        apt-get install -y -qq --no-install-recommends '"${PACKAGES:-overlayroot acme.sh pipewire wireplumber libspa-0.2-bluetooth bluez-tools nftables}"' >/dev/null 2>&1
        apt-get clean
    ' || { say "WARNING - the install inside the image failed"; }

    rm -f "$root/etc/resolv.conf"
    mv "$root/etc/resolv.conf.image" "$root/etc/resolv.conf" 2>/dev/null || true
    umount "$root/boot/firmware" "$root/sys" "$root/proc" \
        "$root/dev/pts" "$root/dev" 2>/dev/null || true
    [ "${registered:-}" = yes ] &&
        echo -1 > /proc/sys/fs/binfmt_misc/qemu-aarch64-tesbridge 2>/dev/null
    return 0
}

if install_into_image; then
    say "packages installed inside the image"
elif [ "$image_release" != "$here_release" ]; then
    say "WARNING: the image is Debian $image_release and this container is $here_release,"
    say "         so the packages below are being left out. Run this in"
    say "         debian:$image_release-slim to have them staged."
else
    # Everything the Pi would otherwise have to apt-get for, which it cannot:
    # the overlay machinery, the audio stack whose HFP is what makes a phone
    # treat this as a car, and the ACME client behind the certificate that
    # makes the browser share its location.
    say "collecting the packages the Pi cannot fetch for itself"
    debs="$root/opt/tesbridge/debs"
    mkdir -p "$debs"
    dpkg --add-architecture arm64 >/dev/null 2>&1 || true
    apt-get update -qq >/dev/null 2>&1 || true
    # --download-only resolves the arm64 dependency graph without unpacking
    # anything into this container, which is the only reason this works from
    # an amd64 machine at all.
    # Architecture-tagged where the package has one: an `all` package asked
    # for here resolves its own dependencies for this machine's architecture,
    # which is why cryptsetup is named rather than left to overlayroot.
    apt-get clean
    if apt-get install -y -qq --download-only --no-install-recommends \
        ${PACKAGES:-overlayroot cryptsetup:arm64 cryptsetup-bin:arm64 acme.sh \
            pipewire:arm64 pipewire-bin:arm64 wireplumber:arm64 \
            libspa-0.2-bluetooth:arm64 bluez-tools:arm64 nftables:arm64} >/dev/null 2>&1; then
        # Only what the Pi can actually install. apt resolves part of the
        # graph for this machine on the way past, and an amd64 deb on an
        # arm64 Pi is 30MB of card and a line of noise in the install log.
        cp /var/cache/apt/archives/*_arm64.deb /var/cache/apt/archives/*_all.deb \
            "$debs/" 2>/dev/null || true
        say "staged $(ls "$debs" | wc -l) packages, $(du -sh "$debs" | cut -f1)"
    else
        say "WARNING - could not download the packages; the first boot will"
        say "          come up without the overlay, HFP or a way to get a cert"
    fi
fi

# --- where the bridge keeps things -------------------------------------------

say "arranging the data partition"
mkdir -p "$root/mnt/tesbridge"

# Everything that has to outlive a reboot once the root is an overlay: not
# only the configuration and the settings, but the Bluetooth bonds and the
# lingering that runs the audio stack - a head unit that forgets those is one
# a phone pairs with and immediately drops.
persisted() { sed -e 's/#.*//' -e '/^[[:space:]]*$/d' "$ROOT/pi/persist-paths"; }
persisted | while IFS=: read -r sub target; do
    mkdir -p "$data/$sub" "$root$target"
    # The image has these already in some cases - bluetooth's directory, the
    # access point profile - so they move rather than being left behind the
    # mount that is about to cover them.
    if [ -n "$(ls -A "$root$target" 2>/dev/null)" ]; then
        cp -a "$root$target/." "$data/$sub/" 2>/dev/null || true
        chmod --reference="$root$target" "$data/$sub" 2>/dev/null || true
        rm -rf "${root:?}$target"/* 2>/dev/null || true
    fi
done

uuid=$(blkid -s UUID -o value "${loop}p3")
add() {
    target=$(echo "$1" | awk '{print $2}')
    grep -qE "^[^#]*[[:space:]]$target[[:space:]]" "$root/etc/fstab" && return 0
    printf '%s\n' "$1" >> "$root/etc/fstab"
}
# nofail so a card that somehow comes up without its data partition still
# boots far enough to be fixed; the bridge says loudly when it finds its
# settings on an overlay instead.
add "UUID=$uuid /mnt/tesbridge ext4 defaults,noatime,nofail 0 2"
persisted | while IFS=: read -r sub target; do
    add "/mnt/tesbridge/$sub $target none bind,nofail 0 0"
done

sync
cleanup
trap - EXIT INT TERM

say "done: $OUT"
say "write it with Raspberry Pi Imager or: dd if=$OUT of=/dev/sdX bs=4M conv=fsync status=progress"
