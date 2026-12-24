"""Tests for how release.yml wires its jobs, which only a real tag runs.

The scripts' tests run on the runner's own Python, which has no YAML parser among the
pinned tools, so this reads the workflow by its indentation: jobs at two spaces, their
keys at four. A `needs` written another way than a name or a `[list]` fails here.
"""

import re
import unittest
from pathlib import Path

WORKFLOW = Path(__file__).resolve().parent.parent / "workflows" / "release.yml"
DIGEST = "${{ needs.build.outputs.digest }}"


def read_jobs(text: str) -> dict[str, str]:
    """Return each job's lines, without comments, by its name."""
    lines = [line for line in text.splitlines() if not line.lstrip().startswith("#")]
    body = "\n".join(lines).split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([A-Za-z0-9_-]+):\n", body, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2], strict=True))


def needs(job: str) -> set[str]:
    """Return the jobs `job` waits for."""
    match = re.search(r"^    needs:(.*)$", job, flags=re.MULTILINE)
    if not match:
        return set()
    names = re.fullmatch(r" ([\w-]+)| \[([\w-]+(?:, [\w-]+)*)\]", match[1])
    if not names:
        msg = f"unreadable needs: {match[1]!r}"
        raise ValueError(msg)
    return set((names[1] or names[2]).split(", "))


class Wiring(unittest.TestCase):
    """The order of the release's jobs and the image they pass on."""

    def setUp(self) -> None:
        """Read the workflow."""
        self.jobs = read_jobs(WORKFLOW.read_text(encoding="utf-8"))

    def waits_for(self, name: str) -> set[str]:
        """Return the jobs that `name` waits for, directly or through another."""
        direct = needs(self.jobs[name])
        return direct.union(*(self.waits_for(other) for other in direct))

    def test_publish_waits_for_the_starts_and_the_starts_for_the_build(self) -> None:
        """Nothing gets a version before it was started."""
        self.assertIn("starts", needs(self.jobs["publish"]))
        self.assertIn("build", needs(self.jobs["starts"]))
        self.assertLessEqual({"crate-age", "ci"}, needs(self.jobs["build"]))

    def test_every_job_waits_for_the_checks_of_the_tag(self) -> None:
        """No job has a condition that would run it whatever those checks did."""
        self.assertIn("release_tag.py", self.jobs["on-main"])
        self.assertIn("merge-base --is-ancestor", self.jobs["on-main"])
        for name, job in self.jobs.items():
            with self.subTest(name):
                if name != "on-main":
                    self.assertIn("on-main", self.waits_for(name))
                self.assertNotRegex(job, r"(?m)^    if:")

    def test_both_architectures_are_built_and_started(self) -> None:
        """Each is started on a runner of its own kind."""
        built = re.search(r"platforms: (\S+)", self.jobs["build"])[1]
        self.assertEqual(set(built.split(",")), {"linux/amd64", "linux/arm64"})
        matrix = re.findall(r"- platform: (\S+)\n\s+runner: (\S+)", self.jobs["starts"])
        self.assertEqual(
            dict(matrix),
            {"linux/amd64": "ubuntu-24.04", "linux/arm64": "ubuntu-24.04-arm"},
        )

    def test_the_built_digest_is_what_is_started_attested_and_tagged(self) -> None:
        """There is one build, and the later jobs take its digest."""
        self.assertIn("digest: ${{ steps.build.outputs.digest }}", self.jobs["build"])
        builds = [job.count("docker/build-push-action@") for job in self.jobs.values()]
        self.assertEqual(sum(builds), 1)
        starts, publish = self.jobs["starts"], self.jobs["publish"]
        self.assertIn(f"IMAGE: ghcr.io/${{{{ github.repository }}}}@{DIGEST}", starts)
        self.assertIn('release_image.py start "$IMAGE"', starts)
        self.assertIn(f"subject-digest: {DIGEST}", publish)
        self.assertIn(f"DIGEST: {DIGEST}", publish)
        self.assertIn('release_image.py tag "$IMAGE@$DIGEST" "$TAG"', publish)

    def test_the_crate_age_check_has_no_base(self) -> None:
        """An earlier tag may never have been released."""
        self.assertIn("crate_age.py --no-base", self.jobs["crate-age"])
        self.assertNotIn("--base", self.jobs["crate-age"])


if __name__ == "__main__":
    unittest.main()
