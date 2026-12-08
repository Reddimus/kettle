"""Check workflow time budgets and concurrency."""

import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github/workflows"
PLATFORMS = {"Linux": "ubuntu-latest", "Windows": "windows-latest", "macOS": "macos-latest"}


def top_level_value(source: str, key: str) -> str | None:
    match = re.search(rf"(?ms)^{key}:[ \t]*(.*?)(?=^[^\s#]|\Z)", source)
    return match[1] if match else None


class WorkflowTests(unittest.TestCase):
    def test_build_timeouts_match_testing_guide(self):
        jobs = top_level_value((WORKFLOWS / "ci.yml").read_text(encoding="utf-8"), "jobs")
        self.assertIsNotNone(jobs, "missing CI jobs")
        build = re.search(r"(?ms)^  build:\n(.*?)(?=^  \S|\Z)", jobs)
        self.assertIsNotNone(build, "missing CI build job")
        timeout = re.search(r"(?m)^    timeout-minutes: \$\{\{ (.+) \}\}$", build[1])
        self.assertIsNotNone(timeout, "missing build timeout expression")
        *conditions, fallback = timeout[1].split(" || ")
        actual = dict.fromkeys(PLATFORMS.values(), int(fallback))
        for condition in reversed(conditions):
            match = re.fullmatch(r"matrix\.os == '([^']+)' && (\d+)", condition)
            self.assertIsNotNone(match, f"unrecognized timeout condition: {condition}")
            self.assertIn(match[1], actual)
            actual[match[1]] = int(match[2])

        guide = (ROOT / "docs/testing/ci.md").read_text(encoding="utf-8")
        documented = re.search(
            r"The `build` job allows ([^.]+)\.", " ".join(guide.split()),
        )
        self.assertIsNotNone(documented, "missing build timeout sentence in docs/testing/ci.md")
        expected = {
            PLATFORMS[platform]: int(minutes)
            for minutes, platforms in re.findall(
                r"(\d+) minutes on (Linux(?: and Windows)?|Windows|macOS)", documented[1]
            )
            for platform in platforms.split(" and ")
        }
        self.assertEqual(actual, expected)

    def test_scheduled_and_manual_workflows_use_event_concurrency(self):
        # Existing shared groups. Release serializes publishers on the same ref,
        # UI qualification is manual-only, and the other checks supersede runs.
        shared_groups = {
            "release.yml": ("release-${{ github.ref }}", "false"),
            "ui-qualification.yml": ("ui-qualification-${{ github.ref }}", "false"),
            "deny.yml": ("${{ github.workflow }}-${{ github.ref }}", "true"),
            "shear.yml": ("${{ github.workflow }}-${{ github.ref }}", "true"),
            "linux-audio.yml": ("linux-audio-${{ github.ref }}", "true"),
            "native-window.yml": ("native-window-${{ github.ref }}", "true"),
        }
        for workflow in sorted(WORKFLOWS.glob("*.y*ml")):
            source = workflow.read_text(encoding="utf-8")
            events = top_level_value(source, "on")
            if events is None:
                continue
            inline_events = events.partition("\n")[0].split("#", 1)[0]
            event_names = re.findall(r"\w+", inline_events)
            event_names.extend(re.findall(r"(?m)^  (?:- )?(\w+)(?=[:\s]|$)", events))
            if not {"schedule", "workflow_dispatch"}.intersection(event_names):
                continue
            concurrency = top_level_value(source, "concurrency")
            if concurrency is None:
                continue

            fields = dict(re.findall(r"(?m)^  (group|cancel-in-progress):[ \t]*(.+)$", concurrency))
            group = fields.get("group", concurrency.split("\n", 1)[0]).strip()
            cancel = fields.get("cancel-in-progress", "").strip().split(" #", 1)[0].rstrip()
            if (group, cancel) == shared_groups.get(workflow.name):
                continue
            with self.subTest(workflow=workflow.name):
                self.assertIn("github.event_name", group)
                self.assertNotEqual(cancel.lower(), "true")


if __name__ == "__main__":
    unittest.main()
