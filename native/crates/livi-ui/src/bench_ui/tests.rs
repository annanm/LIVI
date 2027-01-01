// SPDX-FileCopyrightText: 2026 annanm
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use super::*;
use crate::{Page, PhoneState};
use livi_core_client::{Client, Mirror};
use livi_core_proto::state::State;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{LogicalPosition, PhysicalSize};
use std::cell::Cell;
use std::io::{ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::rc::Rc;

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

fn advance(ms: u64) {
    NOW.set(NOW.get() + Duration::from_millis(ms));
    slint::platform::update_timers_and_animations();
}

fn snapshot(ui: &AppWindow, name: &str) {
    advance(1);
    let Some(dir) = std::env::var_os("LIVI_BENCH_TEST_DIR") else {
        return;
    };
    let img = ui.window().take_snapshot().unwrap();
    let file = std::path::Path::new(&dir).join(format!("{name}.png"));
    image::save_buffer(
        file,
        img.as_bytes(),
        img.width(),
        img.height(),
        image::ColorType::Rgba8,
    )
    .unwrap();
}

#[test]
fn gestures_use_only_the_preview() {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(screen.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.set_clock("10:21".into());
    ui.set_page(Page::Projection);
    ui.show().unwrap();
    screen.set_size(PhysicalSize::new(1000, 540));
    advance(10);
    let (sock, mut peer) = UnixStream::pair().unwrap();
    let client = Client::start(sock, "test", |_, _| {}).unwrap();
    let mut len = [0; 4];
    peer.read_exact(&mut len).unwrap();
    let mut hello = vec![0; u32::from_le_bytes(len) as usize];
    peer.read_exact(&mut hello).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&hello).unwrap()["type"],
        "hello"
    );
    *client.mirror() = Mirror::new(serde_json::to_value(State::default()).unwrap());

    let press = |x, y| {
        let position = LogicalPosition::new(x, y);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        advance(1);
    };
    let release = |x, y| {
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
        advance(1);
    };
    let tap = |x, y| {
        press(x, y);
        release(x, y);
    };
    let clock = || {
        press(26., 24.);
        advance(810);
        release(26., 24.);
    };
    let b = ui.global::<BenchState>();
    clock();
    assert!(!b.get_shown(), "disabled by default");
    let source = client.clone();
    wire_with_clock(&ui, move || inputs(&source.mirror()), || NOW.get());
    tap(26., 24.);
    assert!(!b.get_shown(), "short tap");
    press(26., 24.);
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(27., 76.),
    });
    advance(830);
    release(27., 76.);
    assert!(!b.get_shown(), "drag cancelled the hold");
    // Use a real Settings wheel and a callback spy. The system clock stays untouched.
    ui.set_page(Page::Settings);
    let settings = ui.global::<crate::SettingsState>();
    settings.set_kind(crate::ScreenKind::Wheels);
    settings.set_wheels(
        [crate::WheelData {
            items: ["0".into(), "1".into(), "2".into()].into(),
            at: 1,
        }]
        .into(),
    );
    let moves = Rc::new(Cell::new(0u32));
    settings.on_wheel_moved({
        let moves = moves.clone();
        move |_, _| moves.set(moves.get() + 1)
    });
    advance(10);
    let scroll = || {
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(530., 220.),
            delta_x: 0.,
            delta_y: -40.,
        });
        advance(10);
    };
    scroll();
    assert_eq!(moves.get(), 1, "fixture hits the Settings wheel");
    clock();
    assert!(b.get_shown());
    scroll();
    assert_eq!(moves.get(), 1, "wheel under Bench must not scroll");
    b.invoke_command(BenchCommand::Close);
    advance(10);
    scroll();
    assert_eq!(moves.get(), 2, "scroll restored");
    ui.set_page(Page::Projection);
    advance(10);
    snapshot(&ui, "idle");
    clock();
    assert!(b.get_shown(), "long press");
    assert_eq!(b.get_page(), BenchPage::Drive);
    assert_eq!(
        b.get_mph(),
        client.mirror().state.config.speed_unit == SpeedUnit::Mph
    );
    let initially_mph = b.get_mph();
    snapshot(&ui, "drive");
    tap(560., 290.);
    assert!(!b.get_playing());
    tap(825., 290.);
    assert_ne!(b.get_mph(), initially_mph);
    tap(560., 380.);
    assert!(!b.get_night());
    snapshot(&ui, "day");
    tap(825., 380.);
    assert!(!b.get_feed());
    snapshot(&ui, "lost");
    tap(825., 380.);
    tap(560., 380.);
    tap(350., 480.);
    assert_eq!(b.get_page(), BenchPage::Controls);
    let key = |code, printed, down, repeat| {
        assert!(crate::keys_ui::key(
            &ui, &client, code, printed, down, repeat
        ));
    };
    key("KeyV", Some("v"), true, false);
    advance(300);
    key("KeyV", Some("v"), true, true);
    advance(150);
    key("KeyV", None, false, false);
    assert!(b.get_event().contains("450 ms"));
    key("KeyN", Some("n"), true, false);
    key("KeyN", None, false, false);
    assert!(b.get_event().contains("Next"));
    key("AudioVolumeUp", None, true, false);
    key("AudioVolumeUp", None, false, false);
    assert_eq!(b.get_volume(), 33);
    assert!(b.get_event().contains("Dial demo only"));
    key("AudioVolumeDown", None, true, false);
    key("AudioVolumeDown", None, false, false);
    assert_eq!(b.get_volume(), 32);
    // Mapped volume keys take precedence over the local dial demonstration.
    client.mirror().json["config"]["bindings"]["next"] = json!("AudioVolumeUp");
    key("AudioVolumeUp", None, true, false);
    key("AudioVolumeUp", None, false, false);
    assert_eq!(b.get_volume(), 32);
    assert!(b.get_event().contains("Next"));
    client.mirror().json["config"]["bindings"]["next"] = json!("n");
    for (code, label) in [
        ("MediaTrackPrevious", "Previous"),
        ("MediaTrackNext", "Next"),
        ("MediaPlay", "Play"),
        ("MediaPause", "Pause"),
        ("MediaPlayPause", "Play / pause"),
    ] {
        key(code, None, true, false);
        key(code, None, false, false);
        assert_eq!(b.get_event().as_str(), format!("{label}   ·   {code}"));
    }
    tap(480., 135.);
    assert!(b.get_event().contains("Home"));
    press(675., 135.);
    assert!(b.get_event().contains("down"));
    advance(700);
    release(675., 135.);
    assert!(b.get_event().contains("701 ms"), "{}", b.get_event());
    press(200., 240.);
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(200., 190.),
    });
    release(200., 190.);
    assert_eq!(b.get_volume(), 57);
    assert!(!b.get_muted());
    snapshot(&ui, "controls");
    tap(200., 240.);
    assert!(b.get_muted());
    tap(810., 480.);
    assert_eq!(b.get_page(), BenchPage::System);
    assert!(b.get_version().ends_with("Bench"));
    snapshot(&ui, "system-fixture");
    tap(600., 480.);
    assert_eq!(b.get_page(), BenchPage::Radio);
    snapshot(&ui, "power");
    tap(650., 140.);
    assert!(!b.get_shown() && b.get_banner());
    assert_eq!(b.get_countdown(), "1:00 remaining");
    advance(59890);
    assert_eq!(b.get_countdown(), "0:01 remaining");
    tap(670., 495.);
    advance(200);
    assert!(!b.get_banner() && !b.get_expired());
    clock();
    tap(600., 480.);
    tap(650., 224.);
    assert_eq!(b.get_countdown(), "0:35 remaining");
    snapshot(&ui, "banner");
    advance(35000);
    assert!(b.get_expired());
    advance(4100);
    assert!(!b.get_banner());
    clock();
    tap(600., 480.);
    tap(650., 305.);
    assert_eq!(b.get_countdown(), "Time unknown");
    ui.set_phone(PhoneState::Streaming);
    advance(50);
    assert!(!b.get_banner() && !b.get_shown());
    ui.set_phone(PhoneState::None);
    advance(50);
    clock();
    assert!(b.get_shown());
    ui.set_phone(PhoneState::Connected);
    advance(10);
    assert!(!b.get_shown(), "phone connection dismisses panel");
    ui.set_phone(PhoneState::None);
    advance(10);
    clock();
    tap(925., 51.);
    assert!(!b.get_shown());
    clock();
    tap(350., 480.);
    ui.set_page(Page::Media);
    advance(10);
    assert!(b.get_shown());
    crate::keys_ui::from_core(&ui, &client, "home");
    assert_eq!(
        ui.get_page(),
        Page::Media,
        "Bench shields the page behind it"
    );
    key("KeyV", Some("v"), true, false);
    key("Escape", None, true, false);
    assert!(!b.get_shown());
    key("Escape", None, false, false);
    key("KeyV", None, false, false);
    crate::keys_ui::from_core(&ui, &client, "home");
    assert_eq!(
        ui.get_page(),
        Page::Projection,
        "normal navigation restored"
    );
    assert!(!preview_key(
        &ui,
        || panic!("closed preview must not read inputs"),
        "KeyV",
        Some("v"),
        true,
        false
    ));
    clock();
    assert!(b.get_shown());
    key("Backspace", None, true, false);
    key("Backspace", None, false, false);
    assert!(!b.get_shown(), "mapped Back closes the panel");
    // A higher-priority screen must dismiss the preview, even mid-gesture.
    for page in [Page::Camera, Page::Interaction] {
        clock();
        assert!(b.get_shown());
        ui.set_page(page);
        advance(10);
        assert!(!b.get_shown());
        ui.set_page(Page::Projection);
        advance(10);
    }
    clock();
    assert!(b.get_shown());
    ui.set_local_video(true);
    advance(10);
    assert!(!b.get_shown());
    ui.set_local_video(false);
    advance(10);
    clock();
    assert!(b.get_shown());
    let calibration = ui.global::<crate::TouchCalibrationState>();
    calibration.set_active(true);
    advance(10);
    assert!(!b.get_shown());
    calibration.set_active(false);
    advance(10);
    press(26., 24.);
    advance(500);
    ui.set_phone(PhoneState::Connected);
    advance(1);
    advance(499);
    assert!(!b.get_shown(), "clock hold must recheck access at timeout");
    release(26., 24.);
    ui.set_phone(PhoneState::None);
    advance(10);
    assert!(!b.get_shown(), "blocked clock hold cannot open later");
    ui.set_right_hand(true);
    advance(10);
    press(974., 24.);
    advance(810);
    release(974., 24.);
    assert!(b.get_shown(), "right-hand navigation clock");
    tap(925., 51.);
    assert!(!b.get_shown());
    ui.set_right_hand(false);
    advance(10);
    for (width, height) in [(800, 480), (1920, 1080)] {
        screen.set_size(PhysicalSize::new(width, height));
        advance(10);
        clock();
        assert!(b.get_shown());
        snapshot(&ui, &format!("drive-{width}"));
        let u = (width as f32 / 1000.0).min(height as f32 / 540.0);
        tap(
            width as f32 * 0.5 + 425.0 * u,
            height as f32 * 0.5 - 217.0 * u,
        );
        assert!(!b.get_shown());
    }
    peer.set_nonblocking(true).unwrap();
    assert_eq!(
        peer.read(&mut len).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    ui.hide().unwrap();
}
