"""Refuse a release tag that doesn't name the version it is put on.

The tag must be `v` and the workspace version in Cargo.toml.

Usage: release_tag.py TAG
"""

import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
NUMBER = r"(?:0|[1-9]\d*)"
TAG = re.compile(rf"v{NUMBER}\.{NUMBER}\.{NUMBER}(?:-[0-9A-Za-z.-]+)?", re.ASCII)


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


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    """Check the tag on the command line; return the exit code."""
    parser = argparse.ArgumentParser(description="Refuse a tag that must not be released.")
    parser.add_argument("tag")
    tag = parser.parse_args(argv).tag
    try:
        check_version(tag, (root / "Cargo.toml").read_text(encoding="utf-8"))
    except RefusedError as err:
        print(f"::error::{err}")
        return 1
    print(f"{tag} can be released.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
