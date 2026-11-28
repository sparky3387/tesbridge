# Setting the Pi up

Two things the Pi needs that tesbridge itself does not do: a way in, and an
access point for the phone to join.

## Getting a shell on a Pi that is not on the network yet

The USB-C port is not a way in by default. On a Pi 5 it is a power input and an
*xHCI host*; it only presents itself as a device to the machine it is plugged
into if the boot partition asks for it. Until then the host enumerates nothing
at all - no new interface, no serial port, no USB device.

To enable it, with the card in a machine that can read it, on the boot
partition (`/boot/firmware` on the running Pi, usually labelled `bootfs` when
mounted elsewhere):

```sh
# config.txt, under [all]
dtoverlay=dwc2,dr_mode=peripheral

# cmdline.txt - one line, insert immediately after rootwait
modules-load=dwc2,g_ether

# and so sshd starts on first boot
touch ssh
```

The Pi then appears on the host as a USB ethernet interface. Both ends take a
link-local address, so `ssh tesbridge.local` works once avahi is up on the Pi -
which it is by default on Raspberry Pi OS.

Worth knowing before choosing this route:

- **It needs the card in a reader anyway**, which is the same access the easier
  options need. If the card is already in front of you, preconfiguring Wi-Fi and
  SSH there - Raspberry Pi Imager's advanced options write both without
  reflashing - gets you in over the network with nothing further to do.
- **The Pi is then powered by the host port.** A laptop USB-C port offers
  5 V / 3 A where a Pi 5 asks for 5 V / 5 A, so the firmware logs an undervoltage
  warning and caps what the USB-A ports may draw. Fine for a bare board, not
  fine with a drive attached.

## The access point

`setup-ap.sh` creates it. Wireless Android Auto needs **5 GHz** - a phone will
refuse a 2.4 GHz-only head unit - so the script asks for band `a` on channel 36
and sets the regulatory domain first, without which the radio never comes up on
5 GHz at all.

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

**The onboard radio cannot usefully be an access point and a client at the same
time.** The Broadcom chip in the Pi 5 nominally supports it, but AP+STA shares
one channel and one antenna chain, and in practice the access point drops
clients whenever the station side scans. For a Pi in a car this does not matter -
there is no other network to join. For a Pi on a bench that also wants internet,
give it ethernet and leave `wlan0` to the access point.
