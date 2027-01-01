// SPDX-FileCopyrightText: 2026 annanm
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! Opt-in preview. Consume a read-only snapshot on demand, never a command handle.
use crate::{AppWindow, BenchCommand, BenchPage, BenchState};
use livi_core_client::Mirror;
use livi_core_proto::config::SpeedUnit;
use livi_core_proto::message::MediaControl;
use livi_ui_model::bench::{Banner, RadioTrial, VoiceHold, drive, route};
use livi_ui_model::keys::{always_back, bound_to, resolve};
use serde_json::{Value, json};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_secs(25);

/// Only the fields the preview can show. No core commands or device handles.
pub struct Inputs {
    config: Value,
    mph: bool,
    radios: usize,
    link: bool,
}

pub fn inputs(m: &Mirror) -> Inputs {
    Inputs {
        config: json!({"bindings": &m.json["config"]["bindings"]}),
        mph: m.state.config.speed_unit == SpeedUnit::Mph,
        radios: m.state.system.bt_adapters.len(),
        link: m.state.system.dongle.is_some(),
    }
}

thread_local! {
    // Consume a preview key's release even when the panel closed during the hold.
    // Only physical key codes are retained, never typed text.
    static PREVIEW_KEYS: RefCell<std::collections::HashMap<String, bool>> = RefCell::default();
}

pub fn preview_key(
    ui: &AppWindow,
    read: impl FnOnce() -> Inputs,
    physical: &str,
    printed: Option<&str>,
    down: bool,
    repeat: bool,
) -> bool {
    let b = ui.global::<BenchState>();
    if !b.get_enabled() {
        return false;
    }
    let controls = b.get_shown() && b.get_page() == BenchPage::Controls;
    if !down {
        let held = PREVIEW_KEYS.with_borrow_mut(|keys| keys.remove(physical));
        if controls && held == Some(true) {
            b.invoke_command(BenchCommand::VoiceUp);
        }
        return held.is_some();
    }
    if repeat {
        return b.get_shown() || PREVIEW_KEYS.with_borrow(|keys| keys.contains_key(physical));
    }
    // A fresh press after a disconnect supersedes any missed release.
    PREVIEW_KEYS.with_borrow_mut(|keys| keys.remove(physical));
    if !b.get_shown() {
        return false;
    }
    let config = read().config;
    let code = resolve(physical, printed, &config);
    let binding = bound_to(&config, &code);
    let back = always_back(physical) || binding.as_deref() == Some("back");
    let voice = controls && !back && binding.as_deref() == Some("voiceAssistant");
    PREVIEW_KEYS.with_borrow_mut(|keys| keys.insert(physical.to_owned(), voice));
    if back {
        b.invoke_command(BenchCommand::Close);
    } else if controls {
        match binding.as_deref() {
            Some("voiceAssistant") => b.invoke_command(BenchCommand::VoiceDown),
            Some(
                name @ ("home" | "prev" | "next" | "playPause" | "play" | "pause" | "cycleSession"),
            ) => b.invoke_button(name.into()),
            Some(_) => b.set_event("No preview for this binding".into()),
            None => unbound(ui, &code),
        }
    }
    true
}

fn unbound(ui: &AppWindow, code: &str) {
    let b = ui.global::<BenchState>();
    if let Some((_, action)) = crate::keys_ui::unbound_media(code) {
        let label = match action {
            MediaControl::PlayPause => "Play / pause",
            MediaControl::Play => "Play",
            MediaControl::Pause => "Pause",
            MediaControl::Next => "Next",
            MediaControl::Prev => "Previous",
        };
        b.set_event(format!("{label}   ·   {code}").into());
        return;
    }
    match code {
        "AudioVolumeUp" => b.set_volume((b.get_volume() + 1).min(100)),
        "AudioVolumeDown" => b.set_volume((b.get_volume() - 1).max(0)),
        "AudioVolumeMute" => b.set_muted(!b.get_muted()),
        _ => {
            b.set_event("No preview for this key".into());
            return;
        }
    }
    b.set_event("Unbound volume key   ·   Dial demo only".into());
}

#[derive(Default)]
struct Preview {
    radio: RadioTrial,
    voice: VoiceHold,
    last: Duration,
    drive_time: Duration,
    done: Option<Duration>,
}

fn reading(path: &str) -> Option<f64> {
    let raw = std::fs::read_to_string(path).ok()?;
    raw.split_whitespace().next()?.parse().ok()
}

fn system(ui: &AppWindow, data: Inputs) {
    let b = ui.global::<BenchState>();
    let size = ui.window().size();
    b.set_display(format!("{} × {}", size.width, size.height).into());
    b.set_version(concat!(env!("CARGO_PKG_VERSION"), " · Bench").into());
    b.set_temperature(
        reading("/sys/class/thermal/thermal_zone0/temp")
            .map(|n| format!("{:.1} °C", n / 1000.0))
            .unwrap_or_else(|| "—".into())
            .into(),
    );
    b.set_uptime(
        reading("/proc/uptime")
            .map(|n| {
                let s = n as u64;
                format!("{}h {:02}m {:02}s", s / 3600, s / 60 % 60, s % 60)
            })
            .unwrap_or_else(|| "—".into())
            .into(),
    );
    b.set_radio(match data.radios {
        0 => "None detected".into(),
        1 => "1 adapter".into(),
        n => format!("{n} adapters").into(),
    });
    b.set_link(
        if data.link {
            "Detected"
        } else {
            "Not detected"
        }
        .into(),
    );
}

impl Preview {
    fn command(
        &mut self,
        ui: &AppWindow,
        read: &impl Fn() -> Inputs,
        cmd: BenchCommand,
        now: Duration,
    ) {
        let b = ui.global::<BenchState>();
        let delta = now.saturating_sub(self.last);
        self.last = now;
        match cmd {
            BenchCommand::Open => {
                self.radio.cancel();
                self.done = None;
                self.voice.clear();
                self.drive_time = Duration::ZERO;
                b.set_page(BenchPage::Drive);
                b.set_mph(read().mph);
                b.set_playing(true);
                b.set_feed(true);
                b.set_shown(true);
                b.set_event("Try a button".into());
            }
            BenchCommand::Close | BenchCommand::Cancel => {
                self.radio.cancel();
                self.voice.clear();
                self.done = None;
                b.set_shown(false);
            }
            BenchCommand::FullMinute | BenchCommand::Late | BenchCommand::Unknown => {
                // The mock controller started first. Simulate two paths for a
                // late UI, with and without trustworthy pre-start timing data.
                let age = if cmd == BenchCommand::FullMinute {
                    Duration::ZERO
                } else {
                    DELAY
                };
                self.radio
                    .begin(now.saturating_sub(age), cmd != BenchCommand::Unknown);
                self.done = None;
                self.voice.clear();
                b.set_shown(false);
            }
            BenchCommand::VoiceDown | BenchCommand::VoiceUp => {
                let config = &read().config;
                let event = if cmd == BenchCommand::VoiceDown {
                    self.voice
                        .start(config, now)
                        .map(|k| format!("Siri   ·   {k} down"))
                } else {
                    self.voice
                        .release(config, now)
                        .map(|(k, held)| format!("Siri   ·   {k} up   ·   {} ms", held.as_millis()))
                };
                b.set_event(event.unwrap_or_else(|| "No matching binding".into()).into());
            }
            BenchCommand::VoiceCancel => {
                self.voice.clear();
                b.set_event("Try a button".into());
            }
            BenchCommand::Tick => {
                if b.get_shown()
                    && b.get_page() == BenchPage::Drive
                    && b.get_playing()
                    && b.get_feed()
                {
                    self.drive_time += delta;
                }
            }
        }

        let banner = self.radio.banner(now);
        b.set_expired(banner == Banner::Expired);
        b.set_banner(banner != Banner::Hidden);
        match banner {
            Banner::Hidden => {}
            Banner::Countdown(s) => {
                b.set_countdown(format!("{}:{:02} remaining", s / 60, s % 60).into())
            }
            Banner::Unknown => b.set_countdown("Time unknown".into()),
            Banner::Expired => {
                if now.saturating_sub(*self.done.get_or_insert(now)) >= Duration::from_secs(4) {
                    self.radio.cancel();
                    b.set_banner(false);
                } else {
                    b.set_countdown("Power stayed on".into());
                }
            }
        }
        if !b.get_shown() {
            return;
        }
        match b.get_page() {
            BenchPage::Drive if b.get_feed() => {
                let r = drive(self.drive_time, b.get_mph(), b.get_night());
                b.set_speed(r.speed_text.into());
                b.set_fraction((r.speed / if b.get_mph() { 62.1371 } else { 100.0 }) as f32);
                b.set_rpm(r.rpm_text.into());
                b.set_gear(r.gear.into());
                b.set_oil(r.oil_text.into());
            }
            BenchPage::System => system(ui, read()),
            _ => {}
        }
    }
}

pub fn wire(ui: &AppWindow, read: impl Fn() -> Inputs + Clone + 'static) {
    let start = Instant::now();
    wire_with_clock(ui, read, move || start.elapsed());
}

fn wire_with_clock(
    ui: &AppWindow,
    read: impl Fn() -> Inputs + Clone + 'static,
    elapsed: impl Fn() -> Duration + 'static,
) {
    let b = ui.global::<BenchState>();
    b.set_enabled(true);
    let preview = RefCell::new(Preview::default());
    b.on_command({
        let weak = ui.as_weak();
        let read = read.clone();
        move |cmd| {
            if let Some(ui) = weak.upgrade() {
                preview
                    .borrow_mut()
                    .command(&ui, &read, cmd, elapsed() + DELAY);
            }
        }
    });
    b.on_button({
        let weak = ui.as_weak();
        move |name| {
            let Some(ui) = weak.upgrade() else { return };
            let label = match name.as_str() {
                "prev" => "Previous",
                "next" => "Next",
                "cycleSession" => "Switch session",
                "playPause" => "Play / pause",
                "play" => "Play",
                "pause" => "Pause",
                "home" => "Home",
                _ => return,
            };
            let route = route(&read().config, name.as_str());
            let code = route.as_deref().unwrap_or("Check binding");
            ui.global::<BenchState>()
                .set_event(format!("{label}   ·   {code}").into());
        }
    });
}

#[cfg(test)]
mod tests;
