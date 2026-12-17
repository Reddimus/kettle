#!/usr/bin/env python3
"""Exercise the hook's path classification without running the Rust gate."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent


class PreCommitTests(unittest.TestCase):
    def test_embedded_inputs_trigger_gate(self):
        paths = (
            "README.md",
            "CONTRIBUTING.md",
            "SECURITY.md",
            ".github/workflows/ci.yml",
            ".github/dependabot.yml",
            "docs/kettle.example.config",
            "docs/CONFIG.md",
            "docs/AGENT.md",
            "docs/SHELL-INTEGRATION.md",
            "docs/SETTINGS.md",
            "docs/MEDIA-PROTOCOL.md",
            "docs/INSTALL.md",
            "docs/examples/init.lua",
            "docs/licenses/tokyonight.nvim/LICENSE",
            "docs/licenses/tokyonight.nvim/README.md",
            "docs/licenses/merman/README.md",
            "docs/licenses/merman/merman-render-0.9.4/assets/zenuml/LICENSE",
            "packaging/nix/README.md",
            "packaging/linux/kettle-256.png",
            "packaging/linux/kettle-light-256.png",
            "packaging/linux/kettle.desktop",
            "packaging/linux/kettle.1",
            "packaging/macos/Info.plist",
            "packaging/windows/kettle.ico",
            "shell-integration/kettle.bash",
            "scripts/nested/with spaces/check.sh",
        )
        with tempfile.TemporaryDirectory() as raw:
            directory = Path(raw)
            shellcheck_log = directory / "shellcheck.log"
            git_stub = (
                'case " $* " in\n'
                '  *" -z "*) printf "%s\\0" "$KETTLE_TEST_PATH" ;;\n'
                '  *) printf "%s\\n" "$KETTLE_TEST_PATH" ;;\n'
                'esac'
            )
            shellcheck_stub = 'printf "%s\\n" "$@" >> "$KETTLE_SHELLCHECK_LOG"'
            for name, body in (
                ("git", git_stub),
                ("cargo", "exit 73"),
                ("shellcheck", shellcheck_stub),
            ):
                executable = directory / name
                executable.write_text("#!/bin/sh\n" + body + "\n")
                executable.chmod(0o755)
            for path in (*paths, "docs/TESTING.md", "packaging/linux/README.md", ".githooks/pre-commit"):
                with self.subTest(path=path):
                    result = subprocess.run(
                        ["bash", str(ROOT / ".githooks/pre-commit")],
                        env={
                            **os.environ,
                            "PATH": f"{directory}:{os.environ['PATH']}",
                            "KETTLE_TEST_PATH": path,
                            "KETTLE_SHELLCHECK_LOG": str(shellcheck_log),
                        },
                        capture_output=True, text=True, check=False, timeout=10,
                    )
                    self.assertEqual(result.returncode, 73 if path in paths else 0,
                                     f"incorrect gate classification for {path}: {result.stderr}")
            self.assertEqual(
                shellcheck_log.read_text().splitlines(),
                [
                    "--severity=warning",
                    "shell-integration/kettle.bash",
                    "--severity=warning",
                    "scripts/nested/with spaces/check.sh",
                    "--severity=warning",
                    ".githooks/pre-commit",
                ],
            )


if __name__ == "__main__":
    unittest.main()
