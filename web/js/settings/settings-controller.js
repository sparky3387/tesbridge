(function (global) {
  "use strict";

  const TAHtml = global.TAHtml;
  const utils = TAHtml.utils;
  const constants = TAHtml.constants;

  class SettingsController {
    constructor(options) {
      this.apiClient = options.apiClient;
      this.displayController = options.displayController;
      this.gpsController = options.gpsController;
      this.audioController = options.audioController;
      this.flavor = options.flavor;
      this.onSystemConfigurationChanged = options.onSystemConfigurationChanged;

      this.sidebar = options.sidebar;
      this.content = options.content;
      this.banner = options.banner;
      this.bannerText = options.bannerText;
      this.bannerAction = options.bannerAction;

      this.sections = [
        { id: "display", title: "Display", icon: "monitor" },
        { id: "rearDisplay", title: "Rear Display", icon: "tv" },
        { id: "network", title: "Network", icon: "wifi" },
        { id: "audio", title: "Audio", icon: "speaker" },
        { id: "gps", title: "GPS", icon: "gps_fixed" },
        // tesbridge: Android Auto's own behaviour, which Tesla Android had no
        // equivalent of.
        { id: "headUnit", title: "Head Unit", icon: "directions_car" },
        // tesbridge: https, without which the browser will not share its
        // location and the phone gets no GPS.
        { id: "certificate", title: "Certificate", icon: "lock" },
        { id: "device", title: "Device", icon: "developer_board" },
      ];

      this.activeSectionId = "display";
      this._renderToken = 0;
      this._activeDropdown = null;

      this.systemConfigCache = null;
      this.networkPendingConfig = null;
      this._bindBannerEvents();
      this._bindGlobalEvents();
    }

    async initialize() {
      this._renderSidebar();
      await this.setActiveSection(this.activeSectionId);
    }

    async setActiveSection(sectionId) {
      this.activeSectionId = sectionId;
      this._renderSidebar();
      await this._renderActiveSection();
      this._refreshNetworkBanner();
    }

    async _renderActiveSection() {
      const token = ++this._renderToken;
      this._setActiveDropdown(null);
      this.content.innerHTML = "";

      if (this.activeSectionId === "display") {
        await this._renderDisplaySection(token);
        return;
      }
      if (this.activeSectionId === "rearDisplay") {
        await this._renderRearDisplaySection(token);
        return;
      }
      if (this.activeSectionId === "network") {
        await this._renderNetworkSection(token);
        return;
      }
      if (this.activeSectionId === "audio") {
        await this._renderAudioSection(token);
        return;
      }
      if (this.activeSectionId === "gps") {
        await this._renderGpsSection(token);
        return;
      }
      if (this.activeSectionId === "headUnit") {
        await this._renderHeadUnitSection(token);
        return;
      }
      if (this.activeSectionId === "certificate") {
        await this._renderCertificateSection(token);
        return;
      }
      if (this.activeSectionId === "device") {
        await this._renderDeviceSection(token);
      }
    }

    async _renderDisplaySection(token) {
      this._appendLoadingState();

      let config;
      try {
        config = this._normalizeDisplayState(await this.apiClient.fetchDisplayState());
      } catch (_error) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "display") {
        return;
      }

      this.content.innerHTML = "";

      this._appendTile({
        icon: "texture",
        title: "Renderer",
        trailing: this._createSelect(constants.DISPLAY_RENDERERS, config.renderer, async (value) => {
          const renderer = utils.toInt(value, config.renderer);
          // tesbridge: the bridge only ever has h264 to give, so the server
          // pins the renderer and ignores this; density is left alone too.
          await this._updateDisplayConfig((draft) => {
            draft.renderer = renderer;
            draft.isH264 = renderer !== 0 ? 1 : 0;
          });
        }),
      });
      this._appendDescription(
        "Tesla Android supports both h264 and MJPEG display compression. MJPEG has less visible compression artifacts but needs much more bandwidth.\n\nNOTE: WebCodecs may not work if your car is running Tesla Firmware older than 2025.32.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "display_settings",
        title: "Resolution",
        trailing: this._createSelect(constants.DISPLAY_RESOLUTION_PRESETS, config.resolutionPreset, async (value) => {
          const preset = utils.toInt(value, config.resolutionPreset);
          // tesbridge: density is a separate setting and is left alone here.
          await this._updateDisplayConfig((draft) => {
            draft.resolutionPreset = preset;
          });
        }),
      });
      this._appendDescription(
        "Android Auto fixes the resolution when a phone connects, so changing this reconnects the phone. Lower resolutions reduce the browser's decoding load, which helps on MCU2.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "format_size",
        title: "Display density",
        trailing: this._createSelect(constants.DISPLAY_DENSITY_PRESETS, config.density, async (value) => {
          const density = utils.toInt(value, config.density);
          await this._updateDisplayConfig((draft) => {
            draft.density = density;
          });
        }),
      });
      this._appendDescription(
        "Density is what Android Auto scales its text and controls by. Raise it for larger, easier targets while driving; lower it to fit more on screen.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "photo_size_select_actual_outlined",
        title: "Image quality",
        trailing: this._createSelect(constants.DISPLAY_QUALITY_PRESETS, config.quality, async (value) => {
          const quality = utils.toInt(value, config.quality);
          await this._updateDisplayConfig((draft) => {
            draft.quality = quality;
          });
        }),
      });
      this._appendDescription(
        "Reducing the image quality can significantly improve performance when a higher resolution is used.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "monitor",
        title: "Refresh rate",
        trailing: this._createSelect(constants.DISPLAY_REFRESH_RATE_PRESETS, config.refreshRate, async (value) => {
          const refreshRate = utils.toInt(value, config.refreshRate);
          await this._updateDisplayConfig((draft) => {
            draft.refreshRate = refreshRate;
          });
        }),
      });
      this._appendDescription(
        "By default Tesla Android is running in 30Hz. You can increase the frame rate with this setting. This feature is experimental.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "photo_size_select_large",
        title: "Dynamic aspect ratio",
        trailing: this._createSwitch(config.isResponsive === 1, async (checked) => {
          await this._updateDisplayConfig((draft) => {
            draft.isResponsive = checked ? 1 : 0;
          });
        }),
      });
      this._appendDescription(
        "Advanced setting, Tesla Android can automatically resize the virtual display when the browser window size changes. If you disable this option, the display aspect will be locked on the current value.",
      );
    }

    async _renderRearDisplaySection(token) {
      this._appendLoadingState();

      let config;
      try {
        config = this._normalizeDisplayState(await this.apiClient.fetchDisplayState());
      } catch (_error) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "rearDisplay") {
        return;
      }

      this.content.innerHTML = "";

      this._appendTile({
        icon: "monitor",
        title: "Rear Display Support",
        trailing: this._createSwitch(config.isRearDisplayEnabled === 1, async (checked) => {
          await this._updateDisplayConfig((draft) => {
            draft.isRearDisplayEnabled = checked ? 1 : 0;
          }, false);
          await this._renderActiveSection();
        }),
      });
      this._appendDescription(
        "Enable if your vehicle is equipped with a factory rear display.\n\nSupported models:\n\n- Model 3 (2023+ / \u201cHighland\u201d)\n- Model Y (2025+ / \u201cJuniper\u201d)\n- Model S/X (2021+)\n- Cybertruck",
      );

      if (config.isRearDisplayEnabled === 1) {
        const isPrimaryDisplay = this._readPrimaryDisplayPreference();

        this._appendDivider();
        this._appendTile({
          icon: "screenshot_monitor",
          title: "Primary Display",
          trailing: this._createSwitch(
            isPrimaryDisplay === null ? true : isPrimaryDisplay,
            async (checked) => {
              this._storePrimaryDisplayPreference(checked);
            },
          ),
        });
        this._appendDescription(
          "Enable this option if you are currently using Tesla Android on your main infotainment display.",
        );

        this._appendDivider();
        this._appendTile({
          icon: "aspect_ratio",
          title: "Rear Display Priority",
          trailing: this._createSwitch(config.isRearDisplayPrioritised === 1, async (checked) => {
            await this._updateDisplayConfig((draft) => {
              draft.isRearDisplayPrioritised = checked ? 1 : 0;
            }, false);
          }),
        });
        this._appendDescription(
          "Enable this option to synchronize the aspect ratio of your Tesla Android display with the secondary display.",
        );
      }
    }

    async _renderNetworkSection(token) {
      this._appendLoadingState();

      if (!this.systemConfigCache) {
        try {
          this.systemConfigCache = await this.apiClient.fetchSystemConfiguration();
        } catch (_error) {
          this._renderErrorState("Failed to fetch Wi-Fi configuration from your device.");
          return;
        }
      }

      if (!this.networkPendingConfig) {
        this.networkPendingConfig = this._networkPendingFromSystemConfig(this.systemConfigCache);
      }

      if (token !== this._renderToken || this.activeSectionId !== "network") {
        return;
      }

      this.content.innerHTML = "";

      this._appendTile({
        icon: "wifi_channel",
        title: "Frequency band and channel",
        trailing: this._createSelect(
          constants.SOFT_AP_BANDS.map((item) => ({ value: item.key, label: item.name })),
          this.networkPendingConfig.bandType.key,
          async (value) => {
            const selected = this._bandByKey(value);
            if (!selected) {
              return;
            }
            this.networkPendingConfig.bandType = selected;
            this._refreshNetworkBanner();
          },
        ),
      });

      this._appendDescription(
        "The utilization of the 5 GHz operation mode enhances the performance of the Tesla Android system while effectively resolving Bluetooth-related challenges. If your car does not see the Tesla Android network please change the channel, supported channels differ by region. This mode is anticipated to be designated as the default option in a future versions.\n\nConversely, when operating on the 2.4 GHz frequency, the allocation of resources between the hotspot and Bluetooth can lead to dropped frames, particularly when utilizing AD2P audio.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "wifi_off",
        title: "Offline mode",
        subtitle: "Persistent Wi-Fi connection",
        trailing: this._createSwitch(this.networkPendingConfig.isOfflineModeEnabled, async (checked) => {
          this.networkPendingConfig.isOfflineModeEnabled = checked;
          this._refreshNetworkBanner();
        }),
      });
      this._appendDivider();

      this._appendDescription(
        "To ensure continuous internet access, your Tesla vehicle relies on Wi-Fi networks that have an active internet connection. However, if you encounter a situation where Wi-Fi connectivity is unavailable, there is a solution called \"offline mode\" to address this limitation. In offline mode, certain features like Tesla Mobile App access and other car-side functionalities that rely on internet connectivity will be disabled. To overcome this limitation, you can establish internet access in your Tesla Android setup by using an LTE Modem or enabling tethering.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "data_thresholding_sharp",
        title: "Tesla Telemetry",
        subtitle: "Reduces data usage, uncheck to disable",
        trailing: this._createSwitch(this.networkPendingConfig.isOfflineModeTelemetryEnabled, async (checked) => {
          this.networkPendingConfig.isOfflineModeTelemetryEnabled = checked;
          this._refreshNetworkBanner();
        }),
      });
      this._appendDivider();

      this._appendTile({
        icon: "update",
        title: "Tesla Software Updates",
        subtitle: "Reduces data usage, uncheck to disable",
        trailing: this._createSwitch(this.networkPendingConfig.isOfflineModeTeslaFirmwareDownloadsEnabled, async (checked) => {
          this.networkPendingConfig.isOfflineModeTeslaFirmwareDownloadsEnabled = checked;
          this._refreshNetworkBanner();
        }),
      });
      this._appendDescription(
        "Your car will still be able to check the availability of new updates. With this option enabled they won't immediately start downloading",
      );

      this._refreshNetworkBanner();
    }

    async _renderAudioSection(token) {
      this._appendLoadingState();

      const systemConfiguration = await this._fetchSystemConfigurationSafe();
      if (!systemConfiguration) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "audio") {
        return;
      }

      const isEnabled =
        utils.toInt(systemConfiguration["persist.tesla-android.browser_audio.is_enabled"], 1) === 1;
      const volume = utils.toInt(
        systemConfiguration["persist.tesla-android.browser_audio.volume"],
        100,
      );

      this.content.innerHTML = "";

      this._appendTile({
        icon: "speaker",
        title: "Browser audio",
        subtitle: "Disable if you intend to use Bluetooth audio",
        trailing: this._createSwitch(isEnabled, async (checked) => {
          try {
            await this.apiClient.setBrowserAudioState(checked ? 1 : 0);
            await this.apiClient.setBrowserAudioVolume(100);
            await this._handleSystemConfigurationChanged();
            await this._renderActiveSection();
          } catch (_error) {
            this._renderErrorState("Service error");
          }
        }),
      });
      this._appendDivider();

      const sliderWrap = utils.createElement("div", "settings-volume-wrap", null);
      const sliderValue = utils.createElement("span", "settings-volume-value", String(volume) + " %");
      const slider = utils.createElement("input", "settings-volume-slider", null);
      slider.type = "range";
      slider.min = "0";
      slider.max = "150";
      slider.step = "10";
      slider.value = String(volume);
      slider.addEventListener("input", () => {
        sliderValue.textContent = String(slider.value) + " %";
      });
      slider.addEventListener("change", async () => {
        try {
          await this.apiClient.setBrowserAudioState(1);
          await this.apiClient.setBrowserAudioVolume(utils.toInt(slider.value, volume));
          await this._handleSystemConfigurationChanged();
          await this._renderActiveSection();
        } catch (_error) {
          this._renderErrorState("Service error");
        }
      });
      sliderWrap.appendChild(sliderValue);
      sliderWrap.appendChild(slider);

      this._appendTile({
        icon: "volume_down",
        title: "Volume",
        trailing: sliderWrap,
        dense: false,
      });

      this._appendDescription(
        "If you plan to use browser audio continuously in conjunction with video playback, it's essential to note that it can be bandwidth-intensive. To optimize your experience, you may want to consider pairing your car with the Tesla Android device over Bluetooth, particularly if your Tesla is equipped with MCU2.",
      );
      this._appendDescription(
        "In case you encounter a situation where the browser in your Tesla fails to produce sound, a simple reboot of the vehicle should resolve the issue. Please note that this is a known issue with the browser itself.",
      );
    }

    async _renderGpsSection(token) {
      this._appendLoadingState();

      const systemConfiguration = await this._fetchSystemConfigurationSafe();
      if (!systemConfiguration) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "gps") {
        return;
      }

      const isEnabled =
        utils.toInt(systemConfiguration["persist.tesla-android.gps.is_active"], 1) === 1;

      this.content.innerHTML = "";

      this._appendTile({
        icon: "gps_fixed",
        title: "GPS",
        subtitle: "Disable if you don't use Android navigation apps",
        trailing: this._createSwitch(isEnabled, async (checked) => {
          try {
            await this.apiClient.setGpsState(checked ? 1 : 0);
            await this._handleSystemConfigurationChanged();
            this.gpsController.setEnabled(checked);
            await this._renderActiveSection();
          } catch (_error) {
            this._renderErrorState("Service error");
          }
        }),
      });

      this._appendDescription(
        "NOTE: GPS via Browser can cause crashes on Tesla Software 2024.14 or newer, the integration is disabled by default until this issue is solved by Tesla. Please be assured that your location data never leaves your car. The real-time location updates are forwarded to your phone as Android Auto's location sensor, which is what navigation apps read.",
      );
    }

    // tesbridge: settings the Android Auto service discovery carries, which
    // the phone reads once per session - changing one reconnects the phone.
    async _renderHeadUnitSection(token) {
      this._appendLoadingState();

      const systemConfiguration = await this._fetchSystemConfigurationSafe();
      if (!systemConfiguration) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "headUnit") {
        return;
      }

      const driverPosition = systemConfiguration["tesbridge.head_unit.driver_position"] || "left";
      const theme = systemConfiguration["tesbridge.head_unit.theme"] || "auto";
      const nightSource = systemConfiguration["tesbridge.head_unit.night_source"] || "dusk";
      const nightStart = systemConfiguration["tesbridge.head_unit.night_start"] || "18:00";
      const nightEnd = systemConfiguration["tesbridge.head_unit.night_end"] || "06:00";
      const uiElements = String(systemConfiguration["tesbridge.head_unit.ui_elements"] || "")
        .split(",")
        .map((name) => name.trim())
        .filter((name) => name.length > 0);

      const apply = async (payload) => {
        try {
          await this.apiClient.setHeadUnit(payload);
          await this._handleSystemConfigurationChanged();
          await this._renderActiveSection();
        } catch (_error) {
          this._renderErrorState("Service error");
        }
      };

      this.content.innerHTML = "";

      this._appendTile({
        icon: "airline_seat_recline_normal",
        title: "Driver position",
        subtitle: "Which side of the car the driver sits on",
        trailing: this._createSelect(constants.HEAD_UNIT_DRIVER_POSITIONS, driverPosition, async (value) => {
          await apply({ driverPosition: value });
        }),
      });
      this._appendDescription(
        "Android Auto has a left and a right hand drive layout and picks between them with this: the app rail, the status bar and the media card all sit on the driver's side. It only honours what the head unit says because the bridge also describes the window it draws into - without that the phone quietly rewrites the position to right hand drive.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "contrast",
        title: "Theme",
        subtitle: "Light or dark, or let Android Auto decide",
        trailing: this._createSelect(constants.HEAD_UNIT_THEMES, theme, async (value) => {
          await apply({ theme: value });
        }),
      });
      this._appendDescription(
        "Light and dark ask for one explicitly. Under Automatic the phone follows the night sensor below, which is the wire a real car runs from its headlight circuit.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "bedtime",
        title: "Night",
        subtitle: "When to tell the phone it is dark",
        trailing: this._createSelect(constants.HEAD_UNIT_NIGHT_SOURCES, nightSource, async (value) => {
          await apply({ nightSource: value });
        }),
      });

      if (nightSource === "clock") {
        this._appendTile({
          icon: "bedtime",
          title: "Night starts",
          trailing: this._createTextField(nightStart, "18:00", async (value) => {
            await apply({ nightStart: value });
          }),
        });
        this._appendTile({
          icon: "wb_twilight",
          title: "Night ends",
          trailing: this._createTextField(nightEnd, "06:00", async (value) => {
            await apply({ nightEnd: value });
          }),
        });
      }

      this._appendDescription(
        nightSource === "clock"
          ? "Fixed hours, as HH:MM on the Pi's own clock. Use this if the browser has no position to give; a night that runs past midnight is the ordinary case and is read as such."
          : "Dusk and dawn worked out for wherever the car is, at civil twilight - the sun six degrees down, which is when street lights come on. It needs the browser's position, so with GPS switched off the fixed hours are used instead.",
      );
      this._appendDivider();

      for (let index = 0; index < constants.HEAD_UNIT_UI_ELEMENTS.length; index += 1) {
        const element = constants.HEAD_UNIT_UI_ELEMENTS[index];
        this._appendTile({
          icon: element.icon,
          title: "Hide " + element.title.toLowerCase(),
          subtitle: "Leave it to the surrounding page",
          trailing: this._createSwitch(uiElements.indexOf(element.value) !== -1, async (checked) => {
            const next = uiElements.filter((name) => name !== element.value);
            if (checked) {
              next.push(element.value);
            }
            await apply({ uiElements: next.join(",") });
          }),
        });
      }
      this._appendDescription(
        "Each of these tells Android Auto the head unit already draws that part of the status bar, so it should leave its own out. This replaces the old hide-clock flag, which sat at a field current Android Auto no longer reads.",
      );
    }

    async _renderCertificateSection(token) {
      this._appendLoadingState();

      let state;
      try {
        state = await this.apiClient.getCertificate();
      } catch (_error) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "certificate") {
        return;
      }

      const save = async (payload) => {
        try {
          await this.apiClient.setCertificate(payload);
          await this._renderActiveSection();
        } catch (_error) {
          this._renderErrorState("Service error");
        }
      };

      this.content.innerHTML = "";

      this._appendTile({
        icon: state.serving ? "lock" : "lock_open",
        title: state.serving ? "Serving over https" : "Serving over http",
        subtitle: state.serving
          ? "The browser will share its location"
          : "The browser will refuse to share its location",
        trailing: this._createTrailingText(
          state.issuedAt ? new Date(state.issuedAt * 1000).toLocaleDateString() : "none",
        ),
      });
      this._appendDescription(
        "Browsers only hand over geolocation in a secure context, and that location is the only GPS the phone gets - so without a certificate navigation on the phone has nothing to go on, and nothing reports an error. The certificate has to be one the car already trusts, which means a real one for a real name rather than something self signed.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "dns",
        title: "Hostname",
        subtitle: "The name the car asks for, and the name on the certificate",
        trailing: this._createTextField(state.hostname, "tesbridge.example.com", async (value) => {
          await save({ hostname: value });
        }),
      });
      this._appendDescription(
        "Point an A record for this name at the access point's address. The Pi answers for it on its own network too, because in the car there is no internet and so no public DNS to ask.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "mail",
        title: "Contact address",
        subtitle: "Where Let's Encrypt sends expiry warnings",
        trailing: this._createTextField(state.email, "you@example.com", async (value) => {
          await save({ email: value });
        }),
      });
      this._appendDivider();

      this._appendTile({
        icon: "key",
        title: "DNS API token",
        subtitle: state.hasToken ? "Set - type to replace" : "Needed to answer the DNS challenge",
        trailing: this._createTextField("", state.hasToken ? "unchanged" : "token", async (value) => {
          await save({ dnsToken: value });
        }, true),
      });
      this._appendDescription(
        "Nothing here is reachable from the internet, so the certificate is proved by a DNS record rather than by serving a file. A Cloudflare token scoped to DNS edit on just this one zone is enough; it is stored on the Pi and never sent back to this page.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "science",
        title: "Use the staging environment",
        subtitle: "Certificates no browser trusts, and rate limits that forgive mistakes",
        trailing: this._createSwitch(Boolean(state.staging), async (checked) => {
          await save({ staging: checked });
        }),
      });
      this._appendDescription(
        "Worth one round before the real thing. Let's Encrypt counts failures against you on the live endpoint, and a mistyped token is a failure.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "verified",
        title: "Request a certificate",
        subtitle: state.ready ? "Takes about a minute, mostly waiting for DNS" : state.problem || "Not configured yet",
        trailing: this._createButton("Issue", !state.ready, async (setStatus) => {
          setStatus("Issuing...");
          try {
            const message = await this.apiClient.issueCertificate();
            setStatus(message || "Issued");
          } catch (error) {
            setStatus(String(error && error.message ? error.message : error));
            return;
          }
          await this._renderActiveSection();
        }),
      });
    }

    async _renderDeviceSection(token) {
      this._appendLoadingState();

      let deviceInfo;
      try {
        deviceInfo = await this.apiClient.fetchDeviceInfo();
      } catch (_error) {
        this._renderErrorState("Service error");
        return;
      }

      if (token !== this._renderToken || this.activeSectionId !== "device") {
        return;
      }

      const deviceModel = utils.mapDeviceModelName(deviceInfo.device_model);

      this.content.innerHTML = "";

      this._appendTile({
        icon: "device_thermostat",
        title: "CPU Temperature",
        trailing: this._createTrailingText(String(utils.toInt(deviceInfo.cpu_temperature, 0)) + "\u00B0C"),
      });
      this._appendDescription(
        "CPU temperature should not exceed 80\u00B0C. Make sure the device is actively cooled and proper ventilation is provided.",
      );
      this._appendDivider();

      this._appendTile({
        icon: "perm_device_info",
        title: "Model",
        trailing: this._createTrailingText(deviceModel),
        dense: false,
      });
      this._appendTile({
        icon: "developer_board_rounded",
        title: "Serial Number",
        trailing: this._createTrailingText(String(deviceInfo.serial_number || "undefined")),
        dense: false,
      });
      this._appendTile({
        icon: "broadcast_on_home_sharp",
        title: "CarPlay Module",
        trailing: this._createTrailingText(
          utils.toInt(deviceInfo.is_carplay_detected, 0) === 1 ? "Connected" : "Not connected",
        ),
        dense: false,
      });
      this._appendTile({
        icon: "cell_tower",
        title: "LTE Modem",
        trailing: this._createTrailingText(
          utils.toInt(deviceInfo.is_modem_detected, 0) === 1 ? "Detected" : "Not detected",
        ),
        dense: false,
      });
      this._appendDescription(
        "The LTE modem is considered detected when it is properly connected, and the gateway is reachable by Android. IP address 192.168.(0/8).1 is used for this check (Default for E3372 and Alcatel modems).",
      );
      this._appendTile({
        icon: "update",
        title: "Release type",
        trailing: this._createTrailingText(String(deviceInfo.release_type || "undefined").toUpperCase()),
        dense: false,
      });
      this._appendDescription(
        "No support is provided for devices that are running pre-release (beta) software. You can switch your desired release type on https://beta.teslaandroid.com",
      );
    }

    async applyNetworkConfiguration() {
      if (!this.systemConfigCache || !this.networkPendingConfig) {
        return;
      }

      try {
        await this.apiClient.setSoftApBand(this.networkPendingConfig.bandType.band);
        await this.apiClient.setSoftApChannelWidth(this.networkPendingConfig.bandType.channelWidth);
        await this.apiClient.setSoftApChannel(this.networkPendingConfig.bandType.channel);
        await this.apiClient.setSoftApState(this.networkPendingConfig.isSoftApEnabled ? 1 : 0);
        await this.apiClient.setOfflineModeState(this.networkPendingConfig.isOfflineModeEnabled ? 1 : 0);
        await this.apiClient.setOfflineModeTelemetryState(
          this.networkPendingConfig.isOfflineModeTelemetryEnabled ? 1 : 0,
        );
        await this.apiClient.setOfflineModeTeslaFirmwareDownloads(
          this.networkPendingConfig.isOfflineModeTeslaFirmwareDownloadsEnabled ? 1 : 0,
        );

        await this._handleSystemConfigurationChanged();
        this.networkPendingConfig = this._networkPendingFromSystemConfig(this.systemConfigCache);
        this._refreshNetworkBanner();
      } catch (_error) {
        this._renderErrorState("Failed to save your new Wi-Fi configuration");
      }
    }

    _bindBannerEvents() {
      this.bannerAction.addEventListener("click", async () => {
        await this.applyNetworkConfiguration();
      });
    }

    _bindGlobalEvents() {
      if (!global.document || typeof global.document.addEventListener !== "function") {
        return;
      }

      global.document.addEventListener("pointerdown", (event) => {
        this._handleDocumentPointerDown(event);
      });
      global.document.addEventListener("keydown", (event) => {
        this._handleDocumentKeyDown(event);
      });
    }

    _handleDocumentPointerDown(event) {
      if (!this._activeDropdown) {
        return;
      }
      if (this._activeDropdown.contains(event.target)) {
        return;
      }
      this._setActiveDropdown(null);
    }

    _handleDocumentKeyDown(event) {
      if (!this._activeDropdown) {
        return;
      }
      if (event.key === "Escape") {
        this._setActiveDropdown(null);
      }
    }

    _setActiveDropdown(dropdown) {
      if (this._activeDropdown && this._activeDropdown !== dropdown) {
        this._activeDropdown.classList.remove("open");
        const previousTrigger = this._activeDropdown.querySelector(".settings-dropdown-trigger");
        if (previousTrigger) {
          previousTrigger.setAttribute("aria-expanded", "false");
        }
      }

      if (!dropdown) {
        this._activeDropdown = null;
        return;
      }

      if (this._activeDropdown === dropdown) {
        return;
      }

      dropdown.classList.add("open");
      const trigger = dropdown.querySelector(".settings-dropdown-trigger");
      if (trigger) {
        trigger.setAttribute("aria-expanded", "true");
      }
      this._activeDropdown = dropdown;
    }

    _renderSidebar() {
      this.sidebar.innerHTML = "";

      for (let index = 0; index < this.sections.length; index += 1) {
        const section = this.sections[index];
        const button = utils.createElement("button", "settings-menu-item", null);
        button.type = "button";
        if (section.id === this.activeSectionId) {
          button.classList.add("active");
        }

        const icon = utils.createElement(
          "span",
          "material-symbols-rounded settings-menu-icon",
          this._iconName(section.icon),
        );
        const label = utils.createElement("span", "settings-menu-label", section.title);

        button.appendChild(icon);
        button.appendChild(label);
        button.addEventListener("click", async () => {
          await this.setActiveSection(section.id);
        });
        this.sidebar.appendChild(button);
      }
    }

    async _updateDisplayConfig(mutator, showRebootBanner) {
      const shouldShowRebootBanner = showRebootBanner !== false;

      try {
        const config = this._normalizeDisplayState(await this.apiClient.fetchDisplayState());
        const draft = { ...config };
        mutator(draft);
        await this.apiClient.postDisplayState(draft);
        if (shouldShowRebootBanner) {
          // tesbridge: the bridge drops and re-establishes the Android Auto
          // session itself, so the phone comes back after a few seconds.
          global.alert(
            "Display configuration has been updated. The phone will reconnect to apply it.",
          );
        }
        this.displayController.triggerResizeFromViewport();
      } catch (_error) {
        this._renderErrorState("Service error");
      }
    }

    _normalizeDisplayState(raw) {
      return {
        width: Math.max(1, utils.toInt(raw.width, 1024)),
        height: Math.max(1, utils.toInt(raw.height, 768)),
        density: utils.toInt(raw.density, 200),
        resolutionPreset: utils.toInt(raw.resolutionPreset, 0),
        renderer: utils.toInt(raw.renderer, 0),
        isHeadless:
          raw.isHeadless === undefined || raw.isHeadless === null
            ? 1
            : utils.toInt(raw.isHeadless, 1),
        isResponsive: utils.toInt(raw.isResponsive, 1),
        isH264: utils.toInt(raw.isH264, 0),
        refreshRate: utils.toInt(raw.refreshRate, 30),
        quality: utils.toInt(raw.quality, 90),
        isRearDisplayEnabled: utils.toInt(raw.isRearDisplayEnabled, 0),
        isRearDisplayPrioritised: utils.toInt(raw.isRearDisplayPrioritised, 0),
      };
    }

    _readPrimaryDisplayPreference() {
      for (let index = 0; index < constants.DISPLAY_PREF_KEYS.length; index += 1) {
        const key = constants.DISPLAY_PREF_KEYS[index];
        const raw = global.localStorage.getItem(key);
        if (raw === null) {
          continue;
        }

        const parsed = utils.parseBoolean(raw);
        if (parsed !== null) {
          return parsed;
        }

        try {
          const parsedJson = JSON.parse(raw);
          const parsedFromJson = utils.parseBoolean(parsedJson);
          if (parsedFromJson !== null) {
            return parsedFromJson;
          }
        } catch (_error) {
          // no-op
        }
      }

      return null;
    }

    _storePrimaryDisplayPreference(value) {
      const encoded = value ? "true" : "false";
      for (let index = 0; index < constants.DISPLAY_PREF_KEYS.length; index += 1) {
        global.localStorage.setItem(constants.DISPLAY_PREF_KEYS[index], encoded);
      }
    }

    _networkPendingFromSystemConfig(config) {
      return {
        bandType: utils.mapSoftApBandFromConfig(config),
        isSoftApEnabled:
          utils.toInt(config["persist.tesla-android.softap.is_enabled"], 1) === 1,
        isOfflineModeEnabled:
          utils.toInt(config["persist.tesla-android.offline-mode.is_enabled"], 0) === 1,
        isOfflineModeTelemetryEnabled:
          utils.toInt(config["persist.tesla-android.offline-mode.telemetry.is_enabled"], 0) === 1,
        isOfflineModeTeslaFirmwareDownloadsEnabled:
          utils.toInt(
            config["persist.tesla-android.offline-mode.tesla-firmware-downloads"],
            0,
          ) === 1,
      };
    }

    _bandByKey(key) {
      for (let index = 0; index < constants.SOFT_AP_BANDS.length; index += 1) {
        if (constants.SOFT_AP_BANDS[index].key === key) {
          return constants.SOFT_AP_BANDS[index];
        }
      }
      return null;
    }

    _isNetworkPendingChanged() {
      if (!this.systemConfigCache || !this.networkPendingConfig) {
        return false;
      }
      const original = this._networkPendingFromSystemConfig(this.systemConfigCache);
      const pending = this.networkPendingConfig;

      return (
        original.bandType.key !== pending.bandType.key ||
        original.isSoftApEnabled !== pending.isSoftApEnabled ||
        original.isOfflineModeEnabled !== pending.isOfflineModeEnabled ||
        original.isOfflineModeTelemetryEnabled !== pending.isOfflineModeTelemetryEnabled ||
        original.isOfflineModeTeslaFirmwareDownloadsEnabled !==
          pending.isOfflineModeTeslaFirmwareDownloadsEnabled
      );
    }

    _refreshNetworkBanner() {
      const visible = this.activeSectionId === "network" && this._isNetworkPendingChanged();
      this.banner.hidden = !visible;
      this.bannerText.textContent =
        "System configuration has been updated. Apply it during the next system startup?";
    }

    async _handleSystemConfigurationChanged() {
      this.systemConfigCache = await this.apiClient.fetchSystemConfiguration();
      this.networkPendingConfig = null;
      if (typeof this.onSystemConfigurationChanged === "function") {
        this.onSystemConfigurationChanged(this.systemConfigCache);
      }
    }

    async _fetchSystemConfigurationSafe() {
      try {
        this.systemConfigCache = await this.apiClient.fetchSystemConfiguration();
        return this.systemConfigCache;
      } catch (_error) {
        return null;
      }
    }

    _appendTile(options) {
      const dense = options.dense !== false;
      const tile = utils.createElement(
        "div",
        dense ? "settings-tile settings-tile-dense" : "settings-tile settings-tile-wide",
        null,
      );

      const leading = utils.createElement("div", "settings-tile-leading", null);
      const leadingIcon = utils.createElement(
        "span",
        "material-symbols-rounded settings-tile-icon",
        this._iconName(options.icon || ""),
      );
      leading.appendChild(leadingIcon);
      const content = utils.createElement("div", "settings-tile-content", null);
      const title = utils.createElement("div", "settings-tile-title", options.title || "");
      content.appendChild(title);
      if (options.subtitle) {
        content.appendChild(utils.createElement("div", "settings-tile-subtitle", options.subtitle));
      }

      const trailing = utils.createElement("div", "settings-tile-trailing", null);
      if (options.trailing) {
        trailing.appendChild(options.trailing);
      }

      tile.appendChild(leading);
      tile.appendChild(content);
      tile.appendChild(trailing);
      this.content.appendChild(tile);
    }

    _appendDescription(text) {
      const description = utils.createElement("p", "settings-description", text);
      this.content.appendChild(description);
    }

    _appendDivider() {
      this.content.appendChild(utils.createElement("hr", "settings-divider", null));
    }

    _appendLoadingState() {
      this.content.innerHTML = "";
      this.content.appendChild(utils.createElement("div", "settings-loading", "Loading..."));
    }

    _renderErrorState(message) {
      this.content.innerHTML = "";
      this.content.appendChild(utils.createElement("div", "settings-error", message));
    }

    _createSelect(options, value, onChange) {
      const selectedOption = this._findOptionByValue(options, value);

      const root = utils.createElement("div", "settings-dropdown", null);
      const trigger = utils.createElement("button", "settings-dropdown-trigger", null);
      trigger.type = "button";
      trigger.setAttribute("aria-haspopup", "listbox");
      trigger.setAttribute("aria-expanded", "false");

      const valueLabel = utils.createElement(
        "span",
        "settings-dropdown-value",
        selectedOption ? selectedOption.label : "",
      );
      const arrow = utils.createElement(
        "span",
        "material-symbols-rounded settings-dropdown-arrow",
        this._iconName("arrow_drop_down"),
      );
      trigger.appendChild(valueLabel);
      trigger.appendChild(arrow);

      const menu = utils.createElement("div", "settings-dropdown-menu", null);
      menu.setAttribute("role", "listbox");

      for (let index = 0; index < options.length; index += 1) {
        const option = options[index];
        const item = utils.createElement(
          "button",
          "settings-dropdown-option",
          String(option.label),
        );
        item.type = "button";
        item.dataset.value = String(option.value);
        if (String(option.value) === String(value)) {
          item.classList.add("active");
        }

        item.addEventListener("click", async () => {
          if (trigger.disabled) {
            return;
          }
          this._setActiveDropdown(null);
          root.classList.add("is-busy");
          trigger.disabled = true;
          try {
            await onChange(item.dataset.value || "");
            if (this.activeSectionId) {
              await this._renderActiveSection();
            }
          } finally {
            trigger.disabled = false;
            root.classList.remove("is-busy");
          }
        });

        menu.appendChild(item);
      }

      trigger.addEventListener("click", () => {
        if (this._activeDropdown === root) {
          this._setActiveDropdown(null);
          return;
        }
        this._setActiveDropdown(root);
      });

      root.appendChild(trigger);
      root.appendChild(menu);
      return root;
    }

    _createSwitch(value, onChange) {
      const label = utils.createElement("label", "settings-switch", null);
      const input = document.createElement("input");
      input.type = "checkbox";
      input.checked = Boolean(value);
      const slider = utils.createElement("span", "settings-switch-slider", null);

      input.addEventListener("change", async () => {
        input.disabled = true;
        try {
          await onChange(Boolean(input.checked));
        } finally {
          input.disabled = false;
        }
      });

      label.appendChild(input);
      label.appendChild(slider);
      return label;
    }

    _createTextField(value, placeholder, onCommit, secret) {
      const input = document.createElement("input");
      input.className = "settings-text-field";
      input.type = secret ? "password" : "text";
      input.value = value || "";
      input.placeholder = placeholder || "";
      input.autocomplete = "off";
      input.spellcheck = false;

      // Committed on blur or Enter rather than per keystroke: every commit is
      // a write to disk, and a half-typed hostname is not worth storing.
      let committed = input.value;
      const commit = async () => {
        if (input.value === committed) {
          return;
        }
        committed = input.value;
        input.disabled = true;
        try {
          await onCommit(input.value);
        } finally {
          input.disabled = false;
        }
      };

      input.addEventListener("blur", commit);
      input.addEventListener("keydown", (event) => {
        if (event.key === "Enter") {
          input.blur();
        }
      });
      return input;
    }

    _createButton(label, disabled, onClick) {
      const wrapper = utils.createElement("div", "settings-button-wrapper", null);
      const button = utils.createElement("button", "settings-button", label);
      const status = utils.createElement("span", "settings-button-status", "");
      button.disabled = Boolean(disabled);

      button.addEventListener("click", async () => {
        button.disabled = true;
        try {
          await onClick((text) => {
            status.textContent = text;
          });
        } finally {
          button.disabled = Boolean(disabled);
        }
      });

      wrapper.appendChild(status);
      wrapper.appendChild(button);
      return wrapper;
    }

    _createTrailingText(text) {
      return utils.createElement("span", "settings-trailing-text", text);
    }

    _findOptionByValue(options, value) {
      for (let index = 0; index < options.length; index += 1) {
        if (String(options[index].value) === String(value)) {
          return options[index];
        }
      }
      return options.length > 0 ? options[0] : null;
    }

    _iconName(iconName) {
      const source = String(iconName || "");
      switch (source) {
        case "monitor":
          return "desktop_windows";
        case "speaker":
          return "volume_up";
        case "developer_board":
          return "memory";
        case "display_settings":
          return "settings_overscan";
        case "photo_size_select_actual_outlined":
          return "photo_size_select_actual";
        case "photo_size_select_large":
          return "aspect_ratio";
        case "screenshot_monitor":
          return "desktop_windows";
        case "wifi_channel":
          return "wifi";
        case "data_thresholding_sharp":
          return "data_usage";
        case "device_thermostat":
          return "thermostat";
        case "developer_board_rounded":
          return "developer_board";
        case "broadcast_on_home_sharp":
          return "phonelink";
        case "cell_tower":
          return "network_cell";
        default:
          return source;
      }
    }
  }

  TAHtml.SettingsController = SettingsController;
})(window);
