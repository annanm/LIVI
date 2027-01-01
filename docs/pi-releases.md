# Reviewing and releasing the Raspberry Pi fork

Based on LIVI by Lasse Heitgres (https://github.com/f-io/LIVI)

On 31 December 2026 this fork adapted the checks and manual build and release controls for Linux ARM64.
The maintainer chooses when to bring in a stable tag, merge, test the final image and publish. A source push
or a build with the default settings leaves the installed Pi on its current channel.

Use the **release** workflow on **`pi-stable`**. The archived `main` branch carries older workflows that can
publish directly. Avoid **Sync fork** for stable updates because the upstream default branch can include
unreleased changes.

## Check for upstream changes

Open [Actions → release](https://github.com/annanm/LIVI/actions/workflows/release.yml), select **Run workflow**
on `pi-stable` and keep **Check upstream** selected. The run summary compares the latest published stable
[upstream tag](https://github.com/f-io/LIVI/releases/latest) with both the branch and the
[published Pi tag](https://github.com/annanm/LIVI/releases/latest) by commit ancestry. The same tag name can
refer to different commits in the two repositories. GitHub’s “behind” count also includes unreleased work.

From a checkout with Python 3.11+ and a signed-in GitHub CLI you can run the same read-only check locally.

```sh
python3 -IB scripts/ci/pi_release.py status
```

## Prepare a test branch

When a stable commit is missing, the summary includes the exact revision, comparison and Git commands. Check
`git status` first. Use a clean checkout with `origin` pointing to `annanm/LIVI` and `upstream` to `f-io/LIVI`.
Fetch upstream tags into the local `upstream/` tag namespace so they leave the Pi release tags intact.

1. Review the commands before running them. Stop on any failure. The merge pauses for inspection.
   Resolve conflicts on the test branch or use `git merge --abort`. Preserve the fork updater on Linux ARM64,
   the phone page, Bench, display measurements and the fork’s release settings.
2. Review the upstream changes, especially added, renamed or modified workflows and build scripts, before pushing.
   Check both version files. Use a three-part numeric workspace version in `native/Cargo.toml` greater than
   the last Pi release, update `native/Cargo.lock` consistently and include the changes in the reviewed commit.
   For a collision, use the next available patch version. Keep the required attribution and modification dates.
3. Commit the reviewed merge locally. Push the test branch to `origin` and open a
   [pull request](https://github.com/annanm/LIVI/compare) **in this fork**, targeting
   `pi-stable`. Check the base repository because GitHub may offer the parent by default. Review the Linux,
   macOS, Android and lint checks. Build the branch, run `inspect` on its extracted AppImage and test it
   before merging. Keep a known working release available if you use the kiosk to try a test build.
4. Choose **Create a merge commit** when ready. Squashing or rebasing can discard the upstream ancestry that the
   status comparison needs. If the status view reports a missing upstream commit that you intentionally replaced,
   review the diff before attempting another merge.

## Build and test

1. In [Actions → build](https://github.com/annanm/LIVI/actions/workflows/build.yml) select the branch and
   **Run workflow**. Keep only **Build Linux arm64** on. Leave **Publish nightly release** off.
   Download the artifact from the completed run and unpack the ZIP. The run ID is the number after `/runs/` in the URL.
2. A test-branch build is for evaluation. After merging, build `pi-stable` and wait for its push checks.
   In [Actions → release](https://github.com/annanm/LIVI/actions/workflows/release.yml), select **Verify build** on
   `pi-stable`. Enter that run ID or leave it blank for the latest manual build of the exact commit.
   The summary gives separate SHA-256 hashes for the AppImage and its radio helper. A build at the existing version
   can be verified for testing but cannot be drafted as an update.
3. Compare the AppImage hash with the **extracted** file you test. You can also inspect an extracted image locally
   without starting it, including on a test branch. The command needs `unsquashfs` from squashfs-tools
   (Homebrew package `squashfs` on macOS).

```sh
python3 -IB scripts/ci/pi_release.py inspect /path/to/LIVI-X.Y.Z-linux-arm64.AppImage
```

If your kiosk permits only a specific `livi-helperd` digest, check the new helper before installing. An outdated
pin can leave the UI running without phone connectivity. Keep a working recovery image and SSH access.
Check the candidate’s reported version, commit, update URL, projection and normal kiosk controls on the intended
hardware. The package checks inspect files and metadata. They cannot establish runtime behavior.

## Publish when ready

Run **release → Create draft** on `pi-stable` with the tested build run ID and the AppImage SHA-256.
A changed branch, failed checks, wrong artifact, hash mismatch or reused version can block the draft.
The ARM64 artifact expires after seven days. Start a new build and test the new AppImage if the
artifact expires or the commit changes. Use a fresh run if an earlier attempt left extra artifacts.
If a previous draft exists, check its target and files before deciding whether to keep it.

Open [Releases](https://github.com/annanm/LIVI/releases), review the draft’s target commit, tag,
`LIVI-X.Y.Z-linux-arm64.AppImage`, checksum and helper digest. Add the upstream base, change notes and any
migration instructions. Publish as the latest stable release, leaving **pre-release** off. Check that
[releases/latest](https://api.github.com/repos/annanm/LIVI/releases/latest) points to that tag and asset.
A draft remains invisible to the Pi. With Nightly off, use **Check for updates** on an idle kiosk.
Installing can restart the whole Pi. The LIVI Link firmware has its own update path.

**If the kiosk runs a test build with the same version**, its stable updater can say it is up to date.
Compare the installed AppImage SHA-256 with the published one. If they differ, use the
[phone page](http://livi.local) on the kiosk Wi-Fi. It compares file hashes. Download the published
ARM64 image, verify it, upload it through the page and confirm installation on the display. Check the
installed hash and build commit afterward. No reinstall is needed when the hashes already match.
