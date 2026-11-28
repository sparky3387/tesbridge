# tesbridge

Serves an Android Auto head unit session to the
[Tesla Android web frontend](https://github.com/tesla-android/frontend), so a
phone's Android Auto interface appears in any browser - including a Tesla's.

Two existing projects do most of the work:

- [`android-auto`](https://github.com/uglyoldbob/android-auto) implements the
  Android Auto protocol as a head unit: USB and wireless transports, TLS, frame
  reassembly, channel multiplexing. It hands over h264 video and PCM audio, and
  takes touch and sensor events back.
- [tesla-android/frontend](https://github.com/tesla-android/frontend) is a
  framework-free web UI that renders a remote display over WebSockets, with an
  h264 WebCodecs renderer, a FLAC-in-MP4 audio player, touch capture and
  geolocation forwarding.

tesbridge is the piece in the middle: it implements the protocol crate's head
unit traits and serves exactly the HTTP and WebSocket surface the frontend
already expects.

## How the two halves meet

```
   phone                       tesbridge                        browser
     |                                                             |
     |  h264 Annex-B      ──►  pass through, cache SPS/PPS+IDR  ──►|  /sockets/display
     |  PCM 48k/16k       ──►  mix, duck, FLAC, fragment MP4    ──►|  /sockets/audio
     |  touch events      ◄──  evdev-style text ──► TouchEvent  ◄──|  /sockets/touchscreen
     |  GPS sensor        ◄──  location JSON ──► GPSLocation     ◄──|  /sockets/gps
     |                         display geometry, settings        ◄─►|  /api/*
```

What each path actually does:

**Video** is a pass-through. The phone encodes h264 and the browser decodes it,
so nothing transcodes anywhere - the Pi only moves bytes. The one piece of
cleverness is that parameter sets and the most recent keyframe are cached, and
replayed to each browser as it connects. Without that, a page load would show
nothing until the phone happened to emit its next keyframe.

That cache is empty for the first browser of a session, so there is a second
half: when there is nothing to prime with, the phone is asked for a key frame.
The protocol has no message for that, so the way to ask is to tell the phone
video focus has changed, which makes it restart its stream - and a restarted
stream opens with parameter sets and an IDR. Throttled to once a second,
because one page load opens several sockets at once.

The one byte that is rewritten is in the SPS. Android encodes `profile_idc = 66`
with no constraint flags, meaning unconstrained Baseline - a profile allowing
FMO, ASO and redundant slices that no hardware decoder implements, so VA-API has
no such profile and Firefox rejects the stream outright instead of falling back
to software (a black screen, with the decoder reporting `EncodingError`).
Chromium accepts it, since an encoder emitting bare 66 never actually uses those
tools. Setting `constraint_set0/1_flag` says so explicitly, and the stream then
decodes on the hardware path in every browser.

**Audio** is the only re-encode. Android Auto sends media as 48 kHz stereo and
the system and speech channels as 16 kHz mono, independently; the frontend plays
a single `audio/mp4; codecs="flac"` MediaSource stream. So the three channels
are resampled, mixed (ducking media under navigation prompts), encoded as FLAC -
lossless, so the phone's audio survives intact - and wrapped one frame per MP4
sample. Mixing is driven by arriving audio rather than a timer, so it cannot
drift against the phone's clock.

**Touch** is a translation between two different models. The frontend emits a
line-based imitation of multitouch evdev traffic because upstream drives a Linux
uinput device; Android Auto wants one event per gesture transition carrying every
pointer currently down, with Android's `PRESS` / `POINTER_DOWN` / `POINTER_UP` /
`RELEASE` semantics. `src/touch.rs` keeps the slot state to convert one into the
other, and lifts stuck pointers if a browser disappears mid-gesture.

**GPS** forwards browser geolocation to the phone as sensor data, which is what
lets navigation work for a phone that has the head unit between it and the sky.

## Running it

A Nix dev shell carries the toolchain and the C dependencies that `aws-lc-rs`
and BlueZ need:

```sh
nix develop
cargo run -- --config tesbridge.toml
```

Then open `http://localhost:8080/`. Without Nix you need a Rust toolchain plus
`cmake`, `clang`/`libclang`, `pkg-config` and D-Bus headers.

```
cargo test     # protocol translation, muxing and mixing are unit tested
```

### Testing without a Pi

Bluetooth and Wi-Fi are all that is needed. On any Linux box with a Bluetooth
adapter:

1. Bring up an access point and put its details in `[wireless]`. With
   NetworkManager:
   ```sh
   nmcli device wifi hotspot ifname wlan0 ssid tesbridge password change-me-please
   ip -4 addr show wlan0        # the address goes in `ip`
   ```
   The interface's MAC is read from the kernel at the start of each session, so
   only its name goes in the file, as `interface`. The phone uses that MAC to
   find the network, and a wrong one fails silently - Bluetooth pairing
   completes and the Wi-Fi association simply never happens - so it is the one
   value here not worth trusting to a copy and paste. `wifi_mac` overrides it
   for an access point running on another machine.
2. `cargo run`, then pair the phone over Bluetooth. Android offers Android Auto
   once it sees the head unit profile; accept, and it joins the access point and
   dials `ip:port` itself.
3. Open the frontend in a browser. The video channel deliberately waits for a
   browser before taking focus, so connect one within 15 seconds of the session
   starting or the phone will start without a viewer.

USB works too (`usb = true`) and needs no access point - handy for isolating
whether a problem is wireless or protocol.

### On a Raspberry Pi 5

Nothing is Pi-specific beyond the device info page, which reads
`/proc/device-tree/model`, `/sys/class/thermal/thermal_zone0/temp` and
`/proc/cpuinfo`.

The Pi binary builds anywhere Docker runs, which is the one way that needs
nothing installed but Docker itself:

```sh
docker build --target artifact --output type=local,dest=dist .
```

That leaves `dist/tesbridge`, an aarch64 binary linked against the ordinary
`/lib/ld-linux-aarch64.so.1`, and `dist/web` beside it. The toolchain runs
natively and cross compiles, so this is minutes rather than the hour an
emulated arm64 build takes. `nix build` does the same job and also installs
`web/` to `share/tesbridge/web`.

### A card image, rather than a card you prepare

`pi/make-image.sh` turns that binary into something to write to a card and
forget about:

```sh
docker run --rm --privileged -v /dev:/dev -v "$PWD:/src" -w /src \
    -e SSH_KEY="$(cat ~/.ssh/id_ed25519.pub)" -e PSK='your access point passphrase' \
    debian:trixie-slim sh pi/make-image.sh
```

It starts from Raspberry Pi OS Lite, stages the bridge and the frontend where
cloud-init's installer will find them, gives the bridge a partition of its own
for the configuration, the certificate and the stored settings, and carries
the packages a Pi with no uplink could never fetch - the overlay machinery,
the audio stack whose HFP is what makes a phone treat this as a car, and the
ACME client. The first boot installs all of it, makes the card read-only, and
reboots into a working head unit.

Two sizes it decides rather than discovers: the root filesystem is grown here
instead of on first boot, because Pi OS would otherwise expand it over the
data partition, and the data partition is 1 GiB (`DATA_SIZE`, `ROOT_EXTRA`).
`PI_HOSTNAME`, `COUNTRY`, `TIMEZONE` and `PASSWORD` cover the rest.

An existing card can be converted instead of reflashed: `pi/prepare-card.sh`
carves the data partition out of one that is already running, with the card
out of the Pi.

The load is light: video never transcodes, and FLAC at this block size costs a
percent or two of one core. The access point and Bluetooth stack are the parts
worth tuning.

## Choices worth knowing about

- **`android-auto` is pinned to a git revision**, not the published 0.3.8. The
  public API is identical, but HEAD carries the interleaved-TLS-fragment fix
  without which a session dies with a decrypt error as soon as the phone
  interleaves frames from another channel mid-message.
- **The display resolution is fixed.** Android Auto negotiates it once per
  session, so the frontend is told `isResponsive: 0` and scales its canvas to
  fit rather than asking for sizes that cannot be honoured. Change `[video]` and
  reconnect to change it.
- **Bluetooth pairing is accepted automatically**, with the passkey logged.
  That is how a head unit with no keyboard behaves, but it does mean any phone
  in range can pair while the adapter is discoverable.
- **Settings that belong to a full Tesla Android install** - soft AP, offline
  mode, firmware downloads, the updater - are accepted and ignored so the
  settings pages still render. The audio volume setting is stored and reported
  back so it survives a reload, but playback gain belongs to the browser, so
  nothing server side applies it.
- **The soft AP settings specifically.** The frontend offers a band and channel,
  and the bridge does not run the access point, so those are still discarded.
  They matter - wireless Android Auto needs 5 GHz - so the access point is set
  up alongside rather than through the bridge: see `pi/`.

## Settings

`tesbridge.toml` is the operator's file: hand-edited, full of comments, and
never written back. Anything the frontend's settings pages change is stored as
a JSON overlay at `state_file` instead, and that overlay wins on the next start.
Delete it to return to the configured defaults.

The settings pages can change audio and GPS, which take effect immediately, plus
a handful that Android Auto only reads during service discovery:

| setting | where |
|---|---|
| resolution, frame rate, density | Display |
| driver position, theme, hidden status bar elements | Head Unit |
| night mode, and the hours it uses | Head Unit |
| hostname, contact address, DNS token, staging | Certificate |

Because the protocol reads those once per session, changing one drops the
Android Auto session and brings a new one up carrying the new value. The phone
reconnects on its own, over USB in a couple of seconds. The frontend says as
much when you change one.

The display three take effect immediately that way - a density change is visible
on the next frame. The night settings are read continuously rather than at
session start, so they apply without the phone going anywhere.

**Driver position needs more than the field it is sent in.** Field 6 of
`ServiceDiscoveryResponse` is a four valued enum - left, right, centre,
unknown - rather than the boolean the crate modelled it as, which inverted its
meaning. Sending it correctly still changed nothing, because Android Auto
rewrites the reported position to right hand drive before its layout chooser
ever sees it, under a pair of server side flags. The one documented escape is
a blended ui config in the video configuration: a head unit that describes the
window it draws into is taken as knowing its own car, and the rewrite is
skipped. The bridge sends one with square corners, and the app rail, status
bar and media card then follow the configured side.

The theme and the hidden status bar elements travel in the video
configuration's `UiConfig` instead, which is where current Android Auto puts
them; the old `hide_clock` sat at a `ServiceDiscoveryResponse` field the phone
no longer defines, which is why it did nothing.

The element list has a version gate on it: Android Auto only reads it when the
head unit asked for protocol version 4.3 or newer. The bridge asks for 6.1,
which is what a current head unit asks for, and also sends the legacy form -
the clock, phone signal and battery as masks 1, 2 and 4 in
`ServiceDiscoveryResponse.session_configuration` - from the same setting, so
it works either way. In practice the clock does disappear when asked for;
battery and phone signal are sent, parsed, and ignored by the phone.

**Night is a sensor, not a clock.** Android Auto's automatic theme and the
night palette navigation apps draw with both follow the head unit's night
sensor, which in a car is a wire from the headlight circuit. The bridge
declares that sensor and answers it either from civil twilight at the car's
last reported position, or from a pair of local times - a setting, because a
car that shares no position still needs an answer.

Which also solves the clock. A Pi without a battery on its real time clock
boots at whatever time it last shut down, and has no internet in a car to
correct that from. Every location update the browser sends carries the moment
the fix was taken by the car's own clock, so the bridge takes the time from
there when NTP has had no chance to speak.

`[video]` also carries letterboxing margins and content insets for a panel
whose aspect ratio is not one Android Auto offers. Both default to zero,
which is right for a browser that can letterbox the stream itself.

`[head_unit]` declares what the car runs on - `fuel_types` and
`ev_connectors`, defaulting to electric on NACS and Supercharger. Android Auto
hands these to navigation apps, which is what makes Google Maps offer charging
stops rather than petrol stations. They are part of the sensor channel the
bridge already advertises, so they cost nothing extra to send. Also untried
against a phone.

The Display page is patched to offer what Android Auto can actually carry -
480p/720p/1080p and 30/60 Hz - rather than Tesla Android's own virtual display
presets, and density is its own control instead of being derived from the
resolution. See `web/PATCHES.md`.

## https, and why it is not optional

The frontend is served over plain http until a certificate exists, and that
costs more than it looks like: browsers only hand over `navigator.geolocation`
in a secure context, and that location is the only GPS the phone gets. Over
http the position is never offered and nothing reports an error - navigation on
the phone simply has nothing to go on.

So the Certificate page asks for a hostname, a contact address and a DNS API
token, and gets a certificate from Let's Encrypt over DNS-01. Nothing about the
deployment is in the source: the name is a setting, because a certificate
belongs to an installation rather than to the software.

DNS-01 rather than the usual http challenge because a head unit is never
reachable from the internet. The work is done by `acme.sh`, which speaks about
a hundred and fifty DNS APIs, so supporting a second provider is a dropdown
entry rather than an integration. Cloudflare is wired up.

Three details that are easy to get wrong:

- **The name has to resolve in the car, where there is no internet.** A public
  A record is unreachable from a Tesla joined to the Pi's access point, whose
  only resolver is the Pi. So setting the hostname also writes it into
  NetworkManager's shared dnsmasq, which answers for it locally.
- **https starts without a restart.** The listener waits for a certificate to
  appear rather than being configured with one, so issuing from the settings
  page turns it on, and a renewal three months later swaps the keys under a
  running listener.
- **The token is write-only.** It is stored on the Pi in the settings overlay,
  which is written `0600` for that reason, and the API reports only whether one
  is set.

Issue against the staging environment first. Let's Encrypt counts failures
against the live endpoint, and a mistyped token is a failure.

Three things learned getting this working against a real zone:

- **The Issue button always issues.** Left alone acme.sh declines with "Domains
  not changed, skipping", which is right for the renewal timer and wrong for a
  button: moving from staging to a real certificate does not change the name,
  only the authority signing for it. Let's Encrypt allows a handful of
  duplicates per name per week, so deliberate presses are affordable.
- **Renewal must not restart the bridge.** acme.sh runs its reload command
  during installation, so a reload command that restarts the service kills the
  process waiting on acme.sh - and months later would drop a phone session to
  install a certificate the listener can swap without interrupting anything.
  It calls `/api/certificate/reload` on the loopback instead.
- **The dnsmasq entry needs the access point to restart.** NetworkManager reads
  that directory when it spawns dnsmasq, so a freshly set hostname resolves
  only after the access point next comes up. Until then the Pi forwards the
  query upstream and answers with whatever the public record says.

Renewal is a daily systemd timer running `acme.sh --cron`, which no-ops until
thirty days before expiry. It is `Persistent=true` on purpose: a head unit
spends most of its life powered off or with no uplink, so a missed run is
caught up the next time the Pi has one rather than waiting for tomorrow.

## Not implemented

- **Wireless Android Auto end to end.** Everything the bridge sends is in
  place and a phone pairs, but the phone will not open the Android Auto channel
  until the head unit also holds an HFP connection, which neither tesbridge nor
  `bluetooth-rust` can currently initiate. `pi/README.md` has the detail and the
  one install that works around it. USB is unaffected.
- **Microphone input**, so no voice commands. The channel is accepted (refusing
  it fails the whole session) but never fed; the frontend has no capture path.
- **Keycodes**, so no steering wheel or hardware buttons. Touch is the whole
  input surface.
- **Rear display**, **navigation status** and the sensors beyond location and
  driving status.
- **The Tesla browser specifically.** The frontend's WebCodecs renderer needs a
  recent Chromium; older Tesla firmware may need the Broadway wasm renderer
  instead (`renderer: 2`), which decodes the same Annex-B stream in software but
  will struggle above 480p.

## Licensing

tesbridge is GPL-3.0-or-later, inherited from the frontend it vendors in `web/`
(see `web/PATCHES.md` for the handful of local changes). `android-auto` is
LGPL-3.0-or-later and is used as a library.
