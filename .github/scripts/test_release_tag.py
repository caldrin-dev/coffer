"""Tests for release_tag.py, in temporary git repositories."""

import contextlib
import io
import subprocess
import tempfile
import unittest
from pathlib import Path

import release_tag


class Release(unittest.TestCase):
    """A checkout that is about to be released."""

    def setUp(self) -> None:
        """Start with an empty repository."""
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.git("init", "--quiet")

    def git(self, *args: str) -> None:
        """Run git in the checkout, unsigned and under a made-up name."""
        identity = ("-c", "user.name=t", "-c", "user.email=t@example.com")
        unsigned = ("-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false")
        subprocess.run(
            ["git", *identity, *unsigned, *args],
            cwd=self.root,
            check=True,
            stdout=subprocess.DEVNULL,
        )

    def migrate(self, name: str, text: str | None) -> None:
        """Write a migration, or delete it if `text` is None."""
        path = self.root / release_tag.MIGRATIONS / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if text is None:
            path.unlink()
        else:
            path.write_text(text)

    def release(self, *tags: str) -> None:
        """Commit everything and put `tags` on it."""
        self.git("add", "--all")
        self.git("commit", "--quiet", "--allow-empty", "--message", "release")
        for tag in tags:
            self.git("tag", tag)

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


class Migrations(Release):
    """A patch against the release before it."""

    def setUp(self) -> None:
        """Release a minor with one migration."""
        super().setUp()
        self.migrate("0001_a.sql", "one")
        self.release("v0.5.0")

    def check_release(self, version: str) -> tuple[int, str]:
        """Release the checkout as `version`, then check that tag."""
        self.set_version(version)
        self.release(f"v{version}")
        return self.check(f"v{version}")

    def test_a_patch_with_the_same_migrations_passes(self) -> None:
        """Changes anywhere else are what a patch is for."""
        (self.root / "fix.rs").write_text("fixed")
        self.assertEqual(self.check_release("0.5.1")[0], 0)

    def test_a_patch_that_adds_changes_removes_or_renames_one_is_refused(self) -> None:
        """The refusal names the release compared with and the file."""
        changes = {
            "adds": [("0002_b.sql", "two")],
            "changes": [("0001_a.sql", "other")],
            "removes": [("0001_a.sql", None)],
            "renames": [("0001_a.sql", None), ("0001_b.sql", "one")],
        }
        for what, files in changes.items():
            with self.subTest(what):
                self.git("checkout", "--quiet", "--detach", "v0.5.0")
                for name, text in files:
                    self.migrate(name, text)
                code, out = self.check_release("0.5.1")
                self.git("tag", "--delete", "v0.5.1")
                self.assertEqual(code, 1)
                self.assertIn("since v0.5.0", out)
                self.assertIn(files[0][0], out)

    def test_a_refused_patch_does_not_excuse_the_next_one(self) -> None:
        """Its tag stays in git, but the comparison is still with the minor's .0."""
        self.migrate("0002_b.sql", "two")
        self.assertEqual(self.check_release("0.5.1")[0], 1)
        code, out = self.check_release("0.5.2")
        self.assertEqual(code, 1)
        self.assertIn("since v0.5.0", out)
        self.assertIn("0002_b.sql", out)

    def test_a_patch_is_compared_with_the_dot_zero_of_its_own_minor(self) -> None:
        """No other tag stands in for it: a later patch, another minor or a pre-release."""
        self.migrate("0002_b.sql", "two")
        self.release("v0.4.0", "v0.50.0", "v0.5.0-rc.1", "v0.5.9")
        self.assertEqual(self.check_release("0.5.10")[0], 1)

    def test_a_patch_without_its_dot_zero_is_refused(self) -> None:
        """A missing tag, or tags never fetched, must not let a migration through."""
        self.git("tag", "--delete", "v0.5.0")
        self.release("v0.5.1")
        code, out = self.check_release("0.5.2")
        self.assertEqual(code, 1)
        self.assertIn("there is no v0.5.0", out)

    def test_a_minor_or_major_may_migrate(self) -> None:
        """A .0 is compared with nothing."""
        self.migrate("0002_b.sql", "two")
        for version in ("0.6.0", "1.0.0"):
            with self.subTest(version):
                self.assertEqual(self.check_release(version)[0], 0)

    def test_a_patch_pre_release_is_held_to_the_rule(self) -> None:
        """It publishes an image too."""
        self.migrate("0002_b.sql", "two")
        self.assertEqual(self.check_release("0.5.1-rc.1")[0], 1)


if __name__ == "__main__":
    unittest.main()
