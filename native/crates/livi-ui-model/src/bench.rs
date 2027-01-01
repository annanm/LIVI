// SPDX-FileCopyrightText: 2026 annanm
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! Bench-only inputs. No transport, hardware I/O or shutdown action.
use crate::dashboard::readings::{Readings, readings};
use crate::keys::{self, Context, Focused, Outcome, Zone};
use livi_core_proto::config::SpeedUnit;
use livi_core_proto::state::{Screen, State};
use livi_core_proto::vss::paths as p;
use serde_json::{Value, json};
use std::time::Duration;

pub const GRACE: Duration = Duration::from_secs(60);

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Banner {
    Hidden,
    Countdown(u32),
    Unknown,
    Expired,
}

/// Both the simulated controller and the display derive from the same radio-loss
/// epoch. Only the controller knows that epoch if the display joined mid-count
/// without a trusted age. A late display must never restart the timer.
#[derive(Default)]
pub struct RadioTrial {
    loss: Option<(Duration, bool)>,
}

impl RadioTrial {
    pub fn begin(&mut self, since: Duration, age_known: bool) {
        self.loss = Some((since, age_known));
    }

    pub fn cancel(&mut self) {
        self.loss = None;
    }

    pub fn banner(&self, now: Duration) -> Banner {
        let Some((since, known)) = self.loss else {
            return Banner::Hidden;
        };
        let elapsed = now.saturating_sub(since);
        if elapsed >= GRACE {
            Banner::Expired
        } else if !known {
            Banner::Unknown
        } else {
            Banner::Countdown(60 - elapsed.as_secs() as u32)
        }
    }
}

/// Synthetic VSS values go through the normal dashboard conversions, in a
/// separate state that has no access to the car or the active core.
pub fn drive(elapsed: Duration, mph: bool, night: bool) -> Readings {
    let t = elapsed.as_secs_f64();
    let speed = 50.0 + 46.0 * (t * std::f64::consts::TAU / 39.0).sin();
    let (gear, ratio) = match speed as u32 {
        0..=19 => (1, 119.0),
        20..=41 => (2, 71.0),
        42..=67 => (3, 43.0),
        _ => (4, 30.0),
    };
    let mut car = State::default();
    car.config.speed_unit = if mph { SpeedUnit::Mph } else { SpeedUnit::Kmh };
    car.signals.extend([
        (p::Speed.into(), json!(speed)),
        (p::Powertrain::Transmission::SelectedGear.into(), json!(127)),
        (p::Powertrain::Transmission::CurrentGear.into(), json!(gear)),
        (
            p::Powertrain::CombustionEngine::Speed.into(),
            json!((speed * ratio).max(750.0)),
        ),
        (
            p::Powertrain::CombustionEngine::EngineOil::Temperature.into(),
            json!(92.0 + 3.0 * (t / 12.0).sin()),
        ),
        (p::Body::Lights::Beam::Low::IsOn.into(), json!(night)),
    ]);
    readings(&car, Screen::Main)
}

/// Resolve the actual configured binding, with a simulated projection in the
/// foreground. The result is for display only. Never call a client action.
pub fn route(config: &Value, name: &str) -> Option<String> {
    let code = keys::binding(config, name);
    if code.is_empty() || keys::bound_to(config, code).as_deref() != Some(name) {
        return None;
    }
    let ctx = Context {
        zone: Zone::None,
        focused: Focused::Plain,
        editing: false,
        projection: true,
        streaming: true,
        dashboard: false,
        settings_depth: 0,
        first: false,
        repeat: false,
        keyboard: false,
    };
    match keys::decide(code, ctx, config) {
        Outcome::ToCore(_) | Outcome::CycleSession => Some(code.to_owned()),
        _ => None,
    }
}

#[derive(Default)]
pub struct VoiceHold(Option<(String, Duration)>);

impl VoiceHold {
    pub fn start(&mut self, config: &Value, now: Duration) -> Option<String> {
        let code = route(config, "voiceAssistant")?;
        self.0.get_or_insert((code.clone(), now));
        Some(code)
    }

    pub fn release(&mut self, config: &Value, now: Duration) -> Option<(String, Duration)> {
        let (code, start) = self.0.take()?;
        Some((keys::released(&code, config)?, now.saturating_sub(start)))
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_is_shared_for_every_start_in_the_first_minute() {
        let mut trial = RadioTrial::default();
        let loss = Duration::from_secs(12);
        for ms in 0..60_000 {
            let now = loss + Duration::from_millis(ms);
            trial.begin(loss, true);
            assert_eq!(
                trial.banner(now),
                Banner::Countdown(60 - (ms / 1000) as u32)
            );
            assert_eq!(trial.banner(loss + GRACE), Banner::Expired);
            trial.cancel();
            assert_eq!(trial.banner(loss + GRACE), Banner::Hidden);
            trial.begin(loss, false);
            assert_eq!(trial.banner(now), Banner::Unknown);
            assert_eq!(trial.banner(loss + GRACE), Banner::Expired);
        }
    }

    #[test]
    fn cancellation_does_not_shorten_the_next_trial() {
        let mut trial = RadioTrial::default();
        trial.begin(Duration::ZERO, true);
        assert_eq!(
            trial.banner(Duration::from_millis(59999)),
            Banner::Countdown(1)
        );
        trial.cancel();
        trial.begin(GRACE, true);
        assert_eq!(trial.banner(GRACE), Banner::Countdown(60));
        assert_eq!(trial.banner(GRACE * 2), Banner::Expired);
    }

    #[test]
    fn controls_use_current_bindings_and_send_nothing() {
        let mut c = json!({"bindings": State::default().config.bindings});
        for name in [
            "home",
            "voiceAssistant",
            "playPause",
            "prev",
            "next",
            "cycleSession",
        ] {
            assert!(route(&c, name).is_some(), "{name}");
        }
        c["bindings"]["playPause"] = json!("q");
        assert_eq!(route(&c, "playPause").as_deref(), Some("q"));
        c["bindings"]["home"] = json!("");
        assert_eq!(route(&c, "home"), None);
        let mut hold = VoiceHold::default();
        let down = hold.start(&c, Duration::ZERO).unwrap();
        hold.start(&c, Duration::from_millis(250));
        let held = Duration::from_millis(725);
        assert_eq!(hold.release(&c, held), Some((down, held)));
        assert_eq!(hold.release(&c, held), None);
        hold.start(&c, GRACE);
        hold.clear();
        assert_eq!(hold.release(&c, GRACE * 2), None);
    }

    #[test]
    fn vss_conversion_and_independent_light_state() {
        let day = drive(Duration::ZERO, false, false);
        let night = drive(Duration::ZERO, true, true);
        assert_eq!(day.speed_text, "50");
        assert_eq!(night.speed_text, "31");
        assert!(!day.lights && night.lights);
        assert_eq!(day.gear, "D3");
        assert_eq!(day.rpm_text, "2150");
        assert_eq!(day.oil_text, "92°");
    }
}
