"""Refuse a release tag that names another version, or a patch that migrates the database.

The tag must be `v` and the workspace version in Cargo.toml. A patch, vX.Y.Z with Z above
0, must also hold the same files in crates/store/migrations as the newest earlier release
of its minor, so a deployer can take patches without a migration. A patch with no earlier
release to compare with is refused, which also catches a checkout without its tags.
vX.Y.0 may migrate. Run it on a checkout of the tag with every tag fetched.

Usage: release_tag.py TAG
"""

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
MIGRATIONS = "crates/store/migrations"
NUMBER = r"(0|[1-9]\d*)"
TAG = re.compile(rf"v{NUMBER}\.{NUMBER}\.{NUMBER}(-[0-9A-Za-z.-]+)?", re.ASCII)


class RefusedError(Exception):
    """The tag must not be released."""


def check_version(tag: str, manifest: str) -> None:
    """Refuse `tag` unless it is the workspace version of the Cargo.toml text `manifest`."""
    if not TAG.fullmatch(tag):
        msg = f"{tag!r} is not a release tag: it must be vX.Y.Z"
        raise RefusedError(msg)
    try:
        version = tomllib.loads(manifest)["workspace"]["package"]["version"]
    except (tomllib.TOMLDecodeError, KeyError, TypeError) as err:
        msg = "Cargo.toml has no readable workspace.package.version"
        raise RefusedError(msg) from err
    if tag != f"v{version}":
        msg = f"the tag is {tag}, but the version in Cargo.toml is {version}"
        raise RefusedError(msg)


def git(root: Path, *args: str) -> str:
    """Return what git prints; its errors go to the log."""
    return subprocess.run(
        ["git", *args], cwd=root, check=True, stdout=subprocess.PIPE, text=True
    ).stdout


def earlier_release(tag: str, tags: list[str]) -> str | None:
    """Return the newest release in `tags` of the same minor as `tag`, before it.

    Pre-releases are not compared with: each was itself held to the release before it.
    """
    major, minor, patch, _ = TAG.fullmatch(tag).groups()
    earlier = [
        int(match[3])
        for match in map(TAG.fullmatch, tags)
        if match
        and match[4] is None
        and (match[1], match[2]) == (major, minor)
        and int(match[3]) < int(patch)
    ]
    return f"v{major}.{minor}.{max(earlier)}" if earlier else None


def check_migrations(tag: str, root: Path) -> None:
    """Refuse a patch `tag` whose migrations differ from the release before it."""
    if TAG.fullmatch(tag)[3] == "0":
        return
    previous = earlier_release(tag, git(root, "tag", "--list").splitlines())
    if previous is None:
        msg = f"{tag} is a patch, but no earlier release of its minor was found to compare with"
        raise RefusedError(msg)
    changed = git(
        root, "diff", "--name-only", "--no-renames", f"refs/tags/{previous}", "HEAD",
        "--", MIGRATIONS,
    ).splitlines()  # fmt: skip
    if changed:
        msg = (
            f"{tag} is a patch but changes migrations since {previous}, so it must be "
            f"a minor release: {', '.join(changed)}"
        )
        raise RefusedError(msg)


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    """Check the tag on the command line; return the exit code."""
    parser = argparse.ArgumentParser(description="Refuse a tag that must not be released.")
    parser.add_argument("tag")
    tag = parser.parse_args(argv).tag
    try:
        check_version(tag, (root / "Cargo.toml").read_text(encoding="utf-8"))
        check_migrations(tag, root)
    except (RefusedError, subprocess.CalledProcessError) as err:
        print(f"::error::{err}")
        return 1
    print(f"{tag} can be released.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
