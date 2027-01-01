"""Read-only checks for the fork's manually selected Pi release (Python 3.11+)."""

from contextlib import redirect_stdout
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tomllib

FORK = "annanm/LIVI"
UPSTREAM = "f-io/LIVI"
BRANCH = "pi-stable"
JOBS = {"Linux", "macOS", "Android", "Lint"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", "repos/" + path], timeout=45))


def version(text):
    require(re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", text),
            "Expected a three-part numeric version.")
    parts = tuple(map(int, text.split(".")))
    require(max(parts) < 2**64, "Version exceeds the kiosk's numeric range.")
    return parts


def workspace_version():
    with open("native/Cargo.toml", "rb") as cargo:
        result = tomllib.load(cargo)["workspace"]["package"]["version"]
    version(result)
    return result


def latest(repo):
    release = api(f"{repo}/releases/latest")
    tag = release["tag_name"]
    require(not release["draft"] and not release["prerelease"] and tag.startswith("v"),
            "Expected a published stable release.")
    version(tag[1:])
    return tag


def commit(repo, ref):
    sha = api(f"{repo}/commits/refs/{ref}")["sha"]
    require(re.fullmatch("[0-9a-f]{40}", sha), "Invalid commit ID.")
    return sha


def upstream_status(head):
    # The two repositories can use the same tag for different commits.
    tag = latest(UPSTREAM)
    sha = commit(UPSTREAM, f"tags/{tag}")
    fork_tag = latest(FORK)
    live = commit(FORK, f"tags/{fork_tag}")

    def missing_from(base):
        return int(api(f"{FORK}/compare/{base}...{sha}?per_page=1")["ahead_by"])

    missing = missing_from(head)
    link = f"https://github.com/{FORK}"
    print(f"## [Upstream {tag}](https://github.com/{UPSTREAM}/releases/tag/{tag}) · "
          f"[Pi {fork_tag}]({link}/releases/tag/{fork_tag})\n")
    print(f"Checked [`{head[:8]}`]({link}/commit/{head}) against "
          f"[`{sha[:8]}`](https://github.com/{UPSTREAM}/commit/{sha}).\n")
    if missing_from(live):
        print("The published Pi release does not yet include this upstream commit.\n")
    else:
        print("The published Pi tag includes this upstream commit.\n")
    if missing == 0:
        print("This branch includes the latest stable upstream commit. No merge needed.")
    else:
        print(f"[{missing} upstream commits to review]({link}/compare/{head}...{sha}). "
              "Keep both histories when merging.\n")
        print(f"[Prepare a test branch]({link}/blob/{head}/docs/pi-releases.md) using "
              f"`{tag}` at `{sha}`. Resolve any conflicts before testing.\n")
        print("In a clean checkout with the remotes in the guide, review and run\n")
        print(f'```sh\ntest -z "$(git status --porcelain)" &&\n'
              f"git fetch --no-tags origin refs/heads/pi-stable:refs/remotes/origin/pi-stable &&\n"
              f"git fetch --no-tags upstream refs/tags/{tag}:refs/tags/upstream/{tag} &&\n"
              f'test "$(git rev-parse "refs/tags/upstream/{tag}^{{commit}}")" = {sha} &&\n'
              f'test "$(git rev-parse refs/remotes/origin/pi-stable)" = {head} &&\n'
              f"git switch --no-track -c integrate/{tag} refs/remotes/origin/pi-stable &&\n"
              f"git merge --no-commit --no-ff {sha}\n```")


def run_at_head(workflow, event, head, run_id=""):
    if run_id:
        require(re.fullmatch("[1-9][0-9]{0,18}", run_id), "Use the numeric build run ID.")
        run = api(f"{FORK}/actions/runs/{run_id}")
    else:
        runs = api(f"{FORK}/actions/workflows/{workflow}.yml/runs?branch={BRANCH}"
                   f"&head_sha={head}&event={event}&per_page=1")["workflow_runs"]
        require(runs, f"No {workflow} run for this commit on {BRANCH}.")
        run = runs[0]
    require(run["path"] == f".github/workflows/{workflow}.yml"
            and run["head_repository"]["full_name"] == FORK
            and run["head_branch"] == BRANCH and run["head_sha"] == head
            and run["event"] == event, f"Wrong {workflow} source. Use this exact pi-stable revision.")
    require(run["status"] == "completed" and run["conclusion"] == "success",
            f"Wait for {workflow} to succeed on this revision.")
    return run["id"]


def check_jobs(head):
    run = run_at_head("checks", "push", head)
    jobs = api(f"{FORK}/actions/runs/{run}/jobs?filter=latest&per_page=100")
    require(len(jobs["jobs"]) == jobs["total_count"]
            and {job["name"].split()[0] for job in jobs["jobs"]} >= JOBS
            and all(job["conclusion"] == "success" for job in jobs["jobs"]),
            "The full Linux, macOS, Android and lint checks must pass.")


def image_name(number):
    return f"LIVI-{number}-linux-arm64.AppImage"


def selected_build(head, number, run_id):
    run = run_at_head("build", "workflow_dispatch", head, run_id)
    result = api(f"{FORK}/actions/runs/{run}/artifacts?per_page=100")
    require(result["total_count"] == len(result["artifacts"]) == 1, "Start a fresh ARM64-only build. A re-run can retain old artifacts.")
    item = result["artifacts"][0]
    require(item["name"] == image_name(number) and not item["expired"]
            and item["workflow_run"]["head_sha"] == head and item["workflow_run"]["id"] == run
            and re.fullmatch("sha256:[0-9a-f]{64}", item["digest"] or ""),
            "Missing, expired or mismatched Pi artifact. Rebuild this commit.")
    return run, item["id"]


def check_new_version(number, previous):
    require(version(number) > version(previous[1:]), "Increase the application version before drafting.")
    tag = "v" + number
    refs = api(f"{FORK}/git/matching-refs/tags/{tag}")
    require(not any(r["ref"] == "refs/tags/" + tag for r in refs), "This tag already exists.")
    releases = json.loads(subprocess.check_output(
        ["gh", "api", "--paginate", "--slurp", f"repos/{FORK}/releases?per_page=100"], timeout=45))
    for release in (r for page in releases for r in page):
        require(release["tag_name"] != tag, "A release or draft already uses this version.")
        if not release["draft"] and not release["prerelease"]:
            other = release["tag_name"]
            if other == "assets":
                continue
            require(other.startswith("v") and version(number) > version(other[1:]),
                    "An existing stable release has a nonstandard tag or is at least this high.")


def output(**items):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        for key, value in items.items():
            print(f"{key}={value}", file=stream)


def source():
    head = commit(FORK, f"heads/{BRANCH}")
    require(head == os.environ["GITHUB_SHA"], "pi-stable moved. Start a new run.")
    operation = os.environ["OPERATION"]
    if operation == "Check upstream":
        upstream_status(head)
        return
    require(operation in ("Verify build", "Create draft"), "Unsupported operation.")
    number = workspace_version()
    check_jobs(head)
    run, artifact = selected_build(head, number, os.environ["BUILD_RUN_ID"].strip())
    previous = latest(FORK)
    print(f"## Pi {number} · [Build {run}](https://github.com/{FORK}/actions/runs/{run})\n")
    print(f"Commit `{head}` · Previous stable release `{previous}`\n")
    if operation == "Create draft":
        check_new_version(number, previous)
    elif version(number) <= version(previous[1:]):
        print("Test only. Increase the application version to make this a new release.\n")
    output(version=number, build=run, artifact=artifact)


def aarch64(data):
    return data.startswith(b"\x7fELF\x02\x01\x01") and data[18:20] == b"\xb7\x00"


def inspect(path, number):
    with path.open("rb") as fp:
        header = fp.read(64)
        require(len(header) == 64 and aarch64(header) and header[8:11] == b"AI\x02",
                "Expected a type 2 Linux ARM64 AppImage.")
        # This packager appends the filesystem immediately after the ELF section table.
        start = struct.unpack_from("<Q", header, 40)[0]
        size, count = struct.unpack_from("<HH", header, 58)
        offset = start + size * count
        require(size == 64 and count and 64 < offset < path.stat().st_size, "Invalid AppImage layout.")
        fp.seek(offset)
        require(fp.read(4) == b"hsqs", "Missing SquashFS image.")
        fp.seek(0)
        digest = hashlib.file_digest(fp, "sha256").hexdigest()

    def read(entry):
        return subprocess.check_output(["unsquashfs", "-cat", "-o", str(offset), str(path), entry],
                                       timeout=45)

    # The embedded HTTP user agent carries the complete workspace version.
    core = read("resources/core/livi-core")
    require(aarch64(core), "Expected a Linux ARM64 core.")
    require(FORK.encode() in core, "The core lacks the fork update marker.")
    require(f"LIVI/{number} ".encode() in core, "The core lacks the expected version marker.")
    helper = read("resources/driver/livi-helperd")
    require(aarch64(helper) and aarch64(read("livi-ui"))
            and aarch64(read("resources/compositor/livi-compositor")), "Invalid ARM64 payload.")
    require(read("resources/LICENSE") and b"Based on LIVI by Lasse Heitgres" in read("resources/NOTICE"),
            "Missing license or notice.")
    return digest, hashlib.sha256(helper).hexdigest()


def image():
    number = workspace_version()
    folder = Path("release-assets")
    path = folder / image_name(number)
    require(list(folder.iterdir()) == [path] and path.is_file() and not path.is_symlink(),
            "Expected just the matching ARM64 AppImage.")
    digest, helper = inspect(path, number)
    print(f"AppImage SHA-256\n\n```\n{digest}\n```\n")
    print(f"Radio helper SHA-256\n\n```\n{helper}\n```\n")
    print("Test the exact AppImage. Check any pinned radio helper permissions before installation.")
    if os.environ["OPERATION"] == "Create draft":
        require(os.environ["TESTED_SHA256"].strip().lower() == digest,
                "The tested AppImage SHA-256 does not match this build.")
    output(digest=digest, helper=helper)


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["status"]:
            upstream_status(commit(FORK, f"heads/{BRANCH}"))
        elif len(sys.argv) == 3 and sys.argv[1] == "inspect":
            path = Path(sys.argv[2]).resolve(strict=True)
            match = re.fullmatch(r"LIVI-([0-9.]+)-linux-arm64\.AppImage", path.name)
            require(match, "Pass the extracted Linux ARM64 AppImage with its original filename.")
            version(match[1])
            digest, helper = inspect(path, match[1])
            print(f"AppImage SHA-256 {digest}\nRadio helper SHA-256 {helper}")
        elif sys.argv[1:] in (["source"], ["image"]):
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
                with redirect_stdout(summary):
                    {"source": source, "image": image}[sys.argv[1]]()
        else:
            sys.exit("Use status or inspect PATH.AppImage.")
    except (ValueError, KeyError, OSError, subprocess.SubprocessError) as exc:
        sys.exit(f"Pi release check failed. {exc}")
