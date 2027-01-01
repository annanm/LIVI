// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

#[cfg(target_os = "linux")]
mod flash;
#[cfg(target_os = "linux")]
mod http;
#[cfg(target_os = "linux")]
mod led;
#[cfg(target_os = "linux")]
mod server;
#[cfg(target_os = "linux")]
mod status;
#[cfg(target_os = "linux")]
mod update;

#[cfg(target_os = "linux")]
use server::{BUILD, VERSION, caps, route};
#[cfg(target_os = "linux")]
pub use server::{Flash, HandOver, MtdSlot, Stage, WebCaps, run};

const INDEX_HTML: &str = include_str!("../web/index.html");

pub fn page_for(product: &str, host: &str) -> String {
    page_for_repo(product, host, "f-io/LIVI")
}

// Only embed a build-time repository name. Process overrides stay private to the app.
pub fn page_for_repo(product: &str, host: &str, repo: &'static str) -> String {
    INDEX_HTML
        .replace("__LIVI_OTA_REPO__", repo)
        .replace("LIVI Link", product)
        .replace("livi-link.local", host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_releases_and_link_firmware_use_separate_repositories() {
        let app = page_for_repo("LIVI", "livi.local", "annanm/LIVI");
        let link = page_for("LIVI Link", "livi-link.local");
        assert!(app.contains("const OTA_REPO = 'annanm/LIVI';"));
        assert!(link.contains("const OTA_REPO = 'f-io/LIVI';"));
        assert!(!link.contains("annanm/LIVI"));
    }
}
