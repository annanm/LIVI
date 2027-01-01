// SPDX-FileCopyrightText: 2027 annanm
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! Optional recovery of a stalled Slint event loop, once per kiosk run.

use std::future::pending;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Weak;
use std::time::Duration;

use livi_core_proto::state::{Front, State, UpdatePhase};
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{Instant, sleep};

use crate::resources::UiCmd;

const SAMPLE: Duration = Duration::from_secs(3);
const MISSES: u8 = 5;

fn eligible(cmd: &UiCmd, compositor: bool, kiosk: bool, fixture: bool, setting: &str) -> bool {
    setting == "1"
        && cfg!(all(target_os = "linux", not(livi_os)))
        && compositor
        && matches!(cmd, UiCmd::Exec { .. })
        && kiosk
        && !fixture
}

pub(super) fn enabled(cmd: &UiCmd, compositor: bool) -> bool {
    let Some(setting) = std::env::var_os("LIVI_UI_WATCHDOG") else {
        return false;
    };
    let enabled = eligible(
        cmd,
        compositor,
        crate::power::owns_host(),
        std::env::var_os("LIVI_UI_STATE").is_some(),
        setting.to_str().unwrap_or_default(),
    );
    if !enabled {
        eprintln!("[core] UI recovery disabled for this configuration");
    }
    enabled
}

fn pair(cmd: &mut Command) -> io::Result<UnixStream> {
    // Give only this child a duplex lifeline. No named socket, PID file,
    // extra inherited descriptor or change to the public core protocol.
    let (core, ui) = std::os::unix::net::UnixStream::pair()?;
    core.set_nonblocking(true)?;
    let core = UnixStream::from_std(core)?;
    cmd.stdin(OwnedFd::from(ui))
        .env(livi_core_proto::UI_PULSE_ENV, "1");
    Ok(core)
}

pub(super) fn attach(cmd: &mut Command) -> Option<UnixStream> {
    pair(cmd)
        .map_err(|e| eprintln!("[core] UI recovery unavailable: {e}"))
        .ok()
}

fn idle(state: &State) -> bool {
    let sessions = &state.sessions;
    sessions.active.is_none()
        && sessions.total == 0
        && !sessions.video
        && !sessions.held
        && state.video_playback.is_none()
        && ![state.front.main, state.front.cluster, state.front.aux].contains(&Front::Camera)
        && state.interaction.is_none()
        && !state.update.checking
        && matches!(state.update.phase, UpdatePhase::Idle | UpdatePhase::Error)
}

fn allowed(permit: &Weak<watch::Receiver<State>>) -> bool {
    Path::new(livi_base::lfwb::HOLD)
        .try_exists()
        .is_ok_and(|held| !held)
        && permit
            .upgrade()
            .is_some_and(|rx| rx.has_changed().is_ok() && idle(&rx.borrow()))
}

pub(super) async fn stalled(socket: Option<UnixStream>, permit: &Weak<watch::Receiver<State>>) {
    let Some(mut socket) = socket else {
        return pending().await;
    };
    let mut buf = [0; 64];
    let mut armed = false;
    let mut misses = 0;
    loop {
        let start = Instant::now();
        tokio::select! {
            biased;
            read = socket.read(&mut buf) => {
                // An old UI, a closed socket or an unexpected writer gives
                // no authority to act. Wait for normal exit or service stop.
                match read {
                    Ok(n) if n > 0 && buf[..n].iter().all(|b| *b == b'.') => {
                        if !armed {
                            println!("[core] UI recovery armed");
                            armed = true;
                        }
                        misses = 0;
                    }
                    _ => return pending().await,
                }
            }
            _ = sleep(SAMPLE), if armed => {
                // A long scheduling gap in core is not evidence against the UI.
                if start.elapsed() > SAMPLE * 2 || !allowed(permit) {
                    misses = 0;
                    continue;
                }
                misses += 1;
                if misses == MISSES {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use livi_core_proto::state::{Interaction, Protocol, VideoPlayback};
    use tokio::io::AsyncWriteExt;
    use tokio::time::timeout;

    use super::*;

    const WINDOW: Duration = Duration::from_secs(15);

    #[test]
    fn only_an_explicitly_enabled_direct_linux_kiosk_can_arm() {
        let direct = UiCmd::Exec {
            bin: "/app/livi-ui".into(),
            args: vec![],
        };
        assert_eq!(
            eligible(&direct, true, true, false, "1"),
            cfg!(all(target_os = "linux", not(livi_os)))
        );
        for setting in ["", "0", "true", "01"] {
            assert!(!eligible(&direct, true, true, false, setting));
        }
        assert!(!eligible(&direct, false, true, false, "1"));
        assert!(!eligible(&direct, true, false, false, "1"));
        assert!(!eligible(&direct, true, true, true, "1"));
        let shell = UiCmd::Shell("exec /app/livi-ui".into());
        assert!(!eligible(&shell, true, true, false, "1"));
    }

    #[test]
    fn only_idle_kiosks_qualify() {
        let mut s = State::default();
        assert!(idle(&s));
        for phase in [
            UpdatePhase::Download,
            UpdatePhase::Ready,
            UpdatePhase::Installing,
            UpdatePhase::Relaunching,
        ] {
            s.update.phase = phase;
            assert!(!idle(&s));
        }
        s.update.phase = UpdatePhase::Error;
        assert!(idle(&s));
        s.update.checking = true;
        assert!(!idle(&s));
        s.update.checking = false;
        s.interaction = Some(Interaction::Restart {
            host: true,
            seconds: 5,
        });
        assert!(!idle(&s));
        s.interaction = None;
        s.front.aux = Front::Camera;
        assert!(!idle(&s));
        s.front.aux = Front::Livi;
        s.video_playback = Some(VideoPlayback::default());
        assert!(!idle(&s));
        s.video_playback = None;
        s.sessions.active = Some(Protocol::Carplay);
        assert!(!idle(&s));
        s.sessions.active = None;
        s.sessions.held = true;
        assert!(!idle(&s));
        s.sessions.held = false;
        s.sessions.video = true;
        assert!(!idle(&s));
        s.sessions.video = false;
        s.sessions.total = 1;
        assert!(!idle(&s));
    }

    #[tokio::test(start_paused = true)]
    async fn a_pulse_arms_and_then_resets_the_entire_window() {
        let (_tx, state) = watch::channel(State::default());
        let owner = Arc::new(state);
        let permit = Arc::downgrade(&owner);
        let (core, mut ui) = UnixStream::pair().unwrap();
        let stalled = stalled(Some(core), &permit);
        tokio::pin!(stalled);
        assert!(timeout(WINDOW * 4, &mut stalled).await.is_err());
        for _ in 0..3 {
            ui.write_all(b".").await.unwrap();
            assert!(
                timeout(WINDOW - Duration::from_secs(1), &mut stalled)
                    .await
                    .is_err()
            );
        }
        timeout(SAMPLE, &mut stalled).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_core_resets_the_window() {
        let (_tx, state) = watch::channel(State::default());
        let owner = Arc::new(state);
        let permit = Arc::downgrade(&owner);
        let (core, mut ui) = UnixStream::pair().unwrap();
        ui.write_all(b".").await.unwrap();
        let stalled = stalled(Some(core), &permit);
        tokio::pin!(stalled);
        assert!(timeout(SAMPLE * 4, &mut stalled).await.is_err());
        tokio::time::advance(WINDOW * 2).await;
        assert!(timeout(SAMPLE * 4, &mut stalled).await.is_err());
        timeout(SAMPLE * 2, &mut stalled).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_interval_resets_the_count_and_shutdown_revokes_permission() {
        let (tx, state) = watch::channel(State::default());
        let owner = Arc::new(state);
        let permit = Arc::downgrade(&owner);
        let (core, mut ui) = UnixStream::pair().unwrap();
        ui.write_all(b".").await.unwrap();
        let stalled = stalled(Some(core), &permit);
        tokio::pin!(stalled);
        assert!(timeout(SAMPLE * 4, &mut stalled).await.is_err());
        tx.send_modify(|s| s.sessions.active = Some(Protocol::Androidauto));
        assert!(timeout(WINDOW * 2, &mut stalled).await.is_err());
        tx.send_modify(|s| s.sessions.active = None);
        assert!(timeout(SAMPLE * 4, &mut stalled).await.is_err());
        drop(owner);
        assert!(timeout(WINDOW * 2, &mut stalled).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_or_invalid_lifeline_cannot_authorize_a_kill() {
        let (_tx, state) = watch::channel(State::default());
        let owner = Arc::new(state);
        let permit = Arc::downgrade(&owner);
        for close in [true, false] {
            let (core, mut ui) = UnixStream::pair().unwrap();
            ui.write_all(b".").await.unwrap();
            let stalled = stalled(Some(core), &permit);
            tokio::pin!(stalled);
            assert!(timeout(SAMPLE * 4, &mut stalled).await.is_err());
            if close {
                ui.shutdown().await.unwrap();
            } else {
                ui.write_all(b"?").await.unwrap();
            }
            assert!(timeout(WINDOW * 2, &mut stalled).await.is_err());
        }
    }
}
