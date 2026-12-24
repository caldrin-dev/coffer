"""Start a release's image as its users will, then give that same image its version.

Both commands take the image by digest only, `name@sha256:...`, so what `start` ran is
what `tag` publishes: nothing is rebuilt, and no tag can move in between.

`start` runs the image for one platform the way docs/container.md says to: its own
user, a read-only root filesystem, no capabilities and a new named volume. It passes
once `coffer healthcheck` has passed several times in a row inside the container,
which needs a database the server made and can read, and the container is then still
running and was never restarted. The container and its volume are removed either way.

`tag` points a tag at the image and checks that the registry answers with the digest
that was tested. A tag never moves: one that holds another digest is refused, as is a
registry that answers neither with a digest nor that there is no such tag. The check
and the write are two requests, so the workflow runs one publish of a tag at a time.

Usage: release_image.py start IMAGE@DIGEST --platform linux/ARCH
       release_image.py tag IMAGE@DIGEST TAG
"""

import argparse
import re
import subprocess
import sys
import time
import uuid

BY_DIGEST = re.compile(r"[a-z0-9][a-z0-9./_-]*@(sha256:[0-9a-f]{64})", re.ASCII)
USER = "65532:65532"
ATTEMPTS = 60
INTERVAL = 1.0
# Passing health checks in a row, INTERVAL apart, before the server counts as up.
HEALTHY_PROBES = 5
# For any one docker command; pulling the image is the longest.
TIMEOUT = 300


class ImageError(Exception):
    """The image must not be published."""


def docker(*args: str) -> str:
    """Run docker and return what it printed; its errors go to the log."""
    try:
        done = subprocess.run(
            ["docker", *args], check=True, stdout=subprocess.PIPE, text=True, timeout=TIMEOUT
        )
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as err:
        msg = f"docker {args[0]} failed: {err}"
        raise ImageError(msg) from err
    return done.stdout.strip()


def digest_of(image: str) -> str:
    """Return the digest `image` is named by, refusing a name that can move."""
    match = BY_DIGEST.fullmatch(image)
    if not match:
        msg = f"{image!r} is not an image by digest (name@sha256:...)"
        raise ImageError(msg)
    return match[1]


def require_running(name: str) -> None:
    """Fail if the container has stopped, or was ever restarted."""
    state = docker("container", "inspect", "--format", "{{.State.Running}} {{.RestartCount}}", name)
    if state != "true 0":
        msg = f"the server exited instead of serving (running and restarts: {state})"
        raise ImageError(msg)


def wait_healthy(name: str) -> None:
    """Return once the server in the container stays healthy; fail if it exits or never does."""
    passed = 0
    for _ in range(ATTEMPTS):
        require_running(name)
        probe = subprocess.run(
            ["docker", "exec", name, "/coffer", "healthcheck"],
            check=False,
            capture_output=True,
            timeout=TIMEOUT,
        )
        passed = passed + 1 if probe.returncode == 0 else 0
        if passed == HEALTHY_PROBES:
            require_running(name)
            return
        time.sleep(INTERVAL)
    msg = f"the server was not healthy {HEALTHY_PROBES} times in a row in {ATTEMPTS} attempts"
    raise ImageError(msg)


def start(image: str, platform: str) -> None:
    """Start `image` on a new database and wait until it is healthy."""
    digest_of(image)
    docker("pull", "--quiet", "--platform", platform, image)
    found = docker(
        "image", "inspect", "--format", "{{.Os}}/{{.Architecture}} {{.Config.User}}", image
    )
    if found != f"{platform} {USER}":
        msg = f"expected an image for {platform} that runs as {USER}, got {found!r}"
        raise ImageError(msg)
    name = f"coffer-release-{uuid.uuid4().hex}"
    try:
        docker(
            "run", "--detach", "--pull", "never", "--platform", platform, "--name", name,
            "--read-only", "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
            "--volume", f"{name}:/data",
            "--env", "COFFER_PUBLIC_URL=https://coffer.example.com",
            image,
        )  # fmt: skip
        try:
            wait_healthy(name)
        except ImageError:
            subprocess.run(["docker", "logs", name], check=False, timeout=TIMEOUT)
            raise
    finally:
        for leftover in (["rm", "--force", name], ["volume", "rm", "--force", name]):
            subprocess.run(["docker", *leftover], check=False, timeout=TIMEOUT)


def digest_at(target: str) -> str | None:
    """Return the digest the registry holds for the tag `target`, or None if it has no such tag.

    Any other answer is a failure: it does not show that the tag is free.
    """
    done = subprocess.run(
        ["docker", "buildx", "imagetools", "inspect", "--format", "{{.Manifest.Digest}}", target],
        check=False,
        capture_output=True,
        text=True,
        timeout=TIMEOUT,
    )
    found = done.stdout.strip()
    if done.returncode == 0 and re.fullmatch(r"sha256:[0-9a-f]{64}", found):
        return found
    error = done.stderr.strip()
    if done.returncode != 0 and error == f"ERROR: {target}: not found":
        return None
    msg = f"could not tell what {target} holds: exit {done.returncode}, {error or found!r}"
    raise ImageError(msg)


def tag(image: str, target: str) -> None:
    """Point `target`, a full `name:tag`, at `image` and check what the registry then holds."""
    digest = digest_of(image)
    name = image.removesuffix(f"@{digest}")
    if not re.fullmatch(rf"{re.escape(name)}:[0-9A-Za-z][0-9A-Za-z._-]*", target, re.ASCII):
        msg = f"{target!r} is not one tag of {name}"
        raise ImageError(msg)
    existing = digest_at(target)
    if existing == digest:
        return
    if existing is not None:
        msg = (
            f"{target} is already published as {existing}, and a version never moves to "
            f"another image ({digest}). Release a new version instead."
        )
        raise ImageError(msg)
    # From a single image index, this copies the index as it is, so its digest stays.
    docker("buildx", "imagetools", "create", "--tag", target, image)
    published = digest_at(target)
    if published != digest:
        msg = f"{target} is {published}, not the tested {digest}"
        raise ImageError(msg)


def main(argv: list[str] | None = None) -> int:
    """Run the command on the command line; return the exit code."""
    parser = argparse.ArgumentParser(description="Start or tag a release's image.")
    commands = parser.add_subparsers(dest="command", required=True)
    starting = commands.add_parser("start")
    starting.add_argument("image")
    starting.add_argument("--platform", required=True)
    tagging = commands.add_parser("tag")
    tagging.add_argument("image")
    tagging.add_argument("target")
    args = parser.parse_args(argv)
    try:
        if args.command == "start":
            start(args.image, args.platform)
            print(f"{args.image} starts on {args.platform}.")
        else:
            tag(args.image, args.target)
            print(f"{args.target} is {args.image}.")
    except (ImageError, subprocess.TimeoutExpired) as err:
        print(f"::error::{err}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
