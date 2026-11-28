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

echo "stage: building for aarch64"
nix develop .#cross-aarch64 --command cargo build --release

# The binary comes out with a RUNPATH naming store paths that do not exist on
# the Pi. The loader skips them and finds everything in the default search path
# anyway, but leaving it in means shipping a binary that looks up libraries
# somewhere it has no business looking.
if command -v patchelf >/dev/null 2>&1; then
    patchelf --remove-rpath "$BIN"
else
    nix run nixpkgs#patchelf -- --remove-rpath "$BIN"
fi

echo "stage: copying to $DEST"
mkdir -p "$DEST"
install -m755 "$BIN" "$DEST/tesbridge"
install -m755 pi/install.sh pi/setup-ap.sh "$DEST/"
install -m644 pi/tesbridge.service "$DEST/"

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
