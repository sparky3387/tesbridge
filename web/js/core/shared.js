(function (global) {
  "use strict";

  const TAHtml = (global.TAHtml = global.TAHtml || {});

  TAHtml.constants = {
    // tesbridge: a fallback only. The real version comes from the bridge, via
    // `app_version` in /api/deviceInfo, so it cannot drift from the binary.
    APP_VERSION: "0.0.0",
    DISPLAY_PREF_KEYS: [
      "DisplayRepository_isPrimaryDisplaySharedPreferencesKey",
      "flutter.DisplayRepository_isPrimaryDisplaySharedPreferencesKey",
    ],
    DEFAULT_NON_RESPONSIVE_SIZE: { width: 1088, height: 832 },
    RESIZE_COOLDOWN_MS: 1000,
    TOUCH_SLOT_COUNT: 10,
    DISPLAY_RENDERERS: [
      { value: 0, label: "Motion JPEG" },
      { value: 1, label: "h264 (WebCodecs)" },
      { value: 2, label: "h264 (legacy)" },
    ],
    // tesbridge: Android Auto negotiates one of its own resolutions, so the
    // Tesla Android presets (832p/640p/544p) are replaced with the three the
    // protocol actually carries. The server maps these same values back.
    DISPLAY_RESOLUTION_PRESETS: [
      { value: 0, label: "480p" },
      { value: 1, label: "720p" },
      { value: 2, label: "1080p" },
    ],
    // tesbridge: density is chosen by hand rather than derived from the
    // resolution, because it is what scales Android Auto's text and controls.
    DISPLAY_DENSITY_PRESETS: [
      { value: 120, label: "120 dpi (smallest)" },
      { value: 140, label: "140 dpi" },
      { value: 160, label: "160 dpi" },
      { value: 180, label: "180 dpi" },
      { value: 200, label: "200 dpi" },
      { value: 240, label: "240 dpi (largest)" },
    ],
    // tesbridge: Android Auto's DriverPosition enum, which it uses to pick
    // between its left and right hand drive layouts.
    HEAD_UNIT_DRIVER_POSITIONS: [
      { value: "left", label: "Left" },
      { value: "right", label: "Right" },
      { value: "centre", label: "Centre" },
    ],
    // tesbridge: Android Auto's UiTheme enum.
    HEAD_UNIT_THEMES: [
      { value: "auto", label: "Automatic" },
      { value: "light", label: "Light" },
      { value: "dark", label: "Dark" },
    ],
    // tesbridge: where the night sensor's answer comes from, which is what
    // the automatic theme and every navigation app's night palette follow.
    HEAD_UNIT_NIGHT_SOURCES: [
      { value: "dusk", label: "Dusk where you are" },
      { value: "clock", label: "Fixed hours" },
    ],
    // tesbridge: the status bar elements a head unit can claim it draws for
    // itself, so Android Auto leaves them out of its own.
    HEAD_UNIT_UI_ELEMENTS: [
      { value: "clock", icon: "schedule", title: "Clock" },
      { value: "battery", icon: "battery_full", title: "Battery level" },
      { value: "signal", icon: "signal_cellular_alt", title: "Phone signal" },
    ],
    DISPLAY_QUALITY_PRESETS: [
      { value: 40, label: "40" },
      { value: 50, label: "50" },
      { value: 60, label: "60" },
      { value: 70, label: "70" },
      { value: 80, label: "80" },
      { value: 90, label: "90" },
    ],
    // tesbridge: Android Auto's VideoFPS enum is 30 or 60, nothing between.
    DISPLAY_REFRESH_RATE_PRESETS: [
      { value: 30, label: "30 Hz" },
      { value: 60, label: "60 Hz" },
    ],
    SOFT_AP_BANDS: [
      { key: "band2_4GHz", name: "2.4 GHz", band: 1, channel: 6, channelWidth: 2 },
      { key: "band5GHz36", name: "5 GHZ - Channel 36", band: 2, channel: 36, channelWidth: 3 },
      { key: "band5GHz44", name: "5 GHZ - Channel 44", band: 2, channel: 44, channelWidth: 3 },
      { key: "band5GHz149", name: "5 GHZ - Channel 149", band: 2, channel: 149, channelWidth: 3 },
      { key: "band5GHz157", name: "5 GHZ - Channel 157", band: 2, channel: 157, channelWidth: 3 },
    ],
  };

  TAHtml.log = function log(message) {
    // Uncomment for debugging:
    // console.log("[tesla-android-web]", message);
  };

  // tesbridge: talk to whatever origin served this page instead of the Tesla
  // Android production endpoints, so the bridge can be reached by IP, by
  // hostname, or through a tunnel without rebuilding anything.
  TAHtml.createFlavor = function createFlavor() {
    const location = global.location;
    const socketBase =
      (location.protocol === "https:" ? "wss://" : "ws://") + location.host;

    return {
      domain: location.host,
      apiBaseUrl: location.origin + "/api",
      audioWebSocket: socketBase + "/sockets/audio",
      displayWebSocket: socketBase + "/sockets/display",
      gpsWebSocket: socketBase + "/sockets/gps",
      touchscreenWebSocket: socketBase + "/sockets/touchscreen",
    };
  };

  TAHtml.utils = {
    toInt,
    clamp,
    alignUp,
    delay,
    compareVersions,
    parseBoolean,
    getViewportSize,
    normalizeSize,
    sameSize,
    createElement,
    mapSoftApBandFromConfig,
    densityForResolutionPreset,
    rendererName,
    resolutionPresetName,
    qualityPresetName,
    refreshRateName,
    mapDeviceModelName,
  };

  function toInt(value, fallback) {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) {
      return Math.trunc(parsed);
    }
    return fallback;
  }

  function clamp(value, min, max) {
    return Math.max(min, Math.min(max, value));
  }

  function alignUp(value, alignment) {
    return Math.ceil(value / alignment) * alignment;
  }

  function delay(ms) {
    return new Promise((resolve) => {
      global.setTimeout(resolve, ms);
    });
  }

  function compareVersions(currentVersion, latestVersion) {
    const currentParts = String(currentVersion || "")
      .split(".")
      .map((part) => toInt(part, 0));
    const latestParts = String(latestVersion || "")
      .split(".")
      .map((part) => toInt(part, 0));

    const maxLength = Math.max(currentParts.length, latestParts.length);
    for (let index = 0; index < maxLength; index += 1) {
      const currentValue = index < currentParts.length ? currentParts[index] : 0;
      const latestValue = index < latestParts.length ? latestParts[index] : 0;
      if (latestValue > currentValue) {
        return 1;
      }
      if (latestValue < currentValue) {
        return -1;
      }
    }
    return 0;
  }

  function parseBoolean(value) {
    if (value === true || value === "true" || value === "1" || value === 1) {
      return true;
    }
    if (value === false || value === "false" || value === "0" || value === 0) {
      return false;
    }
    return null;
  }

  function getViewportSize() {
    if (global.visualViewport) {
      return {
        width: Math.max(1, Math.round(global.visualViewport.width)),
        height: Math.max(1, Math.round(global.visualViewport.height)),
      };
    }

    return {
      width: Math.max(1, Math.round(global.innerWidth)),
      height: Math.max(1, Math.round(global.innerHeight)),
    };
  }

  function normalizeSize(size, options) {
    const fallback = options && options.fallback ? options.fallback : { width: 1, height: 1 };

    const width = toInt(size && size.width, fallback.width);
    const height = toInt(size && size.height, fallback.height);

    return {
      width: Math.max(1, width),
      height: Math.max(1, height),
    };
  }

  function sameSize(left, right) {
    if (!left || !right) {
      return false;
    }
    return left.width === right.width && left.height === right.height;
  }

  function createElement(tag, className, textContent) {
    const element = document.createElement(tag);
    if (className) {
      element.className = className;
    }
    if (textContent !== undefined && textContent !== null) {
      element.textContent = textContent;
    }
    return element;
  }

  function mapSoftApBandFromConfig(config) {
    const band = toInt(config && config["persist.tesla-android.softap.band_type"], 1);
    const channel = toInt(config && config["persist.tesla-android.softap.channel"], 6);

    if (band === 1) {
      return TAHtml.constants.SOFT_AP_BANDS[0];
    }

    for (let index = 0; index < TAHtml.constants.SOFT_AP_BANDS.length; index += 1) {
      const item = TAHtml.constants.SOFT_AP_BANDS[index];
      if (item.channel === channel) {
        return item;
      }
    }
    return TAHtml.constants.SOFT_AP_BANDS[1];
  }

  function densityForResolutionPreset(preset, isH264) {
    const normalizedPreset = toInt(preset, 0);
    if (isH264) {
      switch (normalizedPreset) {
        case 0:
          return 200;
        case 1:
          return 175;
        default:
          return 175;
      }
    }
    switch (normalizedPreset) {
      case 0:
        return 200;
      case 1:
        return 175;
      case 2:
        return 155;
      case 3:
        return 130;
      case 4:
        return 115;
      default:
        return 200;
    }
  }

  function rendererName(renderer) {
    return _lookupLabel(TAHtml.constants.DISPLAY_RENDERERS, renderer, "Motion JPEG");
  }

  function resolutionPresetName(preset) {
    return _lookupLabel(TAHtml.constants.DISPLAY_RESOLUTION_PRESETS, preset, "720p");
  }

  function qualityPresetName(value) {
    return _lookupLabel(TAHtml.constants.DISPLAY_QUALITY_PRESETS, value, "90");
  }

  function refreshRateName(value) {
    return _lookupLabel(TAHtml.constants.DISPLAY_REFRESH_RATE_PRESETS, value, "30 Hz");
  }

  function mapDeviceModelName(rawModel) {
    // tesbridge: the bridge targets the Pi 5.
    if (rawModel === "rpi5") {
      return "Raspberry Pi 5";
    }
    if (rawModel === "rpi4") {
      return "Raspberry Pi 4";
    }
    if (rawModel === "cm4") {
      return "Compute Module 4";
    }
    return "UNOFFICIAL " + String(rawModel || "undefined");
  }

  function _lookupLabel(options, value, fallback) {
    const target = toInt(value, toInt(options[0].value, 0));
    for (let index = 0; index < options.length; index += 1) {
      if (toInt(options[index].value, 0) === target) {
        return options[index].label;
      }
    }
    return fallback;
  }
})(window);
