# LIVI Bench

Based on LIVI by Lasse Heitgres (https://github.com/f-io/LIVI)

This 31 December 2026 development build adds an optional preview to the Linux desktop UI and a first-frame marker to the direct display compositor. The released 11.1.0 AppImage is unchanged.

## Trying the preview

Set `LIVI_BENCH=1` in the environment of the modified Linux UI or its launching service. Start LIVI normally with the phone disconnected. On the dashboard, tap to wake the sidebar if needed. **Hold the sidebar clock for 0.8 seconds.** A short tap or a drag leaves the page alone. Use the close button, Escape or the mapped Back key to return. The panel and test banner dismiss when a phone session connects, a camera or interaction opens, touch calibration starts or local video takes over. No extra launch screen is shown.

| Tab      | What to try                                                                                                                                                                                                                                                                                                                             |
| -------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Drive    | Start in the configured speed unit. Pause a synthetic drive, change units, switch day and night colors, then drop and restore the feed. Unknown readings show dashes. The normal dashboard conversion functions read a separate set of simulated VSS signals. Nothing is published to the car.                                          |
| Controls | Press Home, hold and release Siri, or try the transport buttons. A mapped keyboard can drive this view. Unbound media keys show LIVI’s fallback action. Unbound volume keys demonstrate only the dial. Slide vertically on the dial and tap to mute. The display shows the resolved key or hold time. Levels stay local to the preview. |
| Power    | Simulate radio loss for one minute. Select the 25-second late start to begin at 35 seconds. Without a trusted elapsed time the banner shows **Time unknown** until the simulated controller expires. Tap **Radio on** to cancel. Expiry leaves the computer running.                                                                    |
| System   | Read the UI build version, Linux uptime, CPU temperature, physical window size, Bluetooth adapter count and USB Link detection. Detection alone does not establish a working projection or audio path.                                                                                                                                  |

The simulator has no GPIO, power, vehicle, audio, Bluetooth or pairing commands. Its keyboard preview operates on UI key events. While the panel is open, navigation keys forwarded by the core cannot change the page behind it. System shortcuts, separate input drivers and device firmware can still act independently. Use it while parked. The application’s normal Quit, Restart and software update paths remain separate.

## Measuring startup

On direct DRM output, `compositor.log` records these microsecond timestamps from Linux's monotonic clock. The markers work with the preview off.

- `first-control` records the socket listener and first accepted client. The difference includes client retry and service dispatch time.
- `first-ui-frame` records the successful attempt's queue timestamp, kernel display flip and completion callback. It travels with the submitted frame and counts presented UI elements on the main output. A video-only frame, a cursor or an initial blank modeset cannot qualify. A fully transparent GPU buffer can still count as a UI surface.

If the first UI draw on the main output fails, the compositor schedules a redraw after 16, 64 and 192 ms on successive failures. It then waits one second, two seconds and finally five seconds between retries. New damage can prompt an earlier redraw. The first six failures are logged, then failures 8, 16, 32 and so on. A successful retry, session reactivation or output replacement resets the retry delay. The marker is emitted only once per compositor process. The compositor watches for a new output's first UI frame even when it has already logged the process's only marker.

Until the main output presents its first UI frame, the compositor warns once per accepted flip still pending after two seconds. It distinguishes an initial flip without visible UI from a flip carrying the UI. It leaves the flip in flight. Missing display devices and failed output setup require separate diagnosis. Keep every attempt in the reliability results. For a clean timing comparison, set aside launches that logged a `first UI retry` or pending warning before the marker. Later retries do not invalidate an earlier startup time.

A failed redraw can leave a Wayland client waiting for its frame callback. After the first UI presentation on the current main output, the compositor retries failed draws there on the same schedule. This covers UI, video and mixed scenes. Look for `redraw retry`. A later failure does not produce another first-frame marker. Other outputs keep their existing behavior.

A flip already accepted by the driver stays in flight. The two-second warning applies until that output first presents UI. A queue call that blocks inside the driver also blocks the pending timer. A quiet log cannot rule out a slow mode set. Compare the control connection and first submission intervals as well.

The systemd invocation identifies one service start. A compositor restart within that service can keep the same ID. Outside systemd the ID can be `-`. The core opens a fresh compositor log when it launches the compositor. Save the log before restarting LIVI. Check the service lifetime, UI launch count and output connector before comparing results.

Compare elapsed time to `done_us` from a common starting point. For example, subtract the corresponding service's `ExecMainStartTimestampMonotonic` in microseconds to time kiosk startup. Keep `flip_us` separate. For a queue-to-flip interval require a nonzero timestamp between queue and callback. Preserve the raw value if it falls outside that window. The Pi 5 HDMI driver can report a time slightly after the callback. For example, [VC4](https://github.com/raspberrypi/linux/blob/5eafcb4f0fe5b158f2c91895d337cbe93bc55cdb/drivers/gpu/drm/vc4/vc4_crtc.c#L208-L225) can supply a negative scan position during vertical blanking. [Linux DRM](https://github.com/raspberrypi/linux/blob/5eafcb4f0fe5b158f2c91895d337cbe93bc55cdb/drivers/gpu/drm/drm_vblank.c#L793-L806) then estimates when active scanout will begin. That ordering alone does not invalidate a callback when the launch and queue times are consistent. The callback is no guarantee that pixels are visible. Measure first light, page content, touch and projection separately.

## Selecting the main display on Linux

Direct DRM uses one graphics card. With an explicit main connector, LIVI checks the seat's cards for a connected port of that name in `/sys/class/drm` before opening them. For example, `DSI-1` may belong to a different card from `HDMI-A-1`. Automatic selection keeps the original probe order. If names repeat, the first connected match in seat order wins. Secondary screens must be on the selected card.

Start with **Automatic**. Keep SSH available. Find the intended port under `/sys/class/drm`. For example, the port in `card2-DSI-1` is `DSI-1`. Check its `status` and `modes` files. The list in Settings only reflects the card LIVI already uses.

A saved main connector takes priority over `LIVI_MAIN_CONNECTOR`. Choose Automatic first to clear it. This stores an empty string in `displayConnector.main`. For a one-start trial, pass the port name in the core's environment. On a managed systemd kiosk an administrator can instead create a separate `/etc/systemd/system/livi-kiosk.service.d/display-trial.conf` for testing. Replace the example name with the actual port.

```ini
[Service]
Environment=LIVI_MAIN_CONNECTOR=DSI-1
```

If the card or port appears late, add `Environment=LIVI_DRM_WAIT_MS=500` under `[Service]`. This allows up to half a second for the named port to report connected. The wait is off by default, requires a main connector and is capped at one second. LIVI rescans about every 50 ms and stops as soon as it finds the port. An absent port can cost the full wait. Device discovery and display setup can take additional time. A missing match falls back to the normal probe order. There is no later switch between cards.

Run `sudo systemctl daemon-reload` after changing the drop-in. Save the log and wait until the system is idle. Apply the change on the next boot or run `sudo systemctl stop livi-kiosk.service` followed by `sudo systemctl start livi-kiosk.service` from SSH. The managed unit can start a login prompt on stop.

Look in the kiosk user's `compositor.log` beside `LIVI.log` (normally in `~/.config/LIVI/log/`).

- `main connector` reports a preference, a fallback or a rejected name. Automatic selection skips the search. The elapsed time includes the first seat scan. On fallback the count refers to the last successful scan. Only a reported connection was checked. Opening the device, EGL setup and buffer import must still succeed.
- `displays on` identifies the card chosen with a connected output. Compare `first-ui-frame` with the intended connector.
- `no display connected yet, waiting on` means LIVI is waiting on the named card. If the panel appeared on a different card later, check the name and try the polling setting.
- `cannot drive the display directly` means direct display initialization failed. Save the error and the preceding device messages.

To undo the trial, remove only the display drop-in you created, reload systemd and use the same start procedure. For a saved choice on a migrated setup, restore the known working configuration with LIVI stopped or set `displayConnector.main` back to `""` before starting again. Verify rendering, touch and a cold start on the actual panel.

## Local Linux checks

Use the repository’s Linux build dependencies and stable Rust toolchain. Run `dprint check` from the repository root. From `native/`, use the [contribution checks](../CONTRIBUTING.md) and build the core, UI and compositor together.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --locked --release -p livi-core -p livi-ui -p livi-compositor
```

The offscreen UI test drives the real Slint component with synthetic touch and key events and a simulated clock. It checks that the panel intercepts scroll and navigation events, that a phone connection cancels the clock hold and that the test core receives no messages after its initial handshake. The compositor tests verify the marker format and clock handling. Actual display completion needs a DRM output. To inspect renders set `LIVI_BENCH_TEST_DIR` to an empty directory before running the UI tests. The System screenshot uses fixture data for peripheral detection.
