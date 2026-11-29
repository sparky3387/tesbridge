#!/bin/sh
# Build tesbridge for the Pi and stage it, with everything the first boot
# needs, on a mounted SD card boot partition.
#
#   ./pi/stage.sh /run/media/$USER/bootfs
#
# The boot partition is used because it is FAT, so it can be written without
# root from the machine holding the card, and because the Pi mounts it at
# /boot/firmware where cloud-init's installer can find it.
set -eu

BOOT="${1:?usage: stage.sh <path to the card's boot partition>}"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
DEST="$BOOT/tesbridge"
BIN=target/aarch64-unknown-linux-gnu/release/tesbridge

[ -d "$BOOT" ] || { echo "$BOOT is not a directory" >&2; exit 1; }
[ -f "$BOOT/config.txt" ] || { echo "$BOOT has no config.txt - is that the boot partition?" >&2; exit 1; }

cd "$ROOT"

# The image builder has already produced a binary, in a container with no Nix
# in it, so it hands one over rather than asking for another.
if [ -n "${PREBUILT:-}" ]; then
    echo "stage: using $PREBUILT"
    BIN="$PREBUILT"
else
    echo "stage: building for aarch64"
    nix develop .#cross-aarch64 --command cargo build --release
fi

# nixpkgs' compiler wrapper hands the linker a `-dynamic-linker` inside the
# store, so the binary names an interpreter that exists only here. Debian never
# finds it and execve fails with ENOENT, which systemd reports as 203/EXEC and
# a shell reports as the memorable "cannot execute: required file not found" -
# the file it cannot find being the loader, not the binary. Pointing it at
# Debian's own loader is the whole fix.
#
# The RUNPATH names store paths too. The loader skips the ones that do not
# exist and finds everything in the default search path, so this part is
# tidiness rather than necessity.
patch() {
    if command -v patchelf >/dev/null 2>&1; then
        patchelf "$@"
    else
        nix run nixpkgs#patchelf -- "$@"
    fi
}
# A binary built in the container already names Debian's loader, and patchelf
# is not in there to ask again.
if ! head -c 4096 "$BIN" | grep -aq "/lib/ld-linux-aarch64.so.1"; then
    patch --set-interpreter /lib/ld-linux-aarch64.so.1 --remove-rpath "$BIN"
fi

echo "stage: copying to $DEST"
mkdir -p "$DEST"
install -m755 "$BIN" "$DEST/tesbridge"
install -m755 pi/install.sh pi/setup-ap.sh pi/setup-overlay.sh \
    pi/setup-offline.sh pi/online-check.py "$DEST/"
install -m644 pi/persist-paths "$DEST/"
install -m644 pi/tesbridge.service pi/tesbridge-usb0.service \
    pi/tesbridge-btagent.service \
    pi/tesbridge-online.service pi/tesbridge-offline.service \
    pi/nm-unmanage-usb0.conf pi/wireplumber-headless.conf \
    pi/tesbridge-cert-renew.service pi/tesbridge-cert-renew.timer "$DEST/"

# Not overwritten, because the staged copy is where the access point's real
# passphrase lives - it is deliberately not in the repository.
if [ -f "$DEST/tesbridge.toml" ]; then
    echo "stage: keeping the staged tesbridge.toml"
else
    install -m644 tesbridge.toml "$DEST/tesbridge.toml"
fi
if grep -q '^psk = "change-me-please"' "$DEST/tesbridge.toml"; then
    echo "stage: WARNING - the staged config still has the placeholder passphrase"
fi

rm -rf "$DEST/web.new"
cp -r web "$DEST/web.new"
rm -rf "$DEST/web"
mv "$DEST/web.new" "$DEST/web"

sync
echo "stage: done"
echo
echo "the first boot runs $DEST/install.sh through cloud-init, which only"
echo "happens if the instance id is one cloud-init has not seen - bump it in"
echo "both $BOOT/meta-data and the ds=nocloud;i= in $BOOT/cmdline.txt."
