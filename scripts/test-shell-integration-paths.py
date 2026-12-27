#!/usr/bin/env python3
"""Regression tests for shell editor state and integration source paths."""

import importlib.util
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock


sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("check-shell-integration.py")
SPEC = importlib.util.spec_from_file_location("shell_check", SCRIPT)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


@unittest.skipUnless(os.name == "posix", "controlling terminals require Unix")
class CodexStartupTests(unittest.TestCase):
    def test_piped_startup_cannot_inherit_controlling_terminal(self):
        import pty

        master, slave = pty.openpty()

        # Keep stdio redirected as it would be in a shell check logged from tmux.
        probe = r"""
import fcntl
from pathlib import Path
import runpy
import sys
import tempfile
import termios

with open(sys.argv[2], "r+b", buffering=0) as terminal:
    fcntl.ioctl(terminal, termios.TIOCSCTTY, 0)
open("/dev/tty", "rb").close()

codex_run = runpy.run_path(sys.argv[1])["codex_run"]
with tempfile.TemporaryDirectory() as home:
    output, _ = codex_run(
        ["/bin/sh", "-c", 'if (: </dev/tty) 2>/dev/null; then echo inherited-tty; fi; cat'],
        Path(home), {}, "piped input\n",
    )
sys.stdout.write(output)
"""
        try:
            result = subprocess.run(
                [sys.executable, "-c", probe, str(SCRIPT), os.ttyname(slave)],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                start_new_session=True,
                timeout=30,
            )
        finally:
            os.close(slave)
            os.close(master)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual(result.stdout, "piped input\n")


@unittest.skipUnless(os.name == "posix" and shutil.which("fish"), "Unix Fish required")
class FishIntegrationPathTests(unittest.TestCase):
    def test_fish3_leaves_literal_shift_tab_unbound(self):
        executable = os.environ.get("KETTLE_FISH_37", shutil.which("fish"))
        with tempfile.TemporaryDirectory() as raw:
            integration = Path(raw) / "kettle.fish"
            source = (MODULE.INTEGRATION / "kettle.fish").read_text()
            # Exercise the 3.7 compatibility branch even on current Fish.
            integration.write_text(source.replace(
                "(string split . -- $version)", "(string split . -- 3.7.1)"
            ))
            result = MODULE.run(
                [executable, "--no-config", "--interactive", "-c", r'''
set -g TERM_PROGRAM kettle
set -g KETTLE_COMPLETION_OVERLAY 1
set -e TMUX STY
function bind
    if contains -- shift-tab $argv; and contains -- __kettle_complete_previous $argv
        printf LITERAL_SHIFT_TAB_BOUND
    end
    builtin bind $argv
end
source $argv[1]
bind --user -M default (printf '\e[Z')
''', str(integration)],
                "Fish 3.7 literal Shift-Tab compatibility", announce=False,
            )
            self.assertNotIn(b"LITERAL_SHIFT_TAB_BOUND", result,
                             "Fish 3.7 must leave ordinary shift-tab text insertable")
            self.assertIn(b"__kettle_complete_previous", result,
                          "the raw Shift-Tab sequence must remain bound")

    def test_newline_to_space_edit_invalidates_completion_cycle(self):
        result = MODULE.run(
            [
                shutil.which("fish"), "--no-config", "-c", r'''
source $argv[1] >/dev/null
set -g KETTLE_BUFFER "echo x
he"
set -g KETTLE_CALLS 0
function commandline
    switch $argv[1]
        case -b -cp
            printf '%s\n' "$KETTLE_BUFFER"
        case -C
            string length -- "$KETTLE_BUFFER"
        case -ct
            printf he
        case -rt
            set -g KETTLE_BUFFER "$argv[-1]"
    end
end
function __kettle_completion_rows
    set -g KETTLE_CALLS (math $KETTLE_CALLS + 1)
    printf 'hello\tfirst\nhelp\tsecond\n'
end
set -l step 1
__kettle_completion_cycle $step
set -g KETTLE_BUFFER 'echo x he'
__kettle_completion_cycle $step
printf 'PROVIDER_CALLS=%s;BUFFER=<%s>' $KETTLE_CALLS "$KETTLE_BUFFER"
''', str(MODULE.INTEGRATION / "kettle.fish"),
            ],
            "Fish multiline completion cycle", announce=False,
        )
        self.assertIn(b"PROVIDER_CALLS=2;BUFFER=<echo x he>", result,
                      "a newline-to-space edit must query the provider again")

    def test_interactive_default_and_vi_source_paths_with_spaces(self):
        with tempfile.TemporaryDirectory() as raw:
            for name in ("Kettle Source's $integration", "cx", "ctrl-x"):
                with self.subTest(source_directory=name):
                    integration = Path(raw) / name
                    integration.mkdir()
                    shutil.copy2(MODULE.INTEGRATION / "kettle.fish", integration / "kettle.fish")
                    with mock.patch.object(MODULE, "INTEGRATION", integration):
                        MODULE.check_fish_bindings(shutil.which("fish"))

    def test_fish_custom_mode_waits_for_prompt_sync_before_key_delivery(self):
        import select

        seen, pending = bytearray(), bytearray()
        state = {"fd": None, "watching": False, "checked": False}
        real_read, real_write, real_select = os.read, os.write, select.select

        def chunked_read(fd, size):
            if fd != state["fd"] or (not state["watching"] and not pending):
                return real_read(fd, size)
            if not pending:
                pending.extend(real_read(fd, size))
            cut = pending.find(b"\x07") if state["watching"] else -1
            take = cut + 1 if cut != -1 else len(pending)
            chunk = bytes(pending[:take])
            del pending[:take]
            if state["watching"]:
                seen.extend(chunk)
            return chunk

        def checked_write(fd, data):
            if b"set -g fish_bind_mode custom" in data:
                seen.clear()
                state["fd"] = fd
                state["watching"] = True
            elif state["watching"] and fd == state["fd"] and data == b"x":
                state["watching"] = False
                state["checked"] = True
                self.assertRegex(
                    bytes(seen),
                    rb"\x1b\]777;kettle-completion;4;sync;[0-9]+;0\x07",
                    "check_fish sent `x` before custom mode reached its next prompt",
                )
            return real_write(fd, data)

        def buffered_select(rlist, wlist, xlist, timeout):
            if pending and state["fd"] in rlist:
                return ([state["fd"]], [], [])
            return real_select(rlist, wlist, xlist, timeout)

        with (
            mock.patch.object(MODULE.os, "read", side_effect=chunked_read),
            mock.patch.object(MODULE.os, "write", side_effect=checked_write),
            mock.patch("select.select", side_effect=buffered_select),
        ):
            MODULE.check_fish_bindings(shutil.which("fish"))
        self.assertTrue(state["checked"])


@unittest.skipUnless(os.name == "posix" and shutil.which("pwsh"), "Unix pwsh required")
class PowerShellAcceptanceTests(unittest.TestCase):
    def test_markers_precede_direct_prompt_output(self):
        result = MODULE.run(
            [shutil.which("pwsh"), "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
             str(MODULE.FIXTURES / "powershell-prompt.ps1"), "-IntegrationPath",
             str(MODULE.INTEGRATION / "kettle.ps1")],
            "PowerShell direct prompt output", announce=False,
        )
        MODULE.assert_powershell_prompt_order(result)

    def test_cwd_report_without_computername(self):
        result = MODULE.run(
            [shutil.which("pwsh"), "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
             str(MODULE.FIXTURES / "powershell-cwd.ps1"), "-IntegrationPath",
             str(MODULE.INTEGRATION / "kettle.ps1")],
            "PowerShell cwd hostname", announce=False,
        )
        self.assertIn(b"KETTLE_POWERSHELL_CWD_OK", result)

    def test_incomplete_block_does_not_start_command_during_editing(self):
        self.check_command_start("")

    def test_strict_mode_still_marks_and_submits_commands(self):
        # A valid line leaves an empty parse-error array, whose missing
        # IncompleteInput property strict mode refuses to read.
        self.check_command_start("Set-StrictMode -Version Latest; $ErrorActionPreference = 'Stop'; ")

    def check_command_start(self, preamble):
        import fcntl
        import pty
        import select
        import struct
        import termios

        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))
        integration = str(MODULE.INTEGRATION / "kettle.ps1").replace("'", "''")
        process = subprocess.Popen(
            [shutil.which("pwsh"), "-NoLogo", "-NoProfile", "-NoExit", "-Command",
             preamble + "Import-Module PSReadLine; "
             "Set-PSReadLineOption -HistorySaveStyle SaveNothing -PredictionSource None "
             "-ContinuationPrompt 'KETTLE_CONT> '; "
             "[Microsoft.PowerShell.PSConsoleReadLine]::ClearHistory(); "
             f". '{integration}'; function global:prompt {{ 'KETTLE_READY> ' }}"],
            stdin=slave, stdout=slave, stderr=slave,
            env={**os.environ, "TERM": "xterm-256color"},
        )
        os.close(slave)

        def drain_until(pattern, seconds=10):
            output = b""
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                if not select.select([master], [], [], min(0.1, max(0, deadline - time.monotonic())))[0]:
                    continue
                try:
                    chunk = os.read(master, 65536)
                except OSError:
                    break
                if not chunk:
                    break
                output += chunk
                while b"\x1b[6n" in output:
                    output = output.replace(b"\x1b[6n", b"", 1)
                    os.write(master, b"\x1b[1;1R")
                if re.search(pattern, output, re.DOTALL):
                    return output
            self.fail(f"PowerShell did not reach {pattern!r}: {output[-1024:]!r}")

        try:
            drain_until(b"KETTLE_READY>", 15)
            for line in (b"if ($true) {", b"Write-Output ('KETTLE_' + 'ACCEPTED')"):
                os.write(master, line + b"\r")
                # PSReadLine repaints the previous continuation prompt as we
                # type. Only the one after Enter clears the card is fresh.
                editing = drain_until(rb"\x1b\]777;kettle-completion;4;clear;.*KETTLE_CONT>")
                self.assertNotIn(MODULE.OSC_C, editing,
                                 "incomplete input must not emit a command-start mark")
            os.write(master, b"}\r")
            submitted = drain_until(b"KETTLE_ACCEPTED.*KETTLE_READY>")
            self.assertEqual(submitted.count(MODULE.OSC_C), 1)
            # A one-line command is complete at once.
            os.write(master, b"Write-Output ('KETTLE_' + 'SINGLE')\r")
            single = drain_until(b"KETTLE_SINGLE.*KETTLE_READY>")
            self.assertEqual(single.count(MODULE.OSC_C), 1)
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
            os.close(master)


if __name__ == "__main__":
    unittest.main()
