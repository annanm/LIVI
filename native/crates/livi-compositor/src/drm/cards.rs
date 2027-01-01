// SPDX-FileCopyrightText: 2027 annanm
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

//! Consider the configured main connector before choosing the one DRM device.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SYS_DRM: &str = "/sys/class/drm";

fn connected(card: &Path, name: &str, read: impl FnOnce(PathBuf) -> io::Result<String>) -> bool {
    let Some(card) = card.file_name().and_then(|c| c.to_str()) else {
        return false;
    };
    let status = Path::new(SYS_DRM).join(format!("{card}-{name}/status"));
    read(status).is_ok_and(|s| s.trim() == "connected")
}

fn connector(name: &str) -> bool {
    name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && name.rsplit_once('-').is_some_and(|(kind, index)| {
            !kind.is_empty() && !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit())
        })
}

fn budget(value: Option<&str>) -> Duration {
    Duration::from_millis(
        value
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            .min(1000),
    )
}

pub(super) fn candidates(
    main: Option<&str>,
    scan: impl FnMut() -> io::Result<Vec<PathBuf>>,
) -> io::Result<Vec<PathBuf>> {
    let wait = budget(std::env::var("LIVI_DRM_WAIT_MS").ok().as_deref());
    let until = Instant::now() + wait;
    select(
        main,
        scan,
        |card, name| connected(card, name, std::fs::read_to_string),
        || {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(50)));
            true
        },
    )
}

// Only reorder cards already returned for this seat. Keep normal probe and
// fallback behavior for missing settings, unavailable sysfs, and idle ports.
fn select(
    main: Option<&str>,
    mut scan: impl FnMut() -> io::Result<Vec<PathBuf>>,
    mut matches: impl FnMut(&Path, &str) -> bool,
    mut rescan: impl FnMut() -> bool,
) -> io::Result<Vec<PathBuf>> {
    let started = Instant::now();
    let mut cards = scan()?;
    let Some(main) = main.filter(|name| !name.is_empty()) else {
        return Ok(cards);
    };
    if !connector(main) {
        log::info!("invalid main connector name, using seat order");
        return Ok(cards);
    }
    loop {
        if let Some(index) = cards.iter().position(|path| matches(path, main)) {
            cards[..=index].rotate_right(1);
            log::info!(
                "main connector {main}: prefer {} after {} ms",
                cards[0].display(),
                started.elapsed().as_millis()
            );
            return Ok(cards);
        }
        if !rescan() {
            break;
        }
        let Ok(next) = scan() else {
            log::info!("main connector {main}: seat rescan failed, keeping previous list");
            break;
        };
        cards = next;
    }
    log::info!(
        "main connector {main}: no connected match after {} ms, using seat order (card count {})",
        started.elapsed().as_millis(),
        cards.len()
    );
    Ok(cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| Path::new("/dev/dri").join(n))
            .collect()
    }

    #[test]
    fn status_lookup_needs_a_connected_port_on_this_card() {
        let card = Path::new("/dev/dri/card8");
        for (status, expected) in [
            ("connected\n", true),
            ("unknown\n", false),
            ("disconnected\n", false),
            ("", false),
        ] {
            let matched = connected(card, "DSI-1", |path| {
                assert_eq!(path, Path::new("/sys/class/drm/card8-DSI-1/status"));
                Ok(status.to_string())
            });
            assert_eq!(matched, expected);
        }
        assert!(!connected(card, "DSI-1", |_| Err(
            io::ErrorKind::NotFound.into()
        )));
    }

    #[test]
    fn automatic_and_invalid_settings_keep_the_seat_order_without_waiting() {
        for name in [
            None,
            Some(""),
            Some("../DSI-1"),
            Some("DSI-1/../../etc"),
            Some("DSI"),
        ] {
            let cards = list(&["card2", "card4"]);
            assert_eq!(
                select(name, || Ok(cards.clone()), |_, _| panic!(), || panic!()).unwrap(),
                cards
            );
        }
    }

    #[test]
    fn a_connected_preference_wins_and_the_other_cards_keep_their_order() {
        let cards = select(
            Some("DSI-1"),
            || Ok(list(&["card0", "card1", "card4", "card5"])),
            |c, name| name == "DSI-1" && (c.ends_with("card4") || c.ends_with("card5")),
            || panic!(),
        )
        .unwrap();
        assert_eq!(cards, list(&["card4", "card0", "card1", "card5"]));
    }

    #[test]
    fn a_late_card_can_arrive_before_the_deadline() {
        let mut scans = [vec![], list(&["card1"]), list(&["card1", "card8"])].into_iter();
        let cards = select(
            Some("DSI-2"),
            || Ok(scans.next().unwrap()),
            |c, _| c.ends_with("card8"),
            || true,
        )
        .unwrap();
        assert_eq!(cards, list(&["card8", "card1"]));
    }

    #[test]
    fn a_missing_or_disconnected_port_falls_back_to_the_latest_seat_list() {
        let mut scans = [list(&["card1"]), list(&["card3"])].into_iter();
        let mut allowed = [true, false].into_iter();
        let cards = select(
            Some("HDMI-A-1"),
            || Ok(scans.next().unwrap()),
            |_, _| false,
            || allowed.next().unwrap(),
        )
        .unwrap();
        assert_eq!(cards, list(&["card3"]));
    }

    #[test]
    fn a_failed_rescan_keeps_the_last_successful_list() {
        let mut scans = [
            Ok(list(&["card0"])),
            Ok(list(&["card3", "card1"])),
            Err(io::Error::other("seat unavailable")),
        ]
        .into_iter();
        let cards = select(
            Some("DSI-1"),
            || scans.next().unwrap(),
            |_, _| false,
            || true,
        )
        .unwrap();
        assert_eq!(cards, list(&["card3", "card1"]));
    }

    #[test]
    fn no_wait_by_default_and_at_most_one_second_of_polling() {
        for input in [None, Some("-1"), Some("wrong"), Some("0")] {
            assert!(budget(input).is_zero());
        }
        assert_eq!(budget(Some("80")), Duration::from_millis(80));
        assert_eq!(budget(Some("9999999")), Duration::from_secs(1));
    }
}
