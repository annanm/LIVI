# Kiosk UI freeze recovery

Based on LIVI by Lasse Heitgres (https://github.com/f-io/LIVI)

This fork adds an opt-in Linux kiosk watchdog on 1 January 2027. It handles one specific failure. A previously running Slint event loop stops responding while the UI process stays alive.

## Trying it on a bench

Use a matching [core, UI and compositor](bench.md#local-linux-checks) built from this branch. Set `LIVI_UI_WATCHDOG=1` in the environment of the kiosk core and start the kiosk normally. Leave it unset to use the standard behavior. No additional service or writable state directory is needed.

On a systemd installation, keep the LIVI-managed unit intact. An administrator can put the following in a dedicated `/etc/systemd/system/livi-kiosk.service.d/ui-recovery.conf` drop-in.

```ini
[Service]
Environment=LIVI_UI_WATCHDOG=1
```

Run `sudo systemctl daemon-reload` after adding or removing that file. The change takes effect on the next start of the kiosk. A few seconds after the UI opens, look for `UI recovery armed` in the kiosk user's core log (normally `~/.config/LIVI/log/LIVI.log`). It may also appear in `journalctl -b -u livi-kiosk.service`, depending on session configuration. Only that first pulse confirms the UI participates.

The core must own the host (`LIVI_KIOSK=1`), launch the display compositor and start the UI executable directly. Shell overrides such as `LIVI_UI_CMD`, fixture sessions with `LIVI_UI_STATE`, desktops, mobile builds and LIVI OS do not participate. Do not set the private `LIVI_UI_PULSE` variable yourself.

Use an isolated bench session with no connected phone. Check the power actions before testing. The stock kiosk power helper can shut down the computer on Quit and reboot it on Restart. A missing helper or a custom kiosk exit hook can change those outcomes.

A normal idle dashboard can sit indefinitely without touch. In a disposable session, pausing the UI process for a few seconds and resuming it should leave its PID unchanged. A sustained stop after the clock has run should produce a single `UI clock stalled` line in the core log and a new UI process under the same core. Verify the new UI responds. Avoid injecting faults into a vehicle in use.

With a keyboard attached, try a mapped navigation key before touching or clicking the replacement window. Check that it works just as it did before recovery. A pointer click can restore focus and hide a failure. If a separate dialog already holds keyboard focus, it should retain focus when the UI opens. Closing the focused dialog should return input to the main UI.

## What happens

- The UI sends a byte over its own nonblocking stdin socket after each existing one-second clock callback. No pulse is sent over the public core protocol. A still screen is fine. Before the first pulse, core cannot infer a freeze. A closed or invalid channel disarms detection.
- After the last pulse, core needs five consecutive eligible checks three seconds apart. A late check over six seconds, a new pulse or an ineligible check clears the count. The clock callback can stall for reasons other than a permanent hang, including severe resource pressure.
- Recovery waits while the core reports phone sessions, a video, a camera on any screen, a pairing or restart prompt, an update check or a download, ready, install or relaunch phase. A firmware flashing hold also blocks it. Some of these states need a working UI to clear. A freeze with the camera open or an update waiting for installation may need manual recovery. These are sampled conditions. An event that begins and ends between checks can go unseen.
- On a stall, core force-stops just its UI child and uses the usual restart delay and crash limit. Expect roughly 16 seconds from the last pulse to a new launch in an idle session. Display setup takes additional time. Transient UI state and unsaved edits can be lost. A restart during touch calibration can leave the correction disabled until you recalibrate. The core, compositor and radio helper stay running.
- One recovery spends the allowance for that core run, even if the replacement later hangs. An actual crash still follows normal crash handling. Quit, Restart and shutdown keep their existing behavior. A deliberate stop disarms recovery before core saves its settings and drains sessions.

The watchdog cannot diagnose frozen video, broken touch, a black panel, a dead compositor, a hang before the first pulse or a stalled core. Keep independent SSH or power access to the bench.

## Checks

From `native/`, run `cargo test --locked -p livi-core --lib ui::` for the supervisor and `cargo test --locked -p livi-ui --lib app::` for the UI pulse. The supervisor tests include an actual child process and virtual time. Exercise a separate kiosk on the target hardware before enabling this in a vehicle.
