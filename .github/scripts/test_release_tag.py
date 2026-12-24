"""Tests for release_tag.py, in temporary directories."""

import contextlib
import io
import tempfile
import unittest
from pathlib import Path

import release_tag


class Release(unittest.TestCase):
    """A checkout that is about to be released."""

    def setUp(self) -> None:
        """Start with an empty checkout."""
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)

    def set_version(self, version: str) -> None:
        """Write a Cargo.toml with that workspace version."""
        (self.root / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')

    def check(self, tag: str) -> tuple[int, str]:
        """Run the script on `tag`; return its exit code and what it printed."""
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = release_tag.main([tag], self.root)
        return code, out.getvalue()


class Version(Release):
    """The tag against Cargo.toml."""

    def test_the_version_in_cargo_toml_passes(self) -> None:
        """A tag that names the version, a pre-release included, is released."""
        for version in ("0.5.0", "1.10.0", "0.5.0-rc.1"):
            with self.subTest(version):
                self.set_version(version)
                self.assertEqual(self.check(f"v{version}")[0], 0)

    def test_another_version_is_refused(self) -> None:
        """The refusal names both versions."""
        self.set_version("0.4.0")
        code, out = self.check("v0.5.0")
        self.assertEqual(code, 1)
        self.assertIn("::error::the tag is v0.5.0, but the version in Cargo.toml is 0.4.0", out)

    def test_a_tag_that_is_no_version_is_refused(self) -> None:
        """The workflow's `v[0-9]*` lets these through, whatever Cargo.toml says."""
        for version in ("0.5", "0.5.0.1", "00.5.0", "0.5.0+build", "0.5.0\n"):
            with self.subTest(version):
                self.set_version(version.strip())
                self.assertEqual(self.check(f"v{version}")[0], 1)

    def test_a_manifest_without_a_version_is_refused(self) -> None:
        """Nothing to compare with is a refusal, not a pass."""
        for text in ("", "[workspace.package]\n", "workspace = 1\n", "not toml"):
            with self.subTest(text):
                (self.root / "Cargo.toml").write_text(text)
                self.assertEqual(self.check("v0.5.0")[0], 1)


if __name__ == "__main__":
    unittest.main()
