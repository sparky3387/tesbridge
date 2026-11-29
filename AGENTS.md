# Working on tesbridge

Notes for anyone - person or agent - picking this up. `README.md` says what the
bridge is and why; this says how to build it, how to prove a change on real
hardware, and what is still open.

## The shape of it

- `src/` is the bridge: `bridge.rs` implements the `android-auto` traits,
  `http.rs` serves the frontend and its REST API, `sockets.rs` the WebSockets,
  `state.rs` the shared state both halves touch.
- `web/` is a vendored copy of
  [tesla-android/frontend](https://github.com/tesla-android/frontend). It stays
  vendored. Every local change is listed in `web/PATCHES.md` and marked in the
  source with a `tesbridge:` comment, so the diff stays mergeable.
- The protocol itself lives in the forked
  [android-auto](https://github.com/sparky3387/android-auto) crate, pinned by
  revision in `Cargo.toml`. Changes there go on their own branch off upstream
  master so each can be offered as a separate pull request.

## Building

```sh
docker build --target artifact --output type=local,dest=dist .   # Pi binary + web
nix develop && cargo run -- --config tesbridge.toml              # on this machine
nix develop && cargo test                                        # unit tests

# a card image, from that binary - privileged because it owns a loop device
docker run --rm --privileged -v /dev:/dev -v "$PWD:/src" -w /src \
    -e SSH_KEY="$(cat ~/.ssh/id_ed25519.pub)" -e PSK=... \
    debian:trixie-slim sh pi/make-image.sh
```

The image builder has to run in a container of the same Debian release as the
base image, because it stages that release's packages for the Pi to install
offline; it says so and leaves them out rather than mixing releases. There is
no arm64 emulation involved, so the container is whatever this machine is.

The Docker build is the portable one and needs nothing installed but Docker. It
produces a binary with the ordinary `/lib/ld-linux-aarch64.so.1` interpreter;
the Nix cross shell produces one pointing at a store path, which has to be
patched with `patchelf --set-interpreter /lib/ld-linux-aarch64.so.1
--remove-rpath` before it will run on Raspberry Pi OS.

## Proving a change on the car

Android Auto cannot be emulated, so anything about layout, theme or sensors has
to be seen. The frontend is one viewer; a frame can also be pulled straight off
the display socket, which is quicker and scriptable:

```sh
# on the Pi: the first message a late joiner gets is a whole group of pictures
python3 - <<'EOF'
import wsclient
s, pending = wsclient.connect("127.0.0.1", 8080, "/sockets/display")
op, frame, pending = wsclient.recv_frame(s, pending)
open("grab.h264", "wb").write(frame)
EOF
ffmpeg -i grab.h264 -frames:v 1 -update 1 grab.png
```

Settings that the protocol reads once per session (driver position, theme,
resolution, density) restart the session when changed; the phone comes back in
a couple of seconds. The night sensor and GPS are read continuously and apply
without a reconnect.

## Conventions

- Commits are authored `sparky3387 <sparky3387@users.noreply.github.com>`, and
  carry a subject and body only - no trailers.
- Comments explain why, not what, and are written in prose. Match the density
  of the file you are in.
- Nothing device-specific in the documentation: no phone models, no real MAC
  addresses, no personal locations. Secrets - the access point passphrase, the
  DNS API token - live on the Pi in `/var/lib/tesbridge/tesbridge-state.json`
  and never in the repository.

## Open work

### Internet, time and certificates

- **A window on a known network, at boot and when idle.** Certificate renewal
  is already a catch-up job - `tesbridge-cert-renew.timer` is `Persistent` and
  the service waits for `network-online.target` - and `systemd-timesyncd` works
  the same way. Neither has ever had a route. One radio means access point and
  client cannot run on different channels at once, but they can take turns:
  scan for a configured network at startup, join it if it is there, let time
  and renewal have their moment, then bring the access point back and let
  Android Auto start. At home the car is parked and the delay costs nothing;
  away from home the scan finds nothing and startup carries on.
  - Do the same when idle, not only at boot. A car awake on a charger at home
    is the longest window there is, and it is also when the bridge's
    internet-less access point is the thing keeping the car off your home
    network. `wifi_client.when_idle`.
  - Config `[wifi_client]` with `enabled`, `ssid`, `psk` and the policy;
    credentials editable on the existing Network settings page.
  - Trigger renewal and the time sync explicitly rather than hoping the timer
    fires inside the window.
- **The clock now comes from the car** when NTP has not spoken: every location
  update carries the moment the fix was taken by the browser's clock, and the
  bridge sets the system clock from it once the disagreement passes a minute.
  An RTC battery on the Pi 5's connector would still be better - it is right
  from boot rather than from the first fix, and works with GPS switched off -
  and trickle charging is off by default, so it has to be enabled or the cell
  flattens.

### Setup and first run

- **A separate setup application.** Everything a fresh install needs answering
  - the certificate hostname and DNS token, the access point passphrase, the
  time zone, which car this is - is asked for through the frontend today, which
  means the frontend has to be reachable before any of it is configured. A
  small companion app that asks these up front would let the bridge start
  already configured, and would remove the only reason plain http is served at
  all. An Android app could also lend the Pi the phone's data connection, by
  binding sockets to cellular and proxying, which would cover renewal without
  any network to go and find - at the cost of a second toolchain to maintain.
- **One name per certificate is enough.** `acme.rs` passes a single `-d` and
  that is the intended shape; this is settled, not a gap.
- **No http to https redirect.** Expected to disappear with the setup app: if
  nothing needs http, nothing needs redirecting.

### Power and the card

- `pi/setup-overlay.sh` moves `/etc/tesbridge` and `/var/lib/tesbridge` onto a
  filesystem of their own and then turns the root filesystem into an overlay,
  so the power going away with the car cannot corrupt the card. It refuses to
  enable the overlay while those two are still on the root, because the
  failure mode - settings and certificates silently discarded at every boot -
  looks exactly like everything working. The bridge logs an error at startup
  if it ever finds itself in that state anyway.
- A fresh card comes out of `pi/make-image.sh` already partitioned, with the
  overlay packages aboard so the first boot can enable it offline.
  `pi/prepare-card.sh` converts an existing card instead, out of the Pi,
  because a root filesystem that has expanded to fill the card can only be
  shrunk while it is unmounted.
- A **supercapacitor hold-up board** would allow a deliberate shutdown, which
  the overlay makes unnecessary rather than impossible. A lithium power bank
  is the wrong shape for a car: it cannot signal the power loss, it keeps
  power present so nothing ever power-cycles the Pi back on, and it spends
  summer in a hot cabin.

### The access point

- 5 GHz only, which is right - a phone refuses wireless projection on a
  2.4 GHz-only head unit. `pi/setup-ap.sh` pins channel 149, and disables
  `pmf` so the profile is plain WPA2 rather than a WPA2/WPA3 transition access
  point that a car will not list. Channel and band are both regional: a Tesla
  lists only the 5 GHz channels in its own manual's table, so a network on any
  other one is absent rather than weak.
- **Pick the quietest channel instead of pinning one.** A consumer 802.11ac
  access point scans at boot and chooses; hostapd calls this ACS and the
  Broadcom driver on the Pi does not support it, so the choice has to be made
  one level up - scan with `iw dev wlan0 scan`, count what is on each non-DFS
  channel, and write the quietest into the NetworkManager profile. DFS channels
  (52-144) are out: the driver will not do radar detection in AP mode. That
  leaves 36-48 and 149-165, the latter subject to the regulatory domain.
- **Joining a network as well as serving one.** The radio cannot be an access
  point and a station on different channels, so the access point would have to
  follow the network it joins - see `pi/README.md`. This is what would give the
  car internet through the Pi, since the NAT for access point clients is
  already in place.

### Phone calls and the microphone

- **Call audio does not reach the car.** It travels over Bluetooth HFP, not
  over any Android Auto channel, and ends at sound devices the Pi does not
  have. The speaker half is routing the HFP stream PipeWire already receives
  into the same WebSocket the media audio uses.
- **There is no microphone at all**, so calls are one-ended and the voice
  assistant has nothing to hear. The car has a microphone and the frontend now
  has real HTTPS, so `getUserMedia` is available; the capture would feed
  PipeWire's HFP source for calls and the crate's AV input channel for the
  assistant. The channel handler already exists in `src/avinput.rs`.

### Protocol

- **Margins are never sent.** `UiConfiguration.margins` is hardcoded to zero;
  content insets are configurable and work exactly as documented. Expose
  margins the same way if a display ever needs them.
- **Battery and signal cannot be hidden.** The status bar element list is sent
  and parsed, and the clock does disappear, but `BATTERY_LEVEL` and
  `PHONE_SIGNAL` have no visible effect on Android Auto 18.1.
- **Three services are declared that a factory head unit also declares and we
  do not**: phone status, navigation and wifi.

### Upstreaming

- **android-auto**: eleven branches are pushed to the fork and none has been
  offered upstream yet. The ones proven against a car are `fix-audio-ack`,
  `fix-driver-position`, `feat-gal-version`, `feat-headunit-info`,
  `feat-ui-config` and `feat-blended-ui` - the last two are a stack, in that
  order.
- **tesla-android/frontend**: several of the patches in `web/PATCHES.md` are
  not specific to this bridge and would be worth offering back.
  - `display-controller.js`: a non-responsive display computed its own size and
    used it as the touch coordinate space, putting every tap about a quarter of
    the screen to the left of where it was pressed.
  - `h264WebCodecsWorker.js`: falling back to software decoding when the
    hardware decoder errors, re-feeding the cached keyframe so the picture
    returns at once rather than at the next key frame.
  - `h264WebCodecs.js`: logging worker errors instead of discarding them, which
    is what made a failed decoder look like a plain black screen.
  - `display-renderer-manager.js`: falling back to the wasm decoder when
    WebCodecs is absent rather than failing.
