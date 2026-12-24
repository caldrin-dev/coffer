"""Refuse a release tag that names another version, or a patch that migrates the database.

The tag must be `v` and the workspace version in Cargo.toml. A patch, vX.Y.Z with Z above
0, must also hold the same files in crates/store/migrations as vX.Y.0, so a deployer can
take any patch of a minor without a migration. No later tag is compared with: a refused
tag stays in git, and would excuse the next patch. A patch without the vX.Y.0 tag is
refused, which also catches a checkout without its tags. vX.Y.0 may migrate. Run it on a
checkout of the tag with every tag fetched.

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


def check_migrations(tag: str, root: Path) -> None:
    """Refuse a patch `tag` whose migrations differ from those of its minor's `.0`."""
    major, minor, patch, _ = TAG.fullmatch(tag).groups()
    if patch == "0":
        return
    base = f"v{major}.{minor}.0"
    if base not in git(root, "tag", "--list").splitlines():
        msg = f"{tag} is a patch, but there is no {base} to compare its migrations with"
        raise RefusedError(msg)
    changed = git(
        root, "diff", "--name-only", "--no-renames", f"refs/tags/{base}", "HEAD",
        "--", MIGRATIONS,
    ).splitlines()  # fmt: skip
    if changed:
        msg = (
            f"{tag} is a patch but changes migrations since {base}, so it must be "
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
