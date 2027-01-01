"""Offline tests for the manually requested Pi release checks."""

import contextlib
import hashlib
import io
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import pi_release as pi

HEAD = "a" * 40
TAG = "b" * 40
OLD = "c" * 40
NUMBER = "11.2.0"


def linux_elf():
    return b"\x7fELF\x02\x01\x01" + bytes(11) + b"\xb7\x00" + bytes(44)


class PiRelease(unittest.TestCase):
    def test_version_order_and_format(self):
        self.assertGreater(pi.version("11.10.1"), pi.version("11.9.3"))
        for bad in ("11.2", "11.2.0-pi", "11.2.0.0", "11.2.01", "-1.0.0", "1.2.3\n", f"{2**64}.0.1"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                pi.version(bad)

    def test_refuse_unstable_release(self):
        for draft, pre in ((True, False), (False, True)):
            row = {"tag_name": "v11.2.0", "draft": draft, "prerelease": pre}
            with patch.object(pi, "api", return_value=row), self.assertRaises(ValueError):
                pi.latest(pi.UPSTREAM)

    def test_same_tag_name_different_histories(self):
        def reply(path):
            if path in (f"{pi.UPSTREAM}/releases/latest", f"{pi.FORK}/releases/latest"):
                return {"tag_name": "v11.2.0", "draft": False, "prerelease": False}
            if path == f"{pi.UPSTREAM}/commits/refs/tags/v11.2.0":
                return {"sha": TAG}
            if path == f"{pi.FORK}/commits/refs/tags/v11.2.0":
                return {"sha": OLD}
            if path == f"{pi.FORK}/compare/{OLD}...{TAG}?per_page=1":
                return {"ahead_by": 3}
            if path == f"{pi.FORK}/compare/{HEAD}...{TAG}?per_page=1":
                return {"ahead_by": 0}
            self.fail(path)

        for revision, expected in ((HEAD, "No merge needed"), (OLD, f"git merge --no-commit --no-ff {TAG}")):
            with patch.object(pi, "api", side_effect=reply), contextlib.redirect_stdout(io.StringIO()) as out:
                pi.upstream_status(revision)
            self.assertIn(expected, out.getvalue())
            self.assertIn("does not yet include", out.getvalue())

    def test_run_identity(self):
        good = dict(path=".github/workflows/build.yml", event="workflow_dispatch", id=16,
                    head_repository={"full_name": pi.FORK}, head_branch="pi-stable", head_sha=HEAD,
                    status="completed", conclusion="success")
        with patch.object(pi, "api", return_value={"workflow_runs": [good]}) as api:
            self.assertEqual(pi.run_at_head("build", "workflow_dispatch", HEAD), 16)
            self.assertIn("head_sha=" + HEAD, api.call_args.args[0])
        for change in (dict(head_branch="main"), dict(head_sha=OLD), dict(conclusion="failure"),
                       dict(status="queued"), dict(event="pull_request"), dict(path="release.yml"),
                       dict(head_repository={"full_name": pi.UPSTREAM})):
            with patch.object(pi, "api", return_value=good | change), self.assertRaises(ValueError):
                pi.run_at_head("build", "workflow_dispatch", HEAD, "16")
        with patch.object(pi, "api") as api, self.assertRaises(ValueError):
            pi.run_at_head("build", "workflow_dispatch", HEAD, "16/other")
        api.assert_not_called()

    def test_checks_must_be_present_and_successful(self):
        jobs = [{"name": key + " (test)", "conclusion": "success"} for key in pi.JOBS]
        with patch.object(pi, "run_at_head", return_value=15), patch.object(pi, "api") as api:
            api.return_value = dict(total_count=4, jobs=jobs)
            pi.check_jobs(HEAD)
            for rows in (jobs[:3], jobs[:3] + [dict(jobs[-1], conclusion="skipped")]):
                api.return_value = dict(total_count=len(rows), jobs=rows)
                with self.assertRaises(ValueError):
                    pi.check_jobs(HEAD)

    def test_only_the_requested_arm64_artifact(self):
        good = dict(name=pi.image_name(NUMBER), expired=False, digest="sha256:" + "4" * 64, id=96,
                    workflow_run=dict(id=16, head_sha=HEAD))
        with patch.object(pi, "run_at_head", return_value=16), patch.object(pi, "api") as api:
            api.return_value = dict(total_count=1, artifacts=[good])
            self.assertEqual(pi.selected_build(HEAD, NUMBER, "16"), (16, 96))
            for rows in ([], [good, good], [dict(good, expired=True)], [dict(good, digest=None)],
                         [dict(good, name="LIVI-11.2.0-linux-x64.AppImage")],
                         [dict(good, name=pi.image_name("11.1.0"))],
                         [dict(good, workflow_run=dict(id=16, head_sha=OLD))]):
                api.return_value = dict(total_count=len(rows), artifacts=rows)
                with self.assertRaises(ValueError):
                    pi.selected_build(HEAD, NUMBER, "16")

    def test_draft_requires_unused_higher_tag(self):
        with patch.object(pi, "api", return_value=[]) as api, patch.object(pi.subprocess, "check_output") as out:
            out.return_value = b'[[{"tag_name":"assets","draft":false,"prerelease":false}]]'
            pi.check_new_version(NUMBER, "v11.1.0")
            with self.assertRaises(ValueError):
                pi.check_new_version(NUMBER, "v11.2.0")
            out.return_value = b'[[{"tag_name":"v11.2.0","draft":true}]]'
            with self.assertRaises(ValueError):
                pi.check_new_version(NUMBER, "v11.1.0")
            out.return_value = b'[[{"tag_name":"v11.3.0","draft":false,"prerelease":false}]]'
            with self.assertRaises(ValueError):
                pi.check_new_version(NUMBER, "v11.1.0")
            api.return_value = [{"ref": "refs/tags/v11.2.0"}]
            out.return_value = b'[[]]'
            with self.assertRaises(ValueError):
                pi.check_new_version(NUMBER, "v11.1.0")

    def test_inspect_an_arm64_package(self):
        header = bytearray(linux_elf())
        header[8:11] = b"AI\x02"
        struct.pack_into("<Q", header, 40, 64)
        struct.pack_into("<HH", header, 58, 64, 1)
        data = header + bytes(64) + b"hsqs"
        payload = linux_elf() + f"LIVI/{NUMBER} {pi.FORK} Based on LIVI by Lasse Heitgres".encode()
        with tempfile.TemporaryDirectory() as tmp, patch.object(pi.subprocess, "check_output") as read:
            path = Path(tmp) / pi.image_name(NUMBER)
            path.write_bytes(data)
            read.return_value = payload
            self.assertEqual(pi.inspect(path, NUMBER),
                             (hashlib.sha256(data).hexdigest(), hashlib.sha256(payload).hexdigest()))
            for args in read.call_args_list:
                self.assertEqual(args.args[0][:4], ["unsquashfs", "-cat", "-o", "128"])
            for wrong, reason in ((payload[1:], "ARM64 core"),
                                  (payload.replace(pi.FORK.encode(), b"other"), "fork update marker"),
                                  (payload.replace(b"11.2.0", b"11.2.01"), "version marker")):
                read.return_value = wrong
                with self.assertRaisesRegex(ValueError, reason):
                    pi.inspect(path, NUMBER)
            read.reset_mock()
            for index in (0, 8, 18, 40, 128):
                bad = bytearray(data)
                bad[index] ^= 1
                path.write_bytes(bad)
                with self.assertRaises(ValueError):
                    pi.inspect(path, NUMBER)
            read.assert_not_called()

    def test_tested_digest_is_required_for_a_draft(self):
        name = pi.image_name(NUMBER)
        with tempfile.TemporaryDirectory() as tmp, contextlib.chdir(tmp), patch.dict(os.environ, OPERATION="Create draft"):
            Path("release-assets").mkdir()
            path = Path("release-assets") / name
            path.touch()
            with patch.object(pi, "workspace_version", return_value=NUMBER), patch.object(pi, "output") as publish, \
                    patch.object(pi, "inspect", return_value=("a" * 64, "b" * 64)), contextlib.redirect_stdout(io.StringIO()):
                for value in ("", "a", "b" * 64):
                    os.environ["TESTED_SHA256"] = value
                    with self.assertRaises(ValueError):
                        pi.image()
                publish.assert_not_called()
                os.environ["TESTED_SHA256"] = "A" * 64
                pi.image()
                publish.assert_called_once_with(digest="a" * 64, helper="b" * 64)
                path.unlink()
                path.symlink_to("../file")
                Path("file").touch()
                with self.assertRaises(ValueError):
                    pi.image()


if __name__ == "__main__":
    unittest.main()
