#!/usr/bin/env python3
"""Compile every ```mermaid block in tracked Markdown, so a broken diagram
fails here instead of rendering as an error box on GitHub.

A diagram that does not parse is worse than no diagram: GitHub replaces it with
a red "Unable to render rich display" panel, which reads as a broken document
rather than a broken snippet.

Two mermaid syntax traps this catches:

* `;` separates statements in a sequence diagram, so a literal semicolon in
  message text (`OSC 133;A`) truncates the line. Write `#59;` instead.
* Quotes inside a node label must be `&quot;`, not `\\"`.

Requires the mermaid CLI and a Chrome/Chromium for it to render in. Without
either, this SKIPS rather than fails: it is a documentation gate, and a
contributor with no Node toolchain should still be able to run the suite.
Set `KETTLE_MERMAID_REQUIRED=1` to turn a skip into a failure, which is what
CI does so the gate cannot quietly stop running.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

MERMAID_CLI = "@mermaid-js/mermaid-cli@11.17.1"

# Where a Chrome that mermaid-cli can drive usually lives. `find_chrome` tries
# these after PUPPETEER_EXECUTABLE_PATH and CHROME_PATH, so the gate works on a
# developer machine that never ran `puppeteer browsers install`.
CHROME_CANDIDATES = (
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/snap/bin/chromium",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
)


# Match the CLI's line-oriented Markdown fences without counting inline examples.
FENCE = re.compile(r"^[ \t]*(```|:::)mermaid[ \t]*$", re.M)
BLOCK = re.compile(FENCE.pattern + r"\n.*?^[ \t]*\1[ \t]*$", re.M | re.S)


def tracked_markdown() -> list[Path]:
    out = subprocess.run(
        ["git", "ls-files", "-z", "*.md"], capture_output=True, text=True, check=True
    ).stdout.rstrip("\0").split("\0")
    return [Path(p) for p in out if p]


def find_chrome() -> str | None:
    env = os.environ.get("PUPPETEER_EXECUTABLE_PATH") or os.environ.get(
        "CHROME_PATH"
    )
    if env and Path(env).exists():
        return env
    for candidate in CHROME_CANDIDATES:
        if Path(candidate).exists():
            return candidate
    return shutil.which("google-chrome") or shutil.which("chromium")


def skip_or_fail(reason: str) -> int:
    required = os.environ.get("KETTLE_MERMAID_REQUIRED") == "1"
    stream = sys.stderr if required else sys.stdout
    print(f"mermaid check: {'FAILED' if required else 'skipped'} — {reason}", file=stream)
    return 1 if required else 0


LAUNCH_ATTEMPTS = 3


def is_launch_failure(output: str) -> bool:
    # The parser can quote arbitrary lines of the diagram after the first error.
    error = re.search(r"^\w*Error: .*", output, re.M)
    if error and error[0].startswith("Error: Failed to launch the browser process"):
        return True
    return re.search(r"^ +at (?:async )?ChromeLauncher\.launch \(", output, re.M) is not None


def render(blocks: list[str], chrome: str) -> str | None:
    for attempt in range(LAUNCH_ATTEMPTS):
        # Neither a locked profile nor partial output should survive a retry.
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder / "input.md").write_text("\n\n".join(blocks) + "\n", encoding="utf-8")
            config = {
                "executablePath": chrome,
                "headless": True,
                "args": [
                    "--no-sandbox",
                    "--disable-gpu",
                    "--disable-dev-shm-usage",
                    f"--user-data-dir={folder / 'profile'}",
                ],
            }
            (folder / "browser.json").write_text(json.dumps(config), encoding="utf-8")
            result = subprocess.run(
                [
                    "npx", "--yes", MERMAID_CLI, "-i", "input.md", "-o", "chart.svg",
                    "-j", "2", "-p", "browser.json", "-q",
                ],
                capture_output=True,
                text=True,
                cwd=folder,
            )
            if result.returncode == 0:
                # The CLI also succeeds when it silently skips a fence.
                for index in range(1, len(blocks) + 1):
                    chart = folder / f"chart-{index}.svg"
                    if not chart.is_file() or not chart.stat().st_size:
                        return f"Missing diagram {index} of {len(blocks)}"
                return None
            error = (result.stderr + result.stdout).strip() or f"Exit {result.returncode}"
            if not is_launch_failure(error) or attempt + 1 == LAUNCH_ATTEMPTS:
                return error
        time.sleep(2 ** (attempt + 1))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--list", action="store_true", help="list files with diagrams and exit"
    )
    args = parser.parse_args()

    files = {}
    for source in tracked_markdown():
        text = source.read_text(encoding="utf-8")
        count = len(FENCE.findall(text))
        if count:
            # A closing fence in another document must not complete this one.
            blocks = [match[0] for match in BLOCK.finditer(text)]
            if len(blocks) != count:
                print(f"Unclosed Mermaid block in {source}", file=sys.stderr)
                return 1
            files[source] = blocks
    blocks = [block for group in files.values() for block in group]
    print(f"mermaid check: {len(blocks)} block(s) across {len(files)} file(s)")
    if args.list:
        for source, group in files.items():
            print(f"  {source}  ({len(group)})")
        return 0
    if not files:
        return 0

    if shutil.which("npx") is None:
        return skip_or_fail("npx not found")
    chrome = find_chrome()
    if chrome is None:
        return skip_or_fail("no Chrome/Chromium found for mermaid-cli")

    error = render(blocks, chrome)
    if error is None:
        for source in files:
            print(f"  ok   {source}")
        return 0
    if is_launch_failure(error):
        print("\n".join(error.splitlines()[-15:]), file=sys.stderr)
        return skip_or_fail(
            f"mermaid-cli could not launch {chrome} in {LAUNCH_ATTEMPTS} attempts"
        )

    # Keep the batch failure even if an individual run fails to launch.
    print(error, file=sys.stderr)
    for source, group in files.items():
        detail = render(group, chrome) if len(files) > 1 else error
        if detail:
            if is_launch_failure(detail):
                break
            print(f"  FAIL {source}")
            if len(files) > 1:
                print(f"\n--- {source} ---\n{detail}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
