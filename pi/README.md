# Setting the Pi up

Two things the Pi needs that tesbridge itself does not do: a way in, and an
access point for the phone to join. Both are prepared on the SD card, so the
first boot arrives with everything already in place - which it has to, because
the Pi has no uplink: `wlan0` becomes the access point, and an access point
with nothing behind it cannot fetch a package.

## Building and staging

With the card in a reader:

```sh
./pi/stage.sh /run/media/$USER/bootfs
```

That cross-compiles for aarch64 through the flake's `cross-aarch64` shell and
copies everything the first boot needs onto the card. Cross-compiling rather
than emulating because nixpkgs' cache already carries the toolchain, so the
whole build is a couple of minutes.

Two details the shell exists to get right. cargo links with plain `cc` unless
told otherwise, which is the *native* compiler, and its ld rejects the first
aarch64-specific flag rustc hands it
(`ld.bfd: unrecognized option '--fix-cortex-a53-843419'`) - so the shell names
the target linker. And it deliberately offers no libclang: `aws-lc-sys` runs
bindgen whenever it can find one, and loading it here fails on a glibc mismatch
(`librt.so.1: undefined symbol: __pointer_chk_guard`), while the bindings it
ships cover this triple exactly.

The result is checked against what the Pi can actually run: the highest glibc
symbol version it asks for is 2.34 against Pi OS trixie's 2.41, and every
library it needs - `libdbus-1.so.3`, `libgcc_s.so.1`, `libm.so.6`, `libc.so.6` -
is already in the image.

What is left is the one thing a nix-built binary cannot inherit from Debian:
the compiler wrapper names a dynamic linker inside the store, so `stage.sh`
repoints it at `/lib/ld-linux-aarch64.so.1` and drops the RUNPATH while it is
there. Without that the binary is a perfectly good aarch64 executable that will
not start, and the diagnosis is misleading from both ends - systemd says
`203/EXEC` and a shell says `cannot execute: required file not found`, where
the file not found is the loader rather than the binary. `readelf -l | grep
INTERP` is what actually answers it; `NEEDED` and `RUNPATH` look fine.

## What is on the card

`install.sh`, `setup-ap.sh`, `tesbridge.service`, `tesbridge.toml`, the `web/`
frontend and the `tesbridge` binary land in `/boot/firmware/tesbridge/`, and
cloud-init is pointed at the installer:

```yaml
runcmd:
  - [ sh, -c, "sh /boot/firmware/tesbridge/install.sh > /var/log/tesbridge-install.log 2>&1" ]
```

through `sh` rather than directly, because FAT carries no execute bit and so
whether the installer looks executable depends on how `/boot/firmware` happens
to be mounted.

cloud-init runs that once per *instance*, and Raspberry Pi Imager's instance
has already been used by the first boot. So the id is changed in two places
that have to agree - `instance-id` in `meta-data`, and the `i=` in
`ds=nocloud;i=...` in `cmdline.txt` - which is what presents the card as a
machine cloud-init has not configured before. Bump it again to make the
installer re-run.

`install.sh` is idempotent: it replaces the binary and the frontend, leaves
`/etc/tesbridge/tesbridge.toml` and the stored settings in
`/var/lib/tesbridge` alone, and reads the access point's SSID, passphrase and
address back out of the installed config so the network it creates and the
network the bridge describes to the phone cannot disagree.

The staged `tesbridge.toml` is also the one place the access point's real
passphrase lives. `stage.sh` never overwrites it, and it is deliberately not in
this repository - what is committed carries a placeholder, and staging warns if
the card still has it.

## Getting a shell on a Pi that is not on the network yet

The USB-C port is not a way in by default. On a Pi 5 it is a power input and an
*xHCI host*; it only presents itself as a device to the machine it is plugged
into if the boot partition asks for it. Until then the host enumerates nothing
at all - no new interface, no serial port, no USB device.

That is what the two boot-partition edits are for:

```
# config.txt
dtoverlay=dwc2,dr_mode=peripheral

# cmdline.txt - one line, and the firmware is unforgiving about that
modules-load=dwc2,g_ether g_ether.dev_addr=02:00:00:00:00:01 g_ether.host_addr=02:00:00:00:00:02
```

The Pi then appears on the host as a USB ethernet interface. Both addresses are
pinned because the host names the interface after the one it is given, so
without pinning `g_ether` randomises both ends every boot and the host's
network profile stops matching. With them fixed the host's interface is always
`enx020000000002`.

The link is brought up by `tesbridge-usb0.service`, bound to the interface
itself (`BindsTo=sys-subsystem-net-devices-usb0.device`), and NetworkManager is
told to leave `usb0` alone. That split matters more than it looks. The obvious
thing is to let NetworkManager hold the profile, but NM waits for carrier before
activating, and on a USB gadget the carrier it waits for is asserted by the peer
only once this end is already up - so NM is waiting on something its own
activation would have caused. A host that power cycles a few times exhausts NM's
autoconnect retries, and because this link *is* the way in, there is then no way
to reach the machine to tell it to try again. `ip` in a oneshot unit has no
retry counter and no opinion about carrier.

Addressing is static on both ends and carries no gateway:

| end | address |
|---|---|
| Pi, `usb0` | 10.55.0.1/24 |
| host | 10.55.0.2/24 |

```sh
# on the machine the cable goes to, once
nmcli connection add type ethernet ifname enx020000000002 con-name tesbridge-usb \
    ipv4.method manual ipv4.addresses 10.55.0.2/24 \
    ipv4.never-default yes ipv4.ignore-auto-dns yes ipv6.method ignore

ssh tesbridge@10.55.0.1        # and the frontend on http://10.55.0.1:8080/
```

Static rather than DHCP on purpose. The obvious thing is to let
NetworkManager's `shared` mode run a DHCP server on the Pi's end, but that
hands the host a default route through a Pi which has no uplink, so plugging
the cable in would quietly break the host's internet. `never-default` on the
host is the same precaution from the other side.

One thing to know: **the Pi is then powered by the host port.** A laptop USB-C
port offers 5 V / 3 A where a Pi 5 asks for 5 V / 5 A, so the firmware logs an
undervoltage warning and caps what the USB-A ports may draw. Fine for a bare
board, not fine with a drive attached.

The serial console is enabled too (`console=serial0,115200`, already in
`cmdline.txt`), so a USB-UART adapter on pins 8, 10 and 14 is a second way in
that does not depend on anything booting correctly.

## Testing it without a phone

Android Auto cannot be emulated - it wants Google's app on real hardware with a
real radio, and neither the Android emulator's virtual Bluetooth nor any USB
emulation substitutes. But the Bluetooth half of the handshake is a small
protobuf conversation over RFCOMM, and that is where a head unit gets it wrong,
so `fake-phone.py` plays the phone's side from any Linux machine with a
Bluetooth adapter:

```sh
bluetoothctl --timeout 25 scan on
bluetoothctl pair D8:3A:DD:00:11:22     # the head unit accepts automatically
./pi/fake-phone.py D8:3A:DD:00:11:22
```

It checks the things that are wrong in practice - that anything is listening at
all, that the head unit opens with a socket info request carrying a real
address and port, and that it answers with an SSID, a passphrase, a BSSID that
is not a placeholder, and WPA2:

```
socket info request: ip=10.42.0.1 port=5277
network info: ssid='tesbridge' psk='...' bssid=D8:3A:DD:00:11:21 security=wpa2 ap=static

the bluetooth half of the handshake is correct
```

What it cannot tell you is whether a real phone will *choose* to start
projection, since that depends on the HFP connection and on Android's own
judgement about what counts as a car. It tells you the head unit is not the
reason if it does not.

## The access point

`install.sh` calls `setup-ap.sh` to create it, and it can also be run on its
own. Wireless Android Auto needs **5 GHz** - a phone will
refuse a 2.4 GHz-only head unit - so the script asks for band `a` on channel 149
and sets the regulatory domain first, without which the radio never comes up on
5 GHz at all.

Two details of that profile are there because of the car rather than the phone,
and both present as a network the car simply does not list:

- **The channel has to be one the car's region allows.** A Tesla lists only the
  5 GHz channels in its own table and ignores everything else - not weak, not
  refused, absent. The table is in the owner's manual under Wi-Fi, and it
  differs by region and by car: the one this was built against allows 100-140
  and 149-165 and *not* 36-48, which is the opposite of what the generic
  manual page says. If the network does not appear, read the car's own copy.
- **`pmf` is disabled.** Left at NetworkManager's default the profile comes up
  as a WPA2/WPA3 transition access point - a phone reports it as WPA3-Personal
  and joins over SAE quite happily, while a car whose wifi predates WPA3 does
  not list it at all.

## What the car checks before it will keep a network

A Tesla will not stay on a network that cannot prove the internet is there, and
its browser will not open a private address. `setup-offline.sh` answers both,
and runs on every boot from `tesbridge-offline.service`; the long version is in
the comments at the top of that script. In short:

- The names the car checks - `connman.vn.tesla.services` and friends - resolve
  to an address this Pi answers for, and `online-check.py` answers them with
  the one header connman wants. Without this the car reports "The Internet is
  unreachable", releases its lease and leaves.
- The name on the certificate resolves to a second such address. Both are in
  `203.0.113.0/24`, reserved for documentation and so owned by nobody, and a
  nat rule sends them straight back to the access point's own address.

The frontend is then reached at `https://<the certificate's name>/`, which is
also what gets the browser to share its location.

```sh
sudo PSK='something-better' ./pi/setup-ap.sh
```

It prints the values that then have to match `[wireless]` in
`tesbridge.toml`. The BSSID is not among them, because that one is not kept in
step by hand: the bridge reads it from `[wireless] interface` at the start of
every session. It has to be right - the phone is handed the MAC and uses it to
pick the network out, so a wrong one presents as the Bluetooth handshake
completing and the Wi-Fi association silently never happening - which is
exactly why it is read from the kernel rather than typed. The script also sets
`cloned-mac-address permanent`, so NetworkManager cannot randomise the address
out from under a session that has already told the phone what to look for.

## Surviving the power going away

The Pi is powered from a car USB port, which stops without warning when the
car sleeps. What that corrupts is the SD card, mounted read-write.

`setup-overlay.sh` deals with it in the only order that is safe. First it
moves `/etc/tesbridge` and `/var/lib/tesbridge` - the configuration, the
certificate and the stored settings - onto a filesystem of their own, bound
back into place through `/etc/fstab`. Then it turns the root filesystem into
an overlay, so nothing the running system writes ever reaches the card.

```sh
sudo ./pi/setup-overlay.sh                            # what is the state now
sudo DATA_DEV=/dev/sda1 FORMAT=1 ./pi/setup-overlay.sh
sudo reboot
```

Doing it the other way round is the trap the script exists to prevent. An
overlay on its own discards every write at the next boot, so a certificate
renewed overnight and every setting changed through the web pages would be
gone by morning with nothing to say so. The script refuses while those two
directories are still on the root filesystem, and the bridge logs an error at
startup if it ever finds itself running that way.

The data device is usually a USB stick or SSD. A second partition on the card
would do, but the root filesystem has already expanded to fill the card by the
time anyone runs this, so that has to be arranged when the card is flashed.

`--off` puts the card back to read-write if something needs installing.

What the overlay does not cover is the settings file itself, which lives on
the writable filesystem by design. That is why it is written to a temporary
file and renamed over the old one: a rename is atomic, so an interrupted write
loses the change that was in flight rather than the file.

## What wireless Android Auto needs beyond this

A phone will not start wireless projection just because the head unit
advertises the Android Auto service. Two further things have to be true, and
both were found the hard way against a phone that bonded over Bluetooth and
then dropped the link without ever opening a channel:

- **Something has to answer the pairing request.** BlueZ will not complete a
  pairing it has nobody to ask about: with no agent registered it logs
  `No agent available for request type 2` and `device_confirm_passkey:
  Operation not permitted`, and the phone sees the link drop the moment it
  tries. Every pairing that worked here worked because someone had
  `bluetoothctl` open at the time, which registers an agent while it runs and
  takes it away when it exits - a detail that is invisible until the first
  time you pair a phone from the driver's seat. `tesbridge-btagent.service`
  runs `bt-agent --capability=NoInputNoOutput`, which is the honest
  description of a device with neither, and makes it a Just Works pairing.
- **An HFP connection has to be established first.** Android Auto uses it to
  tell a car from any other paired device:
  [open-android-auto](https://github.com/mrmees/open-android-auto/blob/main/docs/wireless-bluetooth-setup.md)
  puts it as "the Android Auto app requires an active HFP connection to the head
  unit before it will initiate wireless AA setup". The symptom without it is
  exact: `bluetoothctl connect` fails with
  `br-connection-profile-unavailable`, because the phone offers
  `Handsfree Audio Gateway (0000111f)` and the head unit offers nothing it can
  pair that with.

So the Pi needs an HFP implementation, which means one install:

```sh
sudo apt install pipewire wireplumber libspa-0.2-bluetooth
```

`install.sh` does the rest, and two parts of it are not obvious.

The audio stack is a *user* service, so it needs `loginctl enable-linger` to
start on a machine nobody logs in to. And even lingering it stays silent,
because WirePlumber gates its Bluetooth monitor on having a seat:
`bluez.lua` starts the monitor only when logind reports the session `active`,
and both ssh logins and lingering sessions report `online`. A head unit never
has a seat, so the monitor never starts. `wireplumber-headless.conf` turns that
gate off:

```
wireplumber.profiles = {
  main = {
    monitor.bluez.seat-monitoring = disabled
  }
}
```

One trap comes with it. HFP takes RFCOMM channels - on this Pi the hands-free
unit lands on 7 and gateways on 8 and 13 - so the Android Auto profile has to
ask for a channel none of them has claimed. Ask for an occupied one and BlueZ
reports the registration as successful and then listens nowhere, which looks
exactly like a phone that will not connect. `fix-rfcomm-channel` exists to keep
it clear of them; a channel pinned to 8 on the strength of one document being
observed to use it is how this was found.

The difference is visible in `bluetoothctl show`. Before, the adapter offers
only AVRCP and the Android Auto service. After, it offers what a phone is
looking for:

```
Handsfree               (0000111e)
Handsfree Audio Gateway (0000111f)
Audio Sink              (0000110b)
Audio Source            (0000110a)
Class: 0x006c0408   (was 0x00400408)
```

It cannot come from tesbridge itself for now. In HFP the hands-free unit
initiates and the phone is the audio gateway, so the head unit has to connect
*out*, and `bluetooth-rust`'s Linux backend cannot: `linux.rs` sets
`Role::Server` whenever a channel is given, and its only outbound `connect` is
in the Windows backend. Adding client-role profiles and `ConnectProfile` there
is the eventual fix, and would spare a car Pi from needing an audio stack it
otherwise has no use for.

**The onboard radio can be an access point and a client at once, but only on
one channel.** The BCM4345/6 says so itself:

```
* #{ managed } <= 2,               ... #channels <= 2
* #{ managed } <= 1, #{ AP } <= 1, ... #channels <= 1
```

Two stations may span two channels; an access point and a station may not. So
joining another network means the access point moves to that network's channel,
and what that costs depends on the channel:

| the other network | effect |
|---|---|
| 5 GHz, same channel as the access point | nothing, it just works |
| 5 GHz, another non-DFS channel | access point moves; phone and car drop briefly |
| 5 GHz DFS channel | an access point may not transmit there at all |
| 2.4 GHz | access point follows, and **wireless Android Auto stops working** |

The last row is the one that matters: a phone will not project to a 2.4 GHz
head unit, so joining a 2.4 GHz network does not degrade Android Auto, it
disables it.

A second radio sidesteps all of it - a USB Wi-Fi dongle as the station leaves
`wlan0` to the access point on whatever channel it likes. On a bench, ethernet
does the same for less money.
