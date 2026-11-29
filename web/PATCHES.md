# Local changes to the vendored frontend

`web/` is a copy of [tesla-android/frontend](https://github.com/tesla-android/frontend)
(GPL-3.0). Keeping the diff small and listed here keeps future merges cheap.

## `js/core/shared.js`

- `createFlavor()` returns same-origin URLs derived from `window.location`
  instead of the hardcoded `device.teslaandroid.com` production endpoints, so
  the bridge works over an IP, a hostname or a tunnel without a rebuild.
- `mapDeviceModelName()` recognises `rpi5`.

## `js/display/display-controller.js`

- A non-responsive display (`isResponsive: 0`) now adopts the size the bridge
  reports instead of computing one and asking for it. Android Auto fixes the
  resolution for the whole session, so the request was ignored anyway - but the
  computed size also became the touch coordinate space via
  `getTouchscreenSize()`, putting every tap about 25% to the left of where it
  was pressed, and the request triggered a display socket restart each time.

## `js/display/renderers/h264-webcodecs/`

- `h264WebCodecsWorker.js` falls back to `hardwareAcceleration:
  "prefer-software"` when the decoder errors, re-feeding the cached keyframe so
  the picture returns immediately. Firefox on Mesa/radeonsi advertises H.264 and
  then fails every chunk with `EncodingError`; software decode handles the same
  stream. Without the cached keyframe the fallback would wait for the phone's
  next IDR, which is up to 40 seconds away.

  The root cause is fixed server side now - the bridge marks the phone's
  Baseline SPS as Constrained Baseline, which is what the hardware path needs
  (see `src/annexb.rs`) - so this is a safety net for any other decoder that
  errors mid-stream rather than the primary fix.
- `h264WebCodecs.js` logs worker `error` and `notice` messages instead of
  discarding every message, which is what made the above look like a plain black
  screen with no diagnostics.

## `js/core/shared.js`

- `DISPLAY_RESOLUTION_PRESETS` is replaced with Android Auto's three resolutions
  (480p, 720p, 1080p) instead of Tesla Android's virtual display sizes, which
  the protocol cannot ask a phone for. The server maps the same values back.
- `DISPLAY_REFRESH_RATE_PRESETS` drops 45 Hz: the protocol's `VideoFPS` enum is
  30 or 60.
- `DISPLAY_DENSITY_PRESETS` is new, because density is worth choosing by hand -
  it is what scales Android Auto's text and controls.
- `HEAD_UNIT_DRIVER_POSITIONS`, `HEAD_UNIT_THEMES` and `HEAD_UNIT_UI_ELEMENTS`
  are new, mirroring the protocol's `DriverPosition`, `UiTheme` and `UiElement`
  enums for the Head Unit section below.

## `js/settings/settings-controller.js`

- A "Display density" tile, and the resolution and renderer tiles no longer
  overwrite `density` from `densityForResolutionPreset`, so the chosen value
  survives.
- A "Head Unit" section, which Tesla Android had no equivalent of: driver
  position, theme, and a switch per status bar element the surrounding page
  draws for itself. It posts to `/api/headUnit` and reads the
  `tesbridge.head_unit.*` properties from `/api/configuration`. Driver position
  appears to be ignored by current Android Auto - see the settings section of
  the top level README - and its description says so.
- The banner shown after a display change says the phone will reconnect, which
  is what the bridge actually does, rather than asking for a device restart.

## `js/core/api-client.js`

- `setHeadUnit` for the endpoint above.
- `fetchLatestRelease` points at this project's GitHub releases rather than
  `tesla-android/android-raspberry-pi`, which would otherwise offer an update
  whenever upstream cut a release.

## `js/home/home-controller.js`

- The update check asks the bridge what version it is running (`app_version`
  from `/api/deviceInfo`) instead of trusting `APP_VERSION` baked into the page,
  which would drift from the binary. The constant is now only a fallback.
- The update button opens the release it found, because `/api/openUpdater`
  belongs to a full Tesla Android install and the bridge has no on-device
  updater.

## `css/app.css`

- The settings page is given a height to scroll inside. `.settings-layout` now
  names its rows, so the grid is as tall as the panel rather than as tall as the
  longest settings section, and `#settings-content` is the one box that
  scrolls. Before this the whole panel scrolled as a single piece - the menu
  slid away with the content on a wide screen, and on a narrow one the menu was
  squeezed to a 21 pixel sliver with its buttons clipped inside it, which looks
  for all the world like the two halves of the page sitting on top of each
  other. Generic: nothing here is specific to this bridge.

## `index.html`

- The bottom navigation says "Android Auto" rather than "Android OS": the home
  page shows the phone's Android Auto projection, not an Android install.

## Nothing else

In particular these are deliberately untouched:

- `js/audio/*` - the bridge produces FLAC in fragmented MP4, which is exactly
  what the existing MediaSource pipeline expects.
- `js/display/*` beyond the files above - the bridge reports `renderer: 1`,
  selecting the existing h264 WebCodecs renderer, and sends Annex-B h264 that it
  already parses.
- `js/touchscreen/*` - the bridge speaks the existing evdev-style wire format.
- `js/gps/*` - the bridge consumes the existing location JSON.

Settings pages that control a full Tesla Android install (soft AP, offline
mode, firmware downloads) still render, but the bridge accepts and ignores
those writes.
