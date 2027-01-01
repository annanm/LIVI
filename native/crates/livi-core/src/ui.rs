// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use livi_core_proto::state::State;
use livi_media::compositor::Ui;
use tokio::process::Command;
use tokio::sync::{Notify, watch};

use crate::resources::UiCmd;

mod watchdog;

const RESTART_DELAY: Duration = Duration::from_secs(1);
const MAX_RESTARTS: u32 = 5;
const STABLE_AFTER: Duration = Duration::from_secs(30);
const STOP_GRACE: Duration = Duration::from_secs(5);

pub struct UiSupervisor {
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    recovery: Option<Arc<watch::Receiver<State>>>,
}

impl UiSupervisor {
    pub fn start(
        cmd: UiCmd,
        core_socket: PathBuf,
        display: Option<watch::Receiver<Option<Ui>>>,
        quit: Arc<Notify>,
        state: Option<watch::Receiver<State>>,
    ) -> Self {
        let recovery = state.filter(|_| watchdog::enabled(&cmd, display.is_some()));
        Self::with_delay(cmd, core_socket, display, quit, RESTART_DELAY, recovery)
    }

    fn with_delay(
        cmd: UiCmd,
        core_socket: PathBuf,
        display: Option<watch::Receiver<Option<Ui>>>,
        quit: Arc<Notify>,
        restart_delay: Duration,
        recovery: Option<watch::Receiver<State>>,
    ) -> Self {
        let (stop, stop_rx) = watch::channel(false);
        // The supervisor owns the sole permit. Revoke it before shutdown
        // starts saving settings and draining phone sessions.
        let recovery = recovery.map(Arc::new);
        let permit = recovery.as_ref().map(Arc::downgrade).unwrap_or_default();
        let task = tokio::spawn(run(
            cmd,
            core_socket,
            display,
            quit,
            restart_delay,
            stop_rx,
            permit,
        ));
        Self {
            stop,
            task,
            recovery,
        }
    }

    pub fn disarm(&mut self) {
        self.recovery = None;
    }

    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

fn command(cmd: &UiCmd, core_socket: &Path, ui: Option<&Ui>) -> Command {
    let mut c = match cmd {
        UiCmd::Exec { bin, args } => {
            let mut c = Command::new(bin);
            c.args(args);
            c
        }
        UiCmd::Shell(line) => {
            let mut c = Command::new("/bin/sh");
            c.arg("-c").arg(line);
            c
        }
    };
    c.env(livi_core_proto::runtime::SOCKET_ENV, core_socket);
    if let Some(ui) = ui {
        c.env("WAYLAND_DISPLAY", &ui.wayland_display)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("LIVI_COMPOSITOR", "1")
            .env_remove("DISPLAY");
        match &ui.render_node {
            Some(node) => c.env("LIVI_RENDER_NODE", node),
            None => c.env_remove("LIVI_RENDER_NODE"),
        };
    }
    c.env_remove(livi_core_proto::UI_PULSE_ENV);
    crate::system::child::with_lifeline(&mut c)
        .process_group(0)
        .kill_on_drop(true);
    c
}

async fn run(
    cmd: UiCmd,
    core_socket: PathBuf,
    display: Option<watch::Receiver<Option<Ui>>>,
    quit: Arc<Notify>,
    restart_delay: Duration,
    mut stop: watch::Receiver<bool>,
    permit: Weak<watch::Receiver<State>>,
) {
    let ui = match display {
        Some(mut display) => tokio::select! {
            shown = display.wait_for(Option::is_some) => match shown {
                Ok(ui) => ui.clone(),
                Err(_) => return,
            },
            _ = stop.changed() => return,
        },
        None => None,
    };
    let mut restarts = 0;
    let mut recovered = false;
    loop {
        if recovered && permit.strong_count() == 0 {
            return;
        }
        let started = Instant::now();
        let mut launch = command(&cmd, &core_socket, ui.as_ref());
        let socket = if !recovered && permit.strong_count() > 0 {
            watchdog::attach(&mut launch)
        } else {
            None
        };
        let mut child = match launch.spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("[core] cannot start the UI: {e}");
                quit.notify_one();
                return;
            }
        };
        drop(launch);
        println!("[core] UI started");
        let _lifeline = crate::system::child::hold_lifeline(&mut child);
        let status = tokio::select! {
            biased;
            _ = stop.changed() => {
                crate::system::child::terminate(&mut child, STOP_GRACE, true).await;
                return;
            },
            status = child.wait() => status,
            _ = watchdog::stalled(socket, &permit) => {
                // Only a direct child can opt in. Never signal a wrapper,
                // a process group or a PID recovered from a file.
                recovered = true;
                eprintln!("[core] UI clock stalled, using the one kiosk UI recovery");
                if let Err(e) = child.start_kill() {
                    eprintln!("[core] cannot stop the stalled UI: {e}");
                }
                child.wait().await
            },
        };
        match status {
            Ok(status) if status.success() => {
                println!("[core] the UI closed");
                quit.notify_one();
                return;
            }
            other => eprintln!("[core] UI exited: {other:?}"),
        }
        let held = Path::new(livi_base::lfwb::HOLD).exists();
        while Path::new(livi_base::lfwb::HOLD).exists() {
            tokio::select! {
                _ = tokio::time::sleep(restart_delay) => {}
                _ = stop.changed() => return,
            }
        }
        if held || started.elapsed() >= STABLE_AFTER {
            restarts = 0;
        }
        restarts += 1;
        if restarts > MAX_RESTARTS {
            eprintln!("[core] the UI failed {MAX_RESTARTS} times in a row, giving up");
            quit.notify_one();
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(restart_delay) => {}
            _ = stop.changed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    fn env_of(c: &Command) -> Vec<(String, Option<String>)> {
        c.as_std()
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    fn get(env: &[(String, Option<String>)], key: &str) -> Option<Option<String>> {
        env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn inside_the_compositor_the_ui_gets_its_display() {
        let cmd = UiCmd::Exec {
            bin: PathBuf::from("/a/livi-ui"),
            args: vec!["--x".into()],
        };
        let ui = Ui {
            wayland_display: "wayland-2".into(),
            render_node: None,
        };
        let c = command(&cmd, Path::new("/run/livi/core.sock"), Some(&ui));
        let args: Vec<&OsStr> = c.as_std().get_args().collect();
        assert_eq!(args, ["--x"]);
        let env = env_of(&c);
        assert_eq!(get(&env, "WAYLAND_DISPLAY"), Some(Some("wayland-2".into())));
        assert_eq!(get(&env, "LIVI_COMPOSITOR"), Some(Some("1".into())));
        assert_eq!(get(&env, "DISPLAY"), Some(None));
        assert_eq!(get(&env, "LIVI_RENDER_NODE"), Some(None));
        assert_eq!(
            get(&env, "LIVI_CORE_SOCKET"),
            Some(Some("/run/livi/core.sock".into()))
        );
    }

    #[test]
    fn on_the_desktop_the_ui_keeps_the_session() {
        let c = command(&UiCmd::Shell("./LIVI".into()), Path::new("/s"), None);
        assert_eq!(c.as_std().get_program(), "/bin/sh");
        let args: Vec<&OsStr> = c.as_std().get_args().collect();
        assert_eq!(args, ["-c", "./LIVI"]);
        let env = env_of(&c);
        assert_eq!(get(&env, "WAYLAND_DISPLAY"), None);
        assert_eq!(get(&env, "DISPLAY"), None);
    }

    async fn quits(notify: &Notify) -> bool {
        tokio::time::timeout(Duration::from_secs(5), notify.notified())
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_ui_that_closes_takes_core_along() {
        let quit = Arc::new(Notify::new());
        let ui = UiSupervisor::start(
            UiCmd::Shell("exit 0".into()),
            PathBuf::from("/s"),
            None,
            quit.clone(),
            None,
        );
        assert!(quits(&quit).await);
        ui.stop().await;
    }

    async fn stalled_child(
        log: &Path,
        quit: &Arc<Notify>,
        state: watch::Receiver<State>,
    ) -> UiSupervisor {
        let script = r#"
            if [ "$LIVI_UI_PULSE" = 1 ]; then
                printf . >&0 || exit 2
                echo armed >> "$LIVI_CORE_SOCKET"
                exec sleep 60
            fi
            echo replacement >> "$LIVI_CORE_SOCKET"
        "#;
        let cmd = UiCmd::Exec {
            bin: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
        };
        let ui = UiSupervisor::with_delay(
            cmd,
            log.to_owned(),
            None,
            quit.clone(),
            Duration::from_millis(10),
            Some(state),
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while std::fs::read_to_string(log).unwrap_or_default() != "armed\n" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            // Let the reactor deliver the byte sent before the log entry.
            tokio::time::sleep(Duration::from_millis(10)).await;
        })
        .await
        .unwrap();
        ui
    }

    async fn skip_stall_window() {
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(20)).await;
        tokio::time::resume();
    }

    #[tokio::test]
    async fn a_stall_replaces_only_the_child_and_spends_the_permit() {
        use crate::files::config_file::tests::TempDir;

        let dir = TempDir::new();
        let log = dir.0.join("launches");
        let quit = Arc::new(Notify::new());
        let (_tx, state) = watch::channel(State::default());
        let ui = stalled_child(&log, &quit, state).await;
        // Interleave virtual watchdog time with real time for late socket
        // readiness, child reaping and the replacement's orderly exit.
        let start = Instant::now();
        loop {
            skip_stall_window().await;
            if tokio::time::timeout(Duration::from_millis(100), quit.notified())
                .await
                .is_ok()
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
        }
        ui.stop().await;
        assert_eq!(
            std::fs::read_to_string(log).unwrap(),
            "armed\nreplacement\n"
        );
    }

    #[tokio::test]
    async fn disarming_before_shutdown_leaves_the_child_for_stop() {
        use crate::files::config_file::tests::TempDir;

        let dir = TempDir::new();
        let log = dir.0.join("launches");
        let quit = Arc::new(Notify::new());
        let (tx, state) = watch::channel(State::default());
        let mut ui = stalled_child(&log, &quit, state).await;
        assert_eq!(tx.receiver_count(), 1);
        ui.disarm();
        assert_eq!(tx.receiver_count(), 0);
        skip_stall_window().await;
        // Reaping and exec run on real time. Do not let stop() hide a
        // replacement that is still being scheduled at the virtual deadline.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!ui.task.is_finished());
        ui.stop().await;
        assert_eq!(std::fs::read_to_string(log).unwrap(), "armed\n");
    }

    #[tokio::test]
    async fn a_crashing_ui_is_given_up_after_its_restarts() {
        let quit = Arc::new(Notify::new());
        let ui = UiSupervisor::with_delay(
            UiCmd::Shell("exit 3".into()),
            PathBuf::from("/s"),
            None,
            quit.clone(),
            Duration::from_millis(10),
            None,
        );
        assert!(quits(&quit).await);
        ui.stop().await;
    }

    #[tokio::test]
    async fn the_ui_waits_for_the_compositor_display() {
        let quit = Arc::new(Notify::new());
        let (display_tx, display) = watch::channel(None);
        let ui = UiSupervisor::start(
            UiCmd::Shell("exit 0".into()),
            PathBuf::from("/s"),
            Some(display),
            quit.clone(),
            None,
        );
        let early = tokio::time::timeout(Duration::from_millis(200), quit.notified()).await;
        assert!(early.is_err());
        let _ = display_tx.send(Some(Ui {
            wayland_display: "w".into(),
            render_node: None,
        }));
        assert!(quits(&quit).await);
        ui.stop().await;
    }

    #[tokio::test]
    async fn stop_ends_a_running_ui() {
        let quit = Arc::new(Notify::new());
        let ui = UiSupervisor::start(
            UiCmd::Shell("sleep 30".into()),
            PathBuf::from("/s"),
            None,
            quit.clone(),
            None,
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        tokio::time::timeout(Duration::from_secs(5), ui.stop())
            .await
            .unwrap();
    }
}
