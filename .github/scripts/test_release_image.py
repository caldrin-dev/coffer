"""Tests for release_image.py, with a stand-in for docker: none needs Docker."""

import contextlib
import io
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import release_image

DIGEST = f"sha256:{'a' * 64}"
OTHER = f"sha256:{'b' * 64}"
NAME = "ghcr.io/example/coffer"
IMAGE = f"{NAME}@{DIGEST}"

# Records its calls and answers from the FAKE_ variables. `exec` is the health check,
# which passes from its FAKE_HEALTHY_AT-th call on, except on its FAKE_UNHEALTHY_AT-th.
# From the FAKE_EXITS_AT-th check on, the container answers FAKE_STATE_THEN. A tag holds
# FAKE_EXISTING before `imagetools create` and FAKE_PUBLISHED after it; empty, the
# registry has no such tag. FAKE_REGISTRY_ERROR makes every look at a tag fail with it.
FAKE_DOCKER = """#!/bin/sh
echo "$*" >> "$FAKE_CALLS"
probes() { grep -c '^exec' "$FAKE_CALLS"; }
case "$1 $2" in
  "image inspect") echo "$FAKE_IMAGE" ;;
  "container inspect")
    if [ "$(probes)" -ge "$FAKE_EXITS_AT" ]; then echo "$FAKE_STATE_THEN"; else echo "true 0"; fi ;;
  "buildx imagetools")
    [ "$3" = create ] && exit 0
    for target; do :; done
    if [ -n "$FAKE_REGISTRY_ERROR" ]; then echo "$FAKE_REGISTRY_ERROR" >&2; exit 1; fi
    if grep -q '^buildx imagetools create' "$FAKE_CALLS"; then held=$FAKE_PUBLISHED
    else held=$FAKE_EXISTING; fi
    if [ -z "$held" ]; then echo "ERROR: $target: not found" >&2; exit 1; fi
    echo "$held" ;;
  exec*) [ "$(probes)" -ge "$FAKE_HEALTHY_AT" ] && [ "$(probes)" -ne "$FAKE_UNHEALTHY_AT" ] ;;
  "$FAKE_FAILS "*) exit 1 ;;
esac
"""


class WithDocker(unittest.TestCase):
    """Runs the script with a recording docker."""

    def setUp(self) -> None:
        """Put the recording docker first on the PATH, and don't wait between attempts."""
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.calls = Path(work.name) / "calls"
        self.calls.touch()
        fake = Path(work.name) / "docker"
        fake.write_text(FAKE_DOCKER)
        fake.chmod(0o700)
        self.path = f"{work.name}{os.pathsep}{os.environ['PATH']}"
        waiting = mock.patch.object(release_image, "INTERVAL", 0)
        waiting.start()
        self.addCleanup(waiting.stop)

    def run_script(self, *args: str, **answers: str) -> tuple[int, str]:
        """Run the script; `answers` replace what a sound image makes docker say."""
        env = {
            "PATH": self.path,
            "FAKE_CALLS": str(self.calls),
            "FAKE_IMAGE": "linux/arm64 65532:65532",
            "FAKE_EXITS_AT": "1000",
            "FAKE_STATE_THEN": "false 0",
            "FAKE_HEALTHY_AT": "1",
            "FAKE_UNHEALTHY_AT": "0",
            "FAKE_EXISTING": "",
            "FAKE_PUBLISHED": DIGEST,
            "FAKE_REGISTRY_ERROR": "",
            "FAKE_FAILS": "nothing",
            **answers,
        }
        out = io.StringIO()
        with mock.patch.dict(os.environ, env), contextlib.redirect_stdout(out):
            code = release_image.main(list(args))
        return code, out.getvalue()

    def called(self, command: str) -> list[str]:
        """Return the docker calls that start with `command`."""
        return [call for call in self.calls.read_text().splitlines() if call.startswith(command)]


class Start(WithDocker):
    """Starting the image."""

    def start(self, image: str = IMAGE, **answers: str) -> tuple[int, str]:
        """Start `image` for arm64."""
        return self.run_script("start", image, "--platform", "linux/arm64", **answers)

    def assert_nothing_left(self) -> None:
        """Check that the container and the volume that were made are removed."""
        name = self.called("run ")[0].split(" --name ")[1].split()[0]
        self.assertEqual(self.called("rm "), [f"rm --force {name}"])
        self.assertEqual(self.called("volume rm "), [f"volume rm --force {name}"])

    def test_a_healthy_image_passes_as_the_docs_run_it(self) -> None:
        """It gets every restriction of docs/container.md, and keeps the image's own user."""
        self.assertEqual(self.start(FAKE_HEALTHY_AT="3")[0], 0)
        (run,) = self.called("run ")
        for option in (
            "--read-only",
            "--cap-drop ALL",
            "--security-opt no-new-privileges",
            ":/data ",
            "--platform linux/arm64",
        ):
            self.assertIn(option, run)
        self.assertNotIn("--user", run)
        self.assertTrue(run.endswith(f" {IMAGE}"))
        self.assert_nothing_left()

    def test_a_server_that_exits_fails_with_its_logs(self) -> None:
        """A crash is reported at once."""
        code, out = self.start(FAKE_EXITS_AT="0")
        self.assertEqual(code, 1)
        self.assertIn("exited", out)
        self.assertEqual(len(self.called("logs ")), 1)
        self.assertEqual(self.called("exec "), [])
        self.assert_nothing_left()

    def test_one_passing_check_is_not_enough(self) -> None:
        """The checks must pass in a row: a failure starts the count again."""
        self.assertEqual(self.start(FAKE_UNHEALTHY_AT="3")[0], 0)
        self.assertEqual(len(self.called("exec ")), 3 + release_image.HEALTHY_PROBES)

    def test_a_server_that_exits_or_restarts_after_passing_checks_fails(self) -> None:
        """Between the checks, or right after the last one."""
        for at in (2, release_image.HEALTHY_PROBES):
            for state in ("false 0", "true 1"):
                with self.subTest(at=at, state=state):
                    self.calls.write_text("")
                    code, out = self.start(FAKE_EXITS_AT=str(at), FAKE_STATE_THEN=state)
                    self.assertEqual(code, 1)
                    self.assertIn(state, out)

    def test_a_server_that_never_gets_healthy_fails(self) -> None:
        """The wait ends."""
        code, out = self.start(FAKE_HEALTHY_AT="1000")
        self.assertEqual(code, 1)
        self.assertIn("not healthy", out)
        self.assertEqual(len(self.called("exec ")), release_image.ATTEMPTS)
        self.assert_nothing_left()

    def test_a_container_that_cannot_start_leaves_nothing(self) -> None:
        """`docker run` can fail after it made the container."""
        self.assertEqual(self.start(FAKE_FAILS="run")[0], 1)
        self.assert_nothing_left()

    def test_the_wrong_platform_or_user_is_refused(self) -> None:
        """Neither an image for another platform nor one that runs as root is started."""
        for found in ("linux/amd64 65532:65532", "linux/arm64 ", "linux/arm64 0:0"):
            with self.subTest(found):
                self.assertEqual(self.start(FAKE_IMAGE=found)[0], 1)
        self.assertEqual(self.called("run "), [])

    def test_a_name_that_can_move_is_refused(self) -> None:
        """An image is started by digest or not at all."""
        for image in (f"{NAME}:0.5.0", NAME, f"{NAME}@", f"{NAME}@sha256:abc", f"--x@{DIGEST}"):
            with self.subTest(image), self.assertRaises(release_image.ImageError):
                release_image.start(image, "linux/arm64")
        self.assertEqual(self.called(""), [])


class Tag(WithDocker):
    """Giving the tested image its version."""

    def test_the_tested_digest_is_tagged(self) -> None:
        """The tag is made from the digest, with no build."""
        self.assertEqual(self.run_script("tag", IMAGE, f"{NAME}:0.5.0")[0], 0)
        self.assertEqual(
            self.called("buildx imagetools create"),
            [f"buildx imagetools create --tag {NAME}:0.5.0 {IMAGE}"],
        )

    def test_a_version_that_already_holds_this_digest_is_left_alone(self) -> None:
        """Running a publish again writes nothing."""
        self.assertEqual(self.run_script("tag", IMAGE, f"{NAME}:0.5.0", FAKE_EXISTING=DIGEST)[0], 0)
        self.assertEqual(self.called("buildx imagetools create"), [])

    def test_a_published_version_never_moves(self) -> None:
        """A rebuild has another digest, for a release and for a pre-release."""
        for version in ("0.5.0", "0.5.0-rc.1"):
            with self.subTest(version):
                code, out = self.run_script("tag", IMAGE, f"{NAME}:{version}", FAKE_EXISTING=OTHER)
                self.assertEqual(code, 1)
                self.assertIn(f"already published as {OTHER}", out)
        self.assertEqual(self.called("buildx imagetools create"), [])

    def test_a_registry_that_does_not_say_the_tag_is_free_is_refused(self) -> None:
        """Only a clear "not found" for that tag lets it be written."""
        for error in (
            "ERROR: unexpected status from HEAD request: 500 Internal Server Error",
            "ERROR: failed to authorize: 403 Forbidden",
            'ERROR: exec: "docker-credential-x": executable file not found in $PATH',
            f"ERROR: {NAME}:0.4.0: not found",
        ):
            with self.subTest(error):
                code, out = self.run_script(
                    "tag", IMAGE, f"{NAME}:0.5.0", FAKE_REGISTRY_ERROR=error
                )
                self.assertEqual(code, 1)
                self.assertIn("could not tell", out)
        self.assertEqual(self.called("buildx imagetools create"), [])

    def test_a_registry_that_holds_another_digest_fails(self) -> None:
        """The release fails if the version is not the tested image."""
        code, out = self.run_script("tag", IMAGE, f"{NAME}:0.5.0", FAKE_PUBLISHED=OTHER)
        self.assertEqual(code, 1)
        self.assertIn(OTHER, out)

    def test_anything_but_one_tag_of_the_same_image_is_refused(self) -> None:
        """No tag, two tags, or another image's."""
        for target in (
            "",
            NAME,
            f"{NAME}:",
            f"{NAME}:0.5.0\n{NAME}:latest",
            "ghcr.io/example/other:0.5.0",
        ):
            with self.subTest(target):
                self.assertEqual(self.run_script("tag", IMAGE, target)[0], 1)
        self.assertEqual(self.called(""), [])


if __name__ == "__main__":
    unittest.main()
