#!/usr/bin/env python3
"""Execute Kettle's shell snippets in the native interpreters that expose regressions."""

from __future__ import annotations

import argparse
import getpass
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tempfile
import time
from urllib.parse import quote


ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "scripts" / "fixtures" / "shell-integration"
INTEGRATION = ROOT / "shell-integration"
OSC_A = b"\x1b]133;A;kettle=0\x07"
OSC_B = b"\x1b]133;B\x07"
OSC_C = b"\x1b]133;C\x07"
OSC_D_1 = b"\x1b]133;D;1\x07"
COMPLETION_SAMPLE = "abc\U0001FAD6def"
COMPLETION_ENCODED = b"abc%F0%9F%AB%96"
COMPLETION_LONG_SAMPLE = "caf\u00e9-m\u00fcnchen-\u00fcber.txt"
COMPLETION_LONG_ENCODED = quote(COMPLETION_LONG_SAMPLE, safe="/:_.~-").encode("ascii")


def run(
    command: list[str],
    label: str,
    announce: bool = True,
    environment: dict[str, str] | None = None,
    timeout: float | None = None,
) -> bytes:
    process_environment = os.environ.copy()
    if environment is not None:
        process_environment.update(environment)
    result = subprocess.run(
        command,
        cwd=ROOT,
        env=process_environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=False,
        timeout=timeout,
    )
    if result.returncode != 0:
        output = result.stdout.decode("utf-8", errors="replace")
        raise RuntimeError(f"{label} failed with exit {result.returncode}:\n{output}")
    # `announce=False` for a check whose assertions run in THIS file after the
    # subprocess returns. The other fixtures assert internally and exit nonzero,
    # so a clean exit really is a pass for them; printing PASS here for a check
    # that has not been verified yet would announce success before doing any.
    if announce:
        print(f"{label}: PASS")
    return result.stdout


def assert_completion_field(
    output: bytes, label: str, expected: bytes = COMPLETION_ENCODED
) -> None:
    begin = b"KETTLE_COMPLETION_BEGIN"
    end = b"KETTLE_COMPLETION_END"
    if begin not in output or end not in output:
        raise RuntimeError(f"{label} omitted its completion sentinels: {output!r}")
    encoded = output.split(begin, 1)[1].split(end, 1)[0]
    if encoded != expected:
        raise RuntimeError(
            f"{label} cut a UTF-8 completion boundary: "
            f"expected {expected!r}, got {encoded!r}"
        )


def check_no_inline_completion_fallbacks() -> None:
    fish_source = (INTEGRATION / "kettle.fish").read_text(encoding="utf-8")
    if "commandline -f complete" in fish_source:
        raise RuntimeError(
            "Fish completion can re-query through its inline stock pager"
        )
    if re.search(r"(?m)^function __kettle_completion_emit$", fish_source):
        raise RuntimeError(
            "Fish exposes a publisher that advances requests for keys Kettle does not own"
        )

    source = (INTEGRATION / "kettle.ps1").read_text(encoding="utf-8")
    forbidden = (
        "[Microsoft.PowerShell.PSConsoleReadLine]::TabCompleteNext()",
        "[Microsoft.PowerShell.PSConsoleReadLine]::TabCompletePrevious()",
    )
    present = [call for call in forbidden if call in source]
    if present:
        raise RuntimeError(
            "PowerShell completion can fall back to inline PSReadLine UI: "
            + ", ".join(present)
        )
    required_handlers = (
        "function global:__kettle_completion_handle_next",
        "function global:__kettle_completion_handle_previous",
        "-BriefDescription KettleCompleteNext",
        "-BriefDescription KettleCompletePrevious",
        "__kettle_completion_handle_next",
        "__kettle_completion_handle_previous",
    )
    missing = [handler for handler in required_handlers if handler not in source]
    if missing:
        raise RuntimeError(
            "PowerShell bindings bypass their detached-only failure handlers: "
            + ", ".join(missing)
        )
    print("Detached-only completion source guard: PASS")


def check_zsh(executable: str) -> None:
    check_correlation_binding_ownership(executable, "zsh")
    check_correlation_rescan_skips_unchanged_bindings(executable, "zsh")
    selection = run(
        [executable, "-f", str(FIXTURES / "zsh-completion-selection.zsh"),
         str(INTEGRATION / "kettle.zsh")],
        "zsh skipped completion selection fixture",
    )
    if b"KETTLE_ZSH_SELECTION_OK" not in selection:
        raise RuntimeError("zsh selection fixture omitted its success sentinel")
    prompt_output = run(
        [
            executable,
            "-f",
            "-i",
            str(FIXTURES / "zsh-prompt.zsh"),
            str(INTEGRATION / "kettle.zsh"),
        ],
        "zsh -f interactive prompt fixture",
    )
    begin = b"KETTLE_ZSH_RENDER_BEGIN"
    end = b"KETTLE_ZSH_RENDER_END"
    if begin not in prompt_output or end not in prompt_output:
        raise RuntimeError("zsh fixture omitted its rendered-prompt sentinels")
    rendered = prompt_output.split(begin, 1)[1].split(end, 1)[0]
    # Interactive zsh runs preexec before each fixture command, including the
    # two print commands around the prompt. Remove those legitimate C marks.
    rendered = rendered.replace(b"\x1b]133;C\x07", b"")
    expected = b"USER> " + OSC_B
    if rendered != expected:
        raise RuntimeError(
            "zsh rendered prompt did not contain exactly one real OSC 133;B "
            f"after the user prompt: {rendered!r}"
        )

    hook_output = run(
        [
            executable,
            "-f",
            str(FIXTURES / "zsh-hooks.zsh"),
            str(INTEGRATION / "kettle.zsh"),
        ],
        "zsh -f hook-preservation and re-source fixture",
    )
    if b"KETTLE_ZSH_HOOKS_OK" not in hook_output:
        raise RuntimeError("zsh hook fixture omitted its success sentinel")

    completion = run(
        [
            executable,
            "-f",
            "-c",
            'source "$1" >/dev/null; print -rn KETTLE_COMPLETION_BEGIN; '
            '__kettle_completion_encode "$2" 7; print -rn KETTLE_COMPLETION_END',
            "kettle-completion-check",
            str(INTEGRATION / "kettle.zsh"),
            COMPLETION_SAMPLE,
        ],
        "zsh Unicode completion field fixture",
        announce=False,
    )
    assert_completion_field(completion, "zsh Unicode completion field fixture")
    print("zsh Unicode completion field fixture: PASS")

    # Exercise the maximum displayed list with maximum field sizes. An encoder
    # that forks `$(printf ...)` per byte turns this bounded 20 KiB payload
    # into tens of thousands of subshells and multi-second Tab presses.
    rows = []
    for index in range(64):
        rows.extend((f"item-{index:02d}-" + "x" * 56, "y" * 256))
    started = time.monotonic()
    maximum = run(
        [
            executable,
            "-f",
            "-c",
            'source "$1" >/dev/null; shift; '
            "kettle_completion_show completion perf 63 \"$@\"",
            "kettle-completion-maximum",
            str(INTEGRATION / "kettle.zsh"),
            *rows,
        ],
        "zsh maximum completion payload fixture",
        announce=False,
    )
    elapsed = time.monotonic() - started
    sequences = re.findall(rb"\x1b\]777;kettle-completion;[^\x07]*\x07", maximum)
    if not sequences or b";completion;63;perf;" not in sequences[-1]:
        raise RuntimeError(f"zsh maximum payload was malformed: {sequences[-1:]!r}")
    fields = sequences[-1][2:-1].split(b";")
    if len(fields) != 8 + 64 * 2:
        raise RuntimeError(
            f"zsh maximum payload kept {(len(fields) - 8) // 2} rows instead of 64"
        )
    if elapsed > 15.0:
        raise RuntimeError(
            f"zsh maximum payload took {elapsed:.2f}s; encoding likely forks per byte"
        )
    print(f"zsh maximum completion payload fixture: PASS ({elapsed:.2f}s)")


def check_correlation_binding_ownership(
    executable: str, shell: str, lookalike: bool = False
) -> None:
    """An integration must refuse its new capability rather than replace owner keys."""
    integration = str(INTEGRATION / ("kettle." + shell))
    if (
        lookalike
        and shell == "bash"
        and b"version 3.2"
        in run([executable, "--version"], "Bash version", announce=False)
    ):
        print("Bash 3.2 bind -x inspection: SKIP (unsupported; legacy refusal checked)")
        return
    if shell == "bash":
        program = r"""
PS1=''
bind -m emacs-standard '"\C-x\C-k":"owner"'
source "$1"
[[ $__kettle_correlation_enabled == 0 ]] || exit 1
case "$(bind -m emacs-standard -s)" in *'"\C-x\C-k": "owner"'*) ;; *) exit 2;; esac
"""
        if lookalike:
            program = r"""
PS1=''
bind -m emacs-standard -x '"\C-x\C-k":__kettle_correlation_arm; printf owner'
source "$1"
[[ $__kettle_correlation_enabled == 0 ]] || exit 1
case "$(bind -m emacs-standard -X)" in *'"__kettle_correlation_arm; printf owner"'*) ;; *) exit 2;; esac
"""
        command = [
            executable,
            "--noprofile",
            "--norc",
            "-ic",
            program,
            "fixture",
            integration,
        ]
    elif shell == "zsh":
        program = r"""
PROMPT=''
bindkey -M emacs $'\C-xh' self-insert
source "$1"
(( __kettle_correlation_enabled == 0 )) || exit 1
[[ $(bindkey -M emacs $'\C-xh') == *self-insert ]] || exit 2
"""
        if lookalike:
            program = program.replace("self-insert", "__kettle_correlation_owner")
        command = [executable, "-f", "-i", "-c", program, "fixture", integration]
    elif shell == "fish":
        program = r"""
bind \cxh self-insert
source $argv[1]
test $__kettle_correlation_enabled -eq 0; or exit 1
string match --quiet '*self-insert*' -- (bind \cxh); or exit 2
"""
        if lookalike:
            program = program.replace(
                "bind \\cxh self-insert",
                "bind \\cxh 'echo owner; __kettle_correlation_begin'",
            ).replace("*self-insert*", "*echo owner*")
        command = [
            executable,
            "--no-config",
            "--interactive",
            "-c",
            program,
            integration,
        ]
    else:
        program = r"""
$ErrorActionPreference='Stop'
Import-Module PSReadLine
Set-PSReadLineKeyHandler -Key Enter -Function AcceptLine
Set-PSReadLineKeyHandler -Chord 'Ctrl+x,g' -BriefDescription OwnerKey -ScriptBlock { }
. $args[0]
if ($global:__kettle_correlation_enabled) { throw 'owner key was replaced' }
$key = Get-PSReadLineKeyHandler -Bound | Where-Object { $_.Key -eq 'Ctrl+x,g' }
if ($key.Function -ne 'OwnerKey') { throw 'owner key was changed' }
"""
        if lookalike:
            program = program.replace("OwnerKey", "KettleCorrelationOwner")
        # A file parameter avoids interpolating its path into PowerShell code.
        with tempfile.TemporaryDirectory(prefix="kettle-correlation-guard-") as folder:
            fixture = Path(folder) / "guard.ps1"
            fixture.write_text(program, encoding="utf-8")
            run(
                [
                    executable,
                    "-NoLogo",
                    "-NoProfile",
                    "-NonInteractive",
                    "-File",
                    str(fixture),
                    integration,
                ],
                "PowerShell correlation binding ownership",
            )
        if not lookalike:
            check_correlation_binding_ownership(executable, shell, lookalike=True)
        return
    run(
        command,
        shell
        + " correlation binding ownership"
        + (" (lookalike)" if lookalike else ""),
        environment={"HISTFILE": os.devnull, "fish_history": ""},
    )
    if shell == "fish" and lookalike:
        multiple = [
            arg.replace(
                "'echo owner; __kettle_correlation_begin'",
                "'echo owner' __kettle_correlation_begin",
            )
            for arg in command
        ]
        run(
            multiple,
            "fish correlation multi-command binding ownership",
            environment={"fish_history": ""},
        )
    if not lookalike:
        check_correlation_binding_ownership(executable, shell, lookalike=True)
        if shell == "bash":
            # Bash 5.2 can crash when set -o vi runs before Readline's first
            # prompt, even without integration. Select the mode at startup.
            vi_program = r'''PS1=''; source "$1"; [[ $__kettle_correlation_enabled == 0 ]] || exit 1; exit 0'''
            run(
                [
                    executable,
                    "--noprofile",
                    "--norc",
                    "-o",
                    "vi",
                    "-ic",
                    vi_program,
                    "fixture",
                    integration,
                ],
                "Bash Vi correlation refusal",
                environment={"HISTFILE": os.devnull},
                timeout=15,
            )
        programs = {
            "bash": r"""PS1=''; set +o emacs; set +o vi; source "$1"; [[ $__kettle_correlation_enabled == 0 ]]""",
            "zsh": r"""PROMPT=''; bindkey -N custom emacs; bindkey -A custom main; source "$1"; (( __kettle_correlation_enabled == 0 )) && [[ $(bindkey -lL main) == 'bindkey -A custom main' ]]""",
            "fish": r"""set -g fish_bind_mode custom; bind -M custom '' self-insert; source $argv[1]; test $__kettle_correlation_enabled -eq 0""",
        }
        # Keep the same native interpreter and startup arguments as the owner
        # binding fixture, replacing only the isolated program.
        unsupported = [programs[shell] if arg == program else arg for arg in command]
        run(
            unsupported,
            shell + " unsupported editor correlation refusal",
            environment={"HISTFILE": os.devnull, "fish_history": ""},
            timeout=15,
        )
        if shell == "zsh":
            disabled = r"""PROMPT=''; unsetopt zle; source "$1"; (( __kettle_correlation_enabled == 0 )) && [[ ! -o zle ]]"""
            run(
                [disabled if arg == program else arg for arg in command],
                "Zsh disabled line editor correlation refusal",
                environment={"HISTFILE": os.devnull},
                timeout=15,
            )
            enclosing = r"""PROMPT=''; bindkey -M vicmd -R $'\x17-\x19' self-insert; before=$(bindkey -M vicmd $'\C-x'); source "$1"; (( __kettle_correlation_enabled == 0 )) && [[ $(bindkey -M vicmd $'\C-x') == "$before" ]]"""
            run(
                [enclosing if arg == program else arg for arg in command],
                "Zsh enclosing range preservation",
                environment={"HISTFILE": os.devnull},
                timeout=15,
            )
        if shell == "fish":
            standard_maps = r"""source $argv[1]; test $__kettle_correlation_enabled -eq 1; or exit 1; fish_vi_key_bindings; set -l before_default (bind --preset -M default \cx | string collect); set -l before_insert (bind --preset -M insert \cx | string collect); __kettle_correlation_install; or exit 2; test (bind --preset -M default \cx | string collect) = "$before_default"; or exit 3; test (bind --preset -M insert \cx | string collect) = "$before_insert"; or exit 3; fish_default_key_bindings; set -l before_emacs (bind --preset -M default \cx | string collect); __kettle_correlation_install; or exit 4; test (bind --preset -M default \cx | string collect) = "$before_emacs"; or exit 5"""
            run(
                [standard_maps if arg == program else arg for arg in command],
                "Fish stock Emacs and Vi prefix preservation",
                environment={"fish_history": ""},
                timeout=15,
            )
        longer_programs = {
            "bash": r"""PS1=''; bind -m emacs-standard '"\C-x\C-ka":"owner"'; source "$1"; [[ $__kettle_correlation_enabled == 0 ]] && [[ $(bind -m emacs-standard -s) == *'"\C-x\C-ka": "owner"'* ]]""",
            "zsh": r"""PROMPT=''; bindkey -s -M emacs $'\C-xh\C-xa' 'true '; before=$(bindkey -M emacs $'\C-xh\C-xa'); source "$1"; (( __kettle_correlation_enabled == 0 )) && [[ $(bindkey -M emacs $'\C-xh\C-xa') == "$before" ]]""",
            "fish": r'''bind \cxh\cxa 'commandline --insert owner'; set -l before (bind \cxh\cxa); source $argv[1]; test $__kettle_correlation_enabled -eq 0; and test (bind \cxh\cxa) = "$before"''',
        }
        if shell != "bash" or b"version 3.2" not in run(
            [executable, "--version"], "Bash version", announce=False
        ):
            run(
                [longer_programs[shell] if arg == program else arg for arg in command],
                shell + " longer overlapping binding preservation",
                environment={"HISTFILE": os.devnull, "fish_history": ""},
                timeout=15,
            )


def check_bash_command_markers(executable: str, version: bytes) -> None:
    environment = {
        "PATH": os.environ["PATH"], "TERM": "xterm",
        "HISTFILE": os.devnull, "INPUTRC": os.devnull,
    }
    match = re.search(rb"version (\d+)\.(\d+)", version)
    array_supported = match is not None and tuple(map(int, match.groups())) >= (5, 1)
    prompts = ["PROMPT_COMMAND='printf HOOK_%s \"$?\"; false # user hook'"]
    if array_supported:
        prompts.append("PROMPT_COMMAND=('printf HOOK_%s \"$?\"' false)")
    for prompt in prompts:
        program = (
            f"PS1=''; {prompt}\n"
            """trap 'case $BASH_COMMAND in "printf KETTLE_COMMAND_ONE") printf "USER_DEBUG_%s_%s " "$?" "$_";; esac' DEBUG\n"""
            'source "$1"; source "$1"\n'
            "false LASTARG; printf KETTLE_COMMAND_ONE; :; false\n"
            "\n"
            "printf KETTLE_COMMAND_TWO; :; false\n"
            "exit 0\n"
        )
        result = subprocess.run(
            [
                executable, "--noprofile", "--norc", "-i", "-s", "--",
                str(INTEGRATION / "kettle.bash"),
            ],
            input=program.encode("ascii"),
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=10,
            check=False,
        )
        marks = re.findall(rb"\x1b\]133;[CD][^\x07]*\x07", result.stdout)
        expected = [
            b"\x1b]133;D;0\x07",
            OSC_C, OSC_D_1, OSC_D_1,
            OSC_C, OSC_D_1,
            OSC_C,
        ]
        if (
            result.returncode != 0 or marks != expected
            or re.findall(rb"USER_DEBUG_\d+_\S+", result.stdout) != [b"USER_DEBUG_1_LASTARG"]
            or re.findall(rb"HOOK_\d+", result.stdout)[-4:] != [b"HOOK_0"] + [b"HOOK_1"] * 3
        ):
            raise RuntimeError(
                f"Bash DEBUG trap, prompt status or command marks failed for {prompt!r}: "
                f"stdout={result.stdout!r} stderr={result.stderr!r}"
            )
    # With functrace, DEBUG also runs inside the prompt functions on blank lines.
    idempotent_program = (
        "PS1=''; set -T\n"
        'source "$1"\n'
        'source "$1"\n'
        "\n"
        'printf "PS1_COUNT=%s\\n" "$(grep -o "133;B" <<<"$PS1" | wc -l | tr -d " ")"\n'
        'printf KETTLE_IDEM_CMD; true\n'
        "exit 0\n"
    )
    idem = subprocess.run(
        [
            executable, "--noprofile", "--norc", "-i", "-s", "--",
            str(INTEGRATION / "kettle.bash"),
        ],
        input=idempotent_program.encode("ascii"),
        env=environment,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=10,
        check=False,
    )
    if (
        idem.returncode != 0
        or b"PS1_COUNT=1" not in idem.stdout
        or idem.stdout.count(b"\x1b]133;C\x07") != 4
        or idem.stdout.count(b"\x1b]133;A;") != 5
        or idem.stderr.count(b"\x1b]133;B\x07") != 5
    ):
        raise RuntimeError(
            "Bash re-sourcing duplicated hooks/PS1 or emitted spurious 133;C: "
            f"rc={idem.returncode} stdout={idem.stdout!r} stderr={idem.stderr!r}"
        )
    # Empty-label candidates are skipped and `$selected` remaps to emitted index,
    # even under `set -e` (including an all-empty list that clears).
    completion_probe = run(
        [
            executable,
            "--noprofile",
            "--norc",
            "-c",
            r"""PS1=''; source "$1"; set -e
               kettle_completion_show completion bash 0 "" desc0 real desc1
               kettle_completion_show completion bash 1 "" desc0 real desc1
               kettle_completion_show completion bash '' "" desc""",
            "fixture",
            str(INTEGRATION / "kettle.bash"),
        ],
        "Bash completion skips empty labels and remaps selected",
        timeout=10,
    )
    if (
        b"1;show;1;completion;;bash;real;desc1\x07" not in completion_probe
        or b"1;show;2;completion;0;bash;real;desc1\x07" not in completion_probe
        or b"1;clear;4\x07" not in completion_probe
    ):
        raise RuntimeError(
            f"Unexpected bash completion output: {completion_probe!r}"
        )
    print("Bash command timing markers fixture: PASS")


def check_bash_correlation_revalidation(executable: str) -> None:
    program = r"""PS1=''; supported=0; bind -X >/dev/null 2>&1 && supported=1; source "$1"; [[ $__kettle_correlation_enabled == "$supported" ]] || exit 4; if (( supported )); then __kettle_correlation_install || exit 5; __kettle_pc; [[ $__kettle_correlation_enabled == 1 ]] || exit 6; __kettle_pc; [[ $__kettle_correlation_enabled == 1 ]] || exit 7; fi; exit 0"""
    run(
        [
            executable,
            "--noprofile",
            "--norc",
            "-ic",
            program,
            "fixture",
            str(INTEGRATION / "kettle.bash"),
        ],
        "Bash correlation survives prompt revalidation",
        environment={"HISTFILE": os.devnull, "INPUTRC": os.devnull},
        timeout=15,
    )
    macro = r"""PS1=''; bind -m emacs-standard '"\C-x\C-k":"__kettle_correlation_arm"' || exit 8; before=$(bind -m emacs-standard -s); [[ -n "$before" ]] || exit 9; source "$1"; [[ $__kettle_correlation_enabled == 0 && $(bind -m emacs-standard -s) == "$before" ]] || exit 10; exit 0"""
    run(
        [
            executable,
            "--noprofile",
            "--norc",
            "-ic",
            macro,
            "fixture",
            str(INTEGRATION / "kettle.bash"),
        ],
        "Bash same-text macro remains owned",
        environment={"HISTFILE": os.devnull, "INPUTRC": os.devnull},
        timeout=15,
    )


def check_correlation_rescan_skips_unchanged_bindings(executable: str, shell: str) -> None:
    """Prompts with unchanged key bindings must not re-scan and rebind them.

    The program wraps the shell's binding command in a counter that sees only
    calls installing Kettle's correlation keys, not listings. An unrelated
    owner binding costs one reinstall, after which prompts skip it again; a
    reserved chord the owner binds must still withdraw correlation.
    """
    integration = str(INTEGRATION / ("kettle." + shell))
    if shell == "bash":
        program = r"""PS1=''
bind -X >/dev/null 2>&1 || { printf KETTLE_RESCAN_UNSUPPORTED; exit 0; }
source "$1"
[[ $__kettle_correlation_enabled == 1 ]] || exit 3
binds=0
bind() { case "$*" in *__kettle_correlation_*) (( ++binds )) ;; esac; builtin bind "$@"; }
__kettle_pc; first=$binds
__kettle_pc; __kettle_pc
(( binds == first )) || { printf 'KETTLE_REBINDS=%s/%s' "$first" "$binds"; exit 4; }
builtin bind -m emacs-standard '"\C-o": beginning-of-line'
__kettle_pc; second=$binds
__kettle_pc
(( second > first && binds == second )) || { printf 'KETTLE_REFRESH=%s/%s/%s' "$first" "$second" "$binds"; exit 5; }
builtin bind -m emacs-standard '"\C-x\C-ka": beginning-of-line'
printf KETTLE_CHANGED
__kettle_pc
"""
        command = [executable, "--noprofile", "--norc", "-ic", program, "fixture", integration]
    elif shell == "zsh":
        program = r"""PROMPT=''
source "$1"
(( __kettle_correlation_enabled == 1 )) || exit 3
integer binds=0 first=0 second=0
bindkey() { [[ "$*" == *__kettle_correlation_* ]] && (( ++binds )); builtin bindkey "$@"; }
__kettle_precmd; first=$binds
__kettle_precmd; __kettle_precmd
(( binds == first )) || { print -rn -- "KETTLE_REBINDS=$first/$binds"; exit 4; }
builtin bindkey -M emacs '^O' beginning-of-line
__kettle_precmd; second=$binds
__kettle_precmd
(( second > first && binds == second )) || { print -rn -- "KETTLE_REFRESH=$first/$second/$binds"; exit 5; }
widget=__kettle_correlation_arm
zle -D "$widget" || exit 6
__kettle_precmd >/dev/null
[[ $(zle -lL "$widget") == "zle -N $widget" ]] || { print -rn KETTLE_WIDGET_NOT_RESTORED; exit 7; }
replacement_widget() { :; }
zle -N "$widget" replacement_widget || exit 8
__kettle_precmd >/dev/null
[[ $(zle -lL "$widget") == "zle -N $widget" ]] || { print -rn KETTLE_WIDGET_NOT_RESET; exit 9; }
builtin bindkey -M emacs '^Xa' self-insert
print -rn KETTLE_CHANGED
__kettle_precmd
"""
        command = [executable, "-f", "-i", "-c", program, "fixture", integration]
    else:
        # `\cxa` is `ctrl-x,a`; Fish 3.7 accepts only the escape spelling.
        program = r"""source $argv[1]
test $__kettle_correlation_enabled -eq 1; or exit 3
set -g binds 0
function bind
    string match --quiet -- '*__kettle_correlation_*' $argv; and set -g binds (math $binds + 1)
    builtin bind $argv
end
__kettle_prompt; set -l first $binds
__kettle_prompt; __kettle_prompt
test $binds -eq $first; or begin; printf 'KETTLE_REBINDS=%s/%s' $first $binds; exit 4; end
builtin bind \co beginning-of-line
__kettle_prompt; set -l second $binds
__kettle_prompt
test $second -gt $first; and test $binds -eq $second; or begin; printf 'KETTLE_REFRESH=%s/%s/%s' $first $second $binds; exit 5; end
builtin bind \cxa 'commandline --insert owner'
printf KETTLE_CHANGED
__kettle_prompt
"""
        command = [executable, "--no-config", "--interactive", "-c", program, integration]
    label = f"{shell} correlation re-scan skips unchanged bindings"
    output = run(
        command,
        label,
        announce=False,
        environment={"HISTFILE": os.devnull, "INPUTRC": os.devnull, "fish_history": ""},
        timeout=15,
    )
    if b"KETTLE_RESCAN_UNSUPPORTED" in output:
        print(f"{label}: SKIP (no bind -X; correlation is never installed)")
        return
    before, changed, after = output.partition(b"KETTLE_CHANGED")
    enabled = b"\x1b]133;A;kettle=1;shell=" + shell.encode("ascii") + b"\x07"
    if not changed or before.count(enabled) != 5 or after.count(OSC_A) != 1 or enabled in after:
        raise RuntimeError(
            f"{label}: unchanged prompts must keep kettle=1 and an owner "
            f"chord must withdraw it: {output!r}"
        )
    print(f"{label}: PASS")


def check_bash_readline_line_cleanup(executable: str) -> None:
    """Loading the integration drops an inherited READLINE_LINE only.

    Bash exports the variable while a widget runs, so a shell a widget starts
    inherits it, and the widget guard would then mark no command. A function,
    a nameref or a readonly of that name is the user's own and stays.
    """
    version = run([executable, "--version"], "Bash version probe", announce=False)
    match = re.search(rb"version (\d+)\.(\d+)", version)
    has_nameref = match is not None and tuple(map(int, match.groups())) >= (4, 3)
    cases = [
        ("READLINE_LINE=", "", [b"KETTLE_INHERITED=<>"]),
        (
            None,
            "READLINE_LINE() { :; }\n",
            [b"KETTLE_FUNCTION=<READLINE_LINE>"],
        ),
    ]
    if has_nameref:
        cases.append(
            (None, "owner_state=keep\ndeclare -n READLINE_LINE=owner_state\n",
             [b"KETTLE_STATE=<keep>", b"KETTLE_DECLARED=<-n>"])
        )
    for inherited, setup, expected in cases:
        program = (
            f"PS1=''\n{setup}"
            'source "$1"\n'
            "printf 'KETTLE_INHERITED=<%s>' \"${READLINE_LINE+set}\"\n"
            "printf 'KETTLE_FUNCTION=<%s>' \"$(declare -F READLINE_LINE)\"\n"
            "printf 'KETTLE_STATE=<%s>' \"${owner_state-}\"\n"
            "declared=$(declare -p READLINE_LINE 2>/dev/null)\n"
            "declared=${declared#declare }\n"
            "printf 'KETTLE_DECLARED=<%s>' \"${declared%% *}\"\n"
            "exit 0\n"
        )
        # A fixed environment: an inherited PROMPT_COMMAND or BASHOPTS would
        # change what the integration or `declare` does before the checks.
        environment = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", "/"),
            "TERM": "xterm-256color",
            "HISTFILE": os.devnull,
        }
        if inherited is not None:
            name, _, value = inherited.partition("=")
            environment[name] = value
        result = subprocess.run(
            [
                executable, "--noprofile", "--norc", "-i", "-s", "--",
                str(INTEGRATION / "kettle.bash"),
            ],
            input=program.encode("ascii"),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=environment,
            timeout=10,
            check=False,
        )
        if not all(fragment in result.stdout for fragment in expected):
            raise RuntimeError(
                f"Bash READLINE_LINE cleanup for {setup or inherited!r}: "
                f"{result.stdout!r} {result.stderr[-400:]!r}"
            )
    print("Bash inherited READLINE_LINE cleanup: PASS")


def check_bash_widget_command_marks(executable: str) -> None:
    """A `bind -x` widget (fzf's Ctrl-R, Atuin) runs while the user edits.

    The DEBUG trap must not mistake it for the typed command: that would send
    133;C at the prompt and leave the command itself without one.
    """
    import fcntl
    import pty
    import select
    import termios

    version = run([executable, "--version"], "Bash version probe", announce=False)
    major = re.search(rb"version (\d+)\.", version)
    label = "Bash bind -x widget command marks"
    if major is None or int(major.group(1)) < 4:
        # Bash 3.2 runs a widget with no READLINE_LINE to tell it apart.
        print(f"{label}: SKIP (Bash {version.splitlines()[0]!r} predates READLINE_LINE)")
        return

    master, slave = pty.openpty()

    def own_controlling_terminal() -> None:
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    process = subprocess.Popen(
        [executable, "--noprofile", "--norc", "-i"],
        cwd=ROOT,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env={
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": os.environ.get("HOME", "/"),
            "TERM": "xterm-256color",
            "HISTFILE": os.devnull,
            "INPUTRC": os.devnull,
            "KETTLE_BASH_INTEGRATION": str(INTEGRATION / "kettle.bash"),
            # Bash exports READLINE_LINE while a widget runs, so a shell a
            # widget starts inherits it; the integration must still mark the
            # commands typed in that shell.
            "READLINE_LINE": "",
        },
        preexec_fn=own_controlling_terminal,
        close_fds=True,
    )
    os.close(slave)

    def drain_until(pattern: bytes, seconds: float = 5.0) -> bytes:
        deadline = time.monotonic() + seconds
        output = bytearray()
        while time.monotonic() < deadline and not re.search(pattern, output):
            ready, _, _ = select.select([master], [], [], 0.05)
            if not ready:
                continue
            try:
                output.extend(os.read(master, 65536))
            except OSError:
                break
        return bytes(output)

    try:
        # `printf KETTLE_%s NAME` keeps the echoed input from matching output.
        os.write(
            master,
            b"PS1='$ '; source \"$KETTLE_BASH_INTEGRATION\"; "
            b"bind -x '\"\\C-g\": printf KETTLE_%s WIDGET'; printf KETTLE_%s READY\n",
        )
        drain_until(rb"KETTLE_READY[\s\S]*\x1b\]133;B\x07")
        # A command before any widget: Bash unsets READLINE_LINE once a
        # widget returns, so only this one sees the inherited value.
        os.write(master, b"printf KETTLE_%s FIRST\n")
        output = drain_until(rb"KETTLE_FIRST[\s\S]*\x1b\]133;B\x07")
        os.write(master, b"\x07")
        output += drain_until(rb"KETTLE_WIDGET")
        os.write(master, b"printf KETTLE_%s RAN\n")
        output += drain_until(rb"KETTLE_RAN[\s\S]*\x1b\]133;D;")
    finally:
        try:
            os.write(master, b"\x03exit\n")
        except OSError:
            pass
        os.close(master)
        try:
            process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=2)

    events = re.findall(
        rb"\x1b\]133;C[^\x07]*\x07|KETTLE_FIRST|KETTLE_WIDGET|KETTLE_RAN", output
    )
    if events != [OSC_C, b"KETTLE_FIRST", b"KETTLE_WIDGET", OSC_C, b"KETTLE_RAN"]:
        raise RuntimeError(
            "Bash marked a bind -x widget as the command start, or no command "
            f"under an inherited READLINE_LINE: {events!r}"
        )
    print(f"{label}: PASS")


def check_bash_prompt_history(executable: str) -> None:
    with tempfile.TemporaryDirectory() as home:
        # Bash 3.2's history -a needs a previously loaded entry.
        history = Path(home) / "history"
        history.write_text(": previous\n")
        subprocess.run(
            [executable, "--noprofile", "--norc", "-i", "-s", "--", str(INTEGRATION / "kettle.bash")],
            env={
                "PATH": os.environ["PATH"], "HOME": home,
                "HISTFILE": str(history), "TERM_PROGRAM": "kettle",
            },
            input=(
                b'shopt -s histappend; source "$1"\n: kettle_saved\n'
                b'grep -Fxq ": kettle_saved" "$HISTFILE"; exit $?\n'
            ),
            capture_output=True, check=True, timeout=10,
        )
    print(f"Bash prompt history ({executable}): PASS")


def check_bash(executable: str, require_32: bool) -> None:
    check_bash_correlation_revalidation(executable)
    check_correlation_rescan_skips_unchanged_bindings(executable, "bash")
    check_correlation_binding_ownership(executable, "bash")
    check_bash_widget_command_marks(executable)
    check_bash_readline_line_cleanup(executable)
    version = run([executable, "--version"], "Bash version probe").splitlines()[0]
    if require_32 and b"version 3.2" not in version:
        raise RuntimeError(
            f"macOS fixture must use the shipped Bash 3.2, got {version!r}"
        )

    check_bash_prompt_history(executable)
    check_bash_command_markers(executable, version)

    locale_probe = subprocess.run(
        [executable, "--noprofile", "--norc", "-c", "locale -a"],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=False,
    )
    locale_output = (
        locale_probe.stdout.decode("ascii", errors="replace")
        if locale_probe.returncode == 0
        else ""
    )
    locales = [line.strip() for line in locale_output.splitlines() if line.strip()]
    normalized = {
        re.sub(r"[-_.]", "", locale.lower()): locale for locale in locales
    }
    utf8_locale = next(
        (normalized[name] for name in ("cutf8", "enusutf8") if name in normalized),
        None,
    )
    with tempfile.TemporaryDirectory(prefix="kettle shell ") as temporary:
        cwd = Path(temporary) / "kt test" / "\u00fcn\u00efcode"
        cwd.mkdir(parents=True)
        output = run(
            [
                executable,
                "--noprofile",
                "--norc",
                str(FIXTURES / "bash-osc7.bash"),
                str(INTEGRATION / "kettle.bash"),
                str(cwd),
            ],
            "Bash OSC 7 UTF-8 fixture",
        )

    prefix = b"\x1b]7;file://"
    start = output.rfind(prefix)
    if start < 0:
        raise RuntimeError(f"Bash fixture emitted no OSC 7 report: {output!r}")
    payload = output[start + len(prefix) :].split(b"\x07", 1)[0]
    slash = payload.find(b"/")
    if slash < 0:
        raise RuntimeError(f"Bash OSC 7 report omitted its absolute path: {payload!r}")
    encoded_path = payload[slash:].decode("ascii")
    expected_path = quote(str(cwd), safe="/:_.~-")
    if encoded_path != expected_path:
        raise RuntimeError(
            "Bash OSC 7 path was not encoded as three-character byte escapes: "
            f"expected {expected_path!r}, got {encoded_path!r}"
        )
    if "%" in re.sub(r"%[0-9A-F]{2}", "", encoded_path):
        raise RuntimeError(f"Bash OSC 7 report contains a malformed escape: {encoded_path!r}")

    completion = run(
        [
            executable,
            "--noprofile",
            "--norc",
            "-c",
            'source "$1" >/dev/null; trap - DEBUG; printf KETTLE_COMPLETION_BEGIN; '
            '__kettle_completion_encode "$2" 7; printf KETTLE_COMPLETION_END',
            "kettle-completion-check",
            str(INTEGRATION / "kettle.bash"),
            COMPLETION_SAMPLE,
        ],
        "Bash Unicode completion field fixture",
        announce=False,
    )
    assert_completion_field(completion, "Bash Unicode completion field fixture")
    print("Bash Unicode completion field fixture: PASS")

    if utf8_locale is None:
        print(
            "Bash complete Unicode field fixture: SKIP "
            f"(C.UTF-8/en_US.UTF-8 unavailable; locales={locales!r})"
        )
        return

    # Bash expands every assignment in one `local` command before applying
    # `LC_ALL=C`. A combined `local LC_ALL=C ... len=${#1}` therefore counted
    # Unicode characters while the loop sliced bytes, truncating longer labels.
    complete_unicode = run(
        [
            executable,
            "--noprofile",
            "--norc",
            "-c",
            'chars=${#2}; LC_ALL=C; bytes=${#2}; LC_ALL=$3; export LC_ALL; '
            'test "$chars" -lt "$bytes" || exit 89; '
            'source "$1" >/dev/null; trap - DEBUG; printf KETTLE_COMPLETION_BEGIN; '
            '__kettle_completion_encode "$2" 64; printf KETTLE_COMPLETION_END',
            "kettle-completion-complete-unicode",
            str(INTEGRATION / "kettle.bash"),
            COMPLETION_LONG_SAMPLE,
            utf8_locale,
        ],
        "Bash complete Unicode field fixture",
        announce=False,
        environment={"LC_ALL": utf8_locale},
    )
    assert_completion_field(
        complete_unicode,
        "Bash complete Unicode field fixture",
        COMPLETION_LONG_ENCODED,
    )
    print("Bash complete Unicode field fixture: PASS")


def username_completion_prefix(executable: str, user: str) -> str | None:
    for length in range(min(2, len(user)), len(user) + 1):
        prefix = user[:length]
        result = subprocess.run(
            [executable, "--no-config", "-c", 'complete -C "$argv[1]"', f"echo ~{prefix}"],
            capture_output=True, text=True, check=True, timeout=10,
        )
        candidates = [line.split("\t", 1)[0] for line in result.stdout.splitlines()]
        if candidates == [f"~{user}"]:
            return prefix
    return None


def check_fish(executable: str) -> None:
    with tempfile.TemporaryDirectory(prefix="kettle fish ") as temporary:
        cwd = Path(temporary) / "kt test" / "\u00fcn\u00efcode"
        cwd.mkdir(parents=True)
        output = run(
            [
                executable,
                "--no-config",
                str(FIXTURES / "fish-osc.fish"),
                str(INTEGRATION / "kettle.fish"),
                str(cwd),
            ],
            "Fish OSC 133 and OSC 7 fixture",
            announce=False,
        )

    marks = (OSC_A, OSC_C, OSC_D_1)
    positions = [output.find(mark) for mark in marks]
    if not (0 <= positions[0] < positions[1] < positions[2]):
        raise RuntimeError(
            "Fish fixture did not emit ordered OSC 133 A, C, D;1 marks: "
            f"{output!r}"
        )
    for mark in marks:
        if output.count(mark) != 1:
            raise RuntimeError(f"Fish fixture did not emit exactly one {mark!r}: {output!r}")

    prefix = b"\x1b]7;file://"
    start = output.find(prefix, positions[0] + len(OSC_A), positions[1])
    if start < 0:
        raise RuntimeError(f"Fish fixture emitted no OSC 7 cwd report: {output!r}")
    payload = output[start + len(prefix) :].split(b"\x07", 1)[0]
    slash = payload.find(b"/")
    if slash < 0:
        raise RuntimeError(f"Fish OSC 7 report omitted its absolute path: {payload!r}")
    encoded_path = payload[slash:].decode("ascii")
    expected_path = quote(str(cwd), safe="/:_.~-")
    if encoded_path != expected_path:
        raise RuntimeError(
            "Fish OSC 7 cwd did not preserve separators and URL-encode segments: "
            f"expected {expected_path!r}, got {encoded_path!r}"
        )

    print("Fish OSC 133 and OSC 7 fixture: PASS")

    # Not every system has a `hostname` command (Arch without inetutils, most
    # container images); Fish's own `$hostname` is always set.
    with tempfile.TemporaryDirectory(prefix="kettle empty path ") as empty_path:
        bare = run(
            [
                executable,
                "--no-config",
                "-c",
                "source $argv[1] >/dev/null; printf 'KETTLE_HOST=%s\\n' $hostname; "
                "__kettle_osc7",
                str(INTEGRATION / "kettle.fish"),
            ],
            "Fish OSC 7 without a hostname command fixture",
            announce=False,
            environment={"PATH": empty_path},
        )
    if not re.fullmatch(rb"KETTLE_HOST=([^\n]+)\n\x1b\]7;file://\1/[^\x07]*\x07", bare):
        raise RuntimeError(
            f"Fish OSC 7 needed a hostname command: {bare[-1024:]!r}"
        )
    print("Fish OSC 7 without a hostname command fixture: PASS")

    completion = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; printf KETTLE_COMPLETION_BEGIN; "
            "__kettle_completion_field $argv[2] 7; printf KETTLE_COMPLETION_END",
            str(INTEGRATION / "kettle.fish"),
            COMPLETION_SAMPLE,
        ],
        "Fish Unicode completion field fixture",
        announce=False,
    )
    assert_completion_field(completion, "Fish Unicode completion field fixture")
    print("Fish Unicode completion field fixture: PASS")

    rows = [f"item-{index:02d}\tdescription-{index}" for index in range(70)]
    paged = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "set -g __kettle_completion_cycle_rows $argv[2..-1]; "
            "__kettle_completion_emit_cycle update 64",
            str(INTEGRATION / "kettle.fish"),
            *rows,
        ],
        "Fish completion paging fixture",
        announce=False,
    )
    paged_sequences = re.findall(
        rb"\x1b\]777;kettle-completion;[^\x07]*\x07", paged
    )
    if (
        not paged_sequences
        or b";update;" not in paged_sequences[-1]
        or b";completion;0;fish;;;64;70;item-64;description-64"
        not in paged_sequences[-1]
        or b"item-00" in paged_sequences[-1]
    ):
        raise RuntimeError(
            "Fish did not page a >64 result around the selected candidate: "
            f"{paged_sequences[-1:]!r}"
        )
    print("Fish completion paging fixture: PASS")

    wide_rows = [f"item-{index:03d}\t{'説明' * 80}" for index in range(128)]
    wide = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "set -g __kettle_completion_cycle_prefix (string repeat -n 1024 a); "
            "set -g __kettle_completion_cycle_rows $argv[2..-1]; "
            "__kettle_completion_emit_cycle update 127",
            str(INTEGRATION / "kettle.fish"),
            *wide_rows,
        ],
        "Fish completion wire-budget paging fixture",
        announce=False,
    )
    wide_sequences = re.findall(
        rb"\x1b\]777;kettle-completion;[^\x07]*\x07", wide
    )
    wide_fields = wide_sequences[-1][2:-1].split(b";") if wide_sequences else []
    if (
        not wide_sequences
        or len(wide_fields) < 14
        or wide_fields[8] != b"63"
        or wide_fields[9] != b"fish"
        or wide_fields[10] != b""
        or wide_fields[11] != b"a" * 1024
        or wide_fields[12:14] != [b"64", b"128"]
        or b"item-127" not in wide_sequences[-1]
        or len(wide_sequences[-1]) > 65538
    ):
        raise RuntimeError(
            "Fish lost the selected row at the bounded wire budget: "
            f"{wide_sequences[-1:]!r}"
        )
    print("Fish completion wire-budget paging fixture: PASS")

    saturated_rows = [
        f"{'😀' * (16 if index < 63 else 15)}{'Z' if index == 63 else ''}\t{'😀' * 64}"
        for index in range(64)
    ]
    saturated = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "set -g __kettle_completion_cycle_token "
            "(__kettle_completion_field (string repeat -n 32 😀) 128); "
            "set -g __kettle_completion_cycle_prefix "
            "(__kettle_completion_field (string repeat -n 256 😀) 1024); "
            "set -g __kettle_completion_cycle_rows $argv[2..-1]; "
            "__kettle_completion_emit_cycle update 63",
            str(INTEGRATION / "kettle.fish"),
            *saturated_rows,
        ],
        "Fish selected-row wire-budget retry fixture",
        announce=False,
    )
    saturated_sequences = re.findall(
        rb"\x1b\]777;kettle-completion;[^\x07]*\x07", saturated
    )
    saturated_fields = (
        saturated_sequences[-1][2:-1].split(b";") if saturated_sequences else []
    )
    if (
        not saturated_sequences
        or len(saturated_fields) < 16
        or saturated_fields[8] != b"0"
        or saturated_fields[12:14] != [b"63", b"64"]
        or b"Z" not in saturated_sequences[-1]
        or len(saturated_sequences[-1]) > 65538
    ):
        raise RuntimeError(
            "Fish did not re-page from a selected row dropped by the wire budget: "
            f"{saturated_sequences[-1:]!r}"
        )
    print("Fish selected-row wire-budget retry fixture: PASS")

    placeholders = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "__kettle_completion_emit_rows show 1 20 22 1 "
            "(string join \\t -- '' dropped) (string join \\t -- safe kept)",
            str(INTEGRATION / "kettle.fish"),
        ],
        "Fish skipped-label position fixture",
        announce=False,
    )
    placeholder_sequences = re.findall(
        rb"\x1b\]777;kettle-completion;[^\x07]*\x07", placeholders
    )
    placeholder_fields = (
        placeholder_sequences[-1][2:-1].split(b";")
        if placeholder_sequences
        else []
    )
    if (
        len(placeholder_fields) < 18
        or placeholder_fields[8] != b"1"
        or placeholder_fields[12:14] != [b"20", b"22"]
        or placeholder_fields[14:18] != [b"", b"dropped", b"safe", b"kept"]
    ):
        raise RuntimeError(
            "Fish did not preserve absolute positions across an omitted label: "
            f"{placeholder_sequences[-1:]!r}"
        )
    print("Fish skipped-label position fixture: PASS")

    captured = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "functions --erase __kettle_completion_rows; "
            "function __kettle_completion_rows; "
            "for index in (seq 1 2050); printf 'item-%04d\\tdescription\\n' $index; end; "
            "end; __kettle_completion_capture; "
            "printf 'KETTLE_CAPTURE=%d:%s:%s' "
            "(count $__kettle_completion_cycle_rows) "
            "$__kettle_completion_cycle_labels[1] "
            "$__kettle_completion_cycle_labels[-1]",
            str(INTEGRATION / "kettle.fish"),
        ],
        "Fish completion retained-state cap fixture",
        announce=False,
    )
    if b"KETTLE_CAPTURE=2048:item-0001:item-2048" not in captured:
        raise RuntimeError(
            "Fish did not enforce its retained completion cap: " f"{captured!r}"
        )
    print("Fish completion retained-state cap fixture: PASS")

    source_budgets = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "functions --erase __kettle_completion_rows; "
            "function __kettle_completion_rows; string repeat -n 4097 x; end; "
            "__kettle_completion_capture; "
            "printf 'KETTLE_OVERSIZED=%d;' (count $__kettle_completion_cycle_rows); "
            "function __kettle_completion_rows; "
            "for index in (seq 1 100); "
            "printf '%s%04d\\n' (string repeat -n 3996 x) $index; end; end; "
            "__kettle_completion_capture; "
            "printf 'KETTLE_AGGREGATE=%d' (count $__kettle_completion_cycle_rows)",
            str(INTEGRATION / "kettle.fish"),
        ],
        "Fish completion source-byte budgets fixture",
        announce=False,
    )
    if b"KETTLE_OVERSIZED=0;KETTLE_AGGREGATE=65" not in source_budgets:
        raise RuntimeError(
            "Fish did not enforce its per-field and aggregate source-byte budgets: "
            f"{source_budgets!r}"
        )
    print("Fish completion source-byte budgets fixture: PASS")

    escaped_and_rollover = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "functions --erase __kettle_completion_rows; "
            "function __kettle_completion_rows; "
            "printf '%s\\t%s\\n' 'foo\\\\nbar' description; "
            "printf '%s\\t%s\\n' ordinary second; end; "
            "__kettle_completion_capture; "
            "printf 'KETTLE_ESCAPED=%d:%d:%d:<%s>:<%s>;' "
            "(count $__kettle_completion_cycle_rows) "
            "(count $__kettle_completion_cycle_labels) "
            "(count $__kettle_completion_cycle_insertions) "
            "$__kettle_completion_cycle_labels[1] "
            "$__kettle_completion_cycle_insertions[1]; "
            "set -g __kettle_completion_request 4503599627370494; "
            "__kettle_completion_begin_request; set -l first_status $status; "
            "set -l first_request $__kettle_completion_request; "
            "__kettle_completion_begin_request; set -l second_status $status; "
            "printf 'KETTLE_ROLLOVER=%d:%s:%d:%s:%d;' "
            "$first_status $first_request $second_status "
            "$__kettle_completion_request "
            "(count $__kettle_completion_cycle_rows); "
            "set -g __kettle_completion_enabled 1; "
            "set -g __kettle_completion_generation $__kettle_completion_counter_max; "
            "__kettle_completion_begin_generation; set -l generation_status $status; "
            "set -g __kettle_completion_enabled 1; "
            "set -g __kettle_completion_session $__kettle_completion_counter_max; "
            "__kettle_completion_begin_session; set -l session_status $status; "
            "printf 'KETTLE_WIDE_ROLLOVER=%d:%d:%d' "
            "$generation_status $session_status $__kettle_completion_enabled",
            str(INTEGRATION / "kettle.fish"),
        ],
        "Fish escaped-control and request-rollover fixture",
        announce=False,
    )
    expected_escaped = (
        b"KETTLE_ESCAPED=2:2:2:<foo\\nbar>:<foo\\nbar>;"
        b"KETTLE_ROLLOVER=0:4503599627370495:1:4503599627370495:0;"
        b"KETTLE_WIDE_ROLLOVER=1:1:0"
    )
    if expected_escaped not in escaped_and_rollover:
        raise RuntimeError(
            "Fish split an escaped control candidate or reused an exhausted request: "
            f"{escaped_and_rollover!r}"
        )
    print("Fish escaped-control and request-rollover fixture: PASS")

    singleton_cases = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "set -g KETTLE_BUFFER cmd; set -g KETTLE_CURSOR 3; "
            "set -g KETTLE_PROVIDER_CALLS 0; "
            "functions --erase __kettle_completion_rows; "
            "function __kettle_completion_rows; "
            "set -g KETTLE_PROVIDER_CALLS (math $KETTLE_PROVIDER_CALLS + 1); "
            "if test $KETTLE_PROVIDER_CALLS -eq 1; "
            "printf 'ordinary\\tdescription\\n'; else; "
            "printf 'changed-a\\none\\nchanged-b\\ntwo\\n'; end; end; "
            "function commandline; switch $argv[1]; "
            "case -b; printf %s $KETTLE_BUFFER; "
            "case -C; printf %s $KETTLE_CURSOR; case -ct; printf cmd; "
            "case -rt; set -g KETTLE_BUFFER $argv[-1]; "
            "set -g KETTLE_CURSOR (string length -- $KETTLE_BUFFER); "
            "case -i; set -g KETTLE_BUFFER \"$KETTLE_BUFFER$argv[-1]\"; "
            "set -g KETTLE_CURSOR (string length -- $KETTLE_BUFFER); "
            "case -f; printf 'KETTLE_STOCK=%s;' $argv[2]; end; end; "
            "__kettle_completion_cycle " + str(1) + "; "
            "printf 'KETTLE_BUFFER=<%s>;KETTLE_CALLS=%s;' "
            "$KETTLE_BUFFER $KETTLE_PROVIDER_CALLS; "
            "printf 'KETTLE_CASE_BREAK;'; "
            "set -g KETTLE_BUFFER cmd; set -g KETTLE_CURSOR 3; "
            "set -g KETTLE_PROVIDER_CALLS 0; "
            "function __kettle_completion_rows; "
            "set -g KETTLE_PROVIDER_CALLS (math $KETTLE_PROVIDER_CALLS + 1); "
            "if test $KETTLE_PROVIDER_CALLS -eq 1; "
            "printf 'bounded\\tdescription\\n'; string repeat -n 4097 x; "
            "else; printf 'changed-a\\none\\nchanged-b\\ntwo\\n'; end; end; "
            "__kettle_completion_cycle " + str(1) + "; "
            "printf 'KETTLE_BUFFER=<%s>;KETTLE_CALLS=%s;' "
            "$KETTLE_BUFFER $KETTLE_PROVIDER_CALLS; "
            "printf 'KETTLE_CASE_BREAK;'; "
            "set -g KETTLE_BUFFER cmd; set -g KETTLE_CURSOR 3; "
            "set -g KETTLE_PROVIDER_CALLS 0; "
            "function __kettle_completion_rows; "
            "set -g KETTLE_PROVIDER_CALLS (math $KETTLE_PROVIDER_CALLS + 1); "
            "printf 'folder/\\tdirectory\\n'; end; "
            "__kettle_completion_cycle " + str(1) + "; "
            "printf 'KETTLE_BUFFER=<%s>;KETTLE_CALLS=%s;' "
            "$KETTLE_BUFFER $KETTLE_PROVIDER_CALLS; "
            "printf 'KETTLE_CASE_BREAK;'; "
            "set -g KETTLE_BUFFER cmd; set -g KETTLE_CURSOR 3; "
            "set -g KETTLE_PROVIDER_CALLS 0; "
            "function __kettle_completion_rows; "
            "set -g KETTLE_PROVIDER_CALLS (math $KETTLE_PROVIDER_CALLS + 1); "
            "printf '~kettle-user\\tuser\\n'; end; "
            "__kettle_completion_cycle " + str(1) + "; "
            "printf 'KETTLE_BUFFER=<%s>;KETTLE_CALLS=%s' "
            "$KETTLE_BUFFER $KETTLE_PROVIDER_CALLS",
            str(INTEGRATION / "kettle.fish"),
        ],
        "Fish singleton completion stays detached fixture",
        announce=False,
    )
    cases = singleton_cases.split(b"KETTLE_CASE_BREAK;")
    singleton_expectations = (
        (b"KETTLE_BUFFER=<ordinary >;KETTLE_CALLS=1;", "ordinary singleton"),
        (b"KETTLE_BUFFER=<bounded >;KETTLE_CALLS=1;", "bounded singleton"),
        (b"KETTLE_BUFFER=<folder/>;KETTLE_CALLS=1;", "open directory singleton"),
        (b"KETTLE_BUFFER=<~kettle-user>;KETTLE_CALLS=1", "expandable user singleton"),
    )
    if len(cases) != len(singleton_expectations) or any(
        expected not in output
        or b"KETTLE_STOCK=" in output
        or b";show;" not in output
        for output, (expected, _label) in zip(cases, singleton_expectations)
    ):
        raise RuntimeError(
            "Fish singleton insertion lost its delimiter or re-queried its provider: "
            f"{singleton_cases!r}"
        )
    print("Fish singleton completion stays detached fixture: PASS")

    # Fish's native delimiter is skipped only before a literal space. A
    # newline after the cursor is not one, even though a command substitution
    # turns it into an empty list element.
    before_newline = run(
        [
            executable,
            "--no-config",
            "-c",
            "source $argv[1] >/dev/null; "
            "set -g KETTLE_TAIL \\nnext; "
            "set -g KETTLE_BUFFER cmd$KETTLE_TAIL; set -g KETTLE_CURSOR 3; "
            "functions --erase __kettle_completion_rows; "
            "function __kettle_completion_rows; "
            "printf 'ordinary\\tdescription\\n'; end; "
            "function commandline; switch $argv[1]; "
            "case -b; printf %s $KETTLE_BUFFER; "
            "case -C; printf %s $KETTLE_CURSOR; case -ct; printf cmd; "
            "case -rt; set -g KETTLE_BUFFER \"$argv[-1]$KETTLE_TAIL\"; "
            "set -g KETTLE_CURSOR (string length -- $argv[-1]); "
            "case -i; set -l head (string sub --length $KETTLE_CURSOR -- \"$KETTLE_BUFFER\"); "
            "set -g KETTLE_BUFFER \"$head$argv[-1]$KETTLE_TAIL\"; "
            "set -g KETTLE_CURSOR (math $KETTLE_CURSOR + (string length -- $argv[-1])); "
            "end; end; "
            "set -l forward 1; __kettle_completion_cycle $forward >/dev/null; "
            "printf 'KETTLE_BUFFER=<%s>' (string escape -- \"$KETTLE_BUFFER\")",
            str(INTEGRATION / "kettle.fish"),
        ],
        "Fish singleton delimiter before a newline fixture",
        announce=False,
    )
    if b"KETTLE_BUFFER=<ordinary\\ \\nnext>" not in before_newline:
        raise RuntimeError(
            "Fish skipped the singleton delimiter before a newline: "
            f"{before_newline!r}"
        )
    print("Fish singleton delimiter before a newline fixture: PASS")

    check_fish_bindings(executable)


def fish_pty_environment() -> dict[str, str]:
    env = os.environ.copy()
    env.pop("TMUX", None)
    env.pop("STY", None)
    env.update(
        TERM="xterm-256color",
        TERM_PROGRAM="kettle",
        KETTLE_COMPLETION_OVERLAY="1",
        KETTLE_FISH_INTEGRATION=str(INTEGRATION / "kettle.fish"),
    )
    return env


def check_fish_bindings(executable: str) -> None:
    check_correlation_binding_ownership(executable, "fish")
    check_correlation_rescan_skips_unchanged_bindings(executable, "fish")

    # A real key-binding round trip, not just a helper call. Fish emits its
    # prompt event during an explicit `repaint`, so repainting after publishing
    # clears the list in the same Tab press. Use a capable terminal type so the
    # no-pager assertion cannot pass merely because Fish suppressed its pager
    # for TERM=dumb.
    import fcntl
    import pty
    import select
    import termios
    import time

    master, slave = pty.openpty()

    def own_controlling_terminal() -> None:
        os.setsid()
        fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

    process = subprocess.Popen(
        [
            executable,
            "--no-config",
            "-i",
            "-C",
            'source "$KETTLE_FISH_INTEGRATION"',
        ],
        cwd=ROOT,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=fish_pty_environment(),
        preexec_fn=own_controlling_terminal,
        close_fds=True,
    )
    os.close(slave)
    answered_queries: dict[bytes, int] = {}
    query_transcript = bytearray()
    terminal_queries = {
        b"\x1b[?u": b"\x1b[?0u",
        b"\x1b[>0q": b"\x1bP>|Kettle 3.0.1\x1b\\",
        b"\x1b]11;?\x1b\\": b"\x1b]11;rgb:1818/1818/2020\x1b\\",
        b"\x1bP+q696e646e\x1b\\": b"\x1bP0+r696e646e\x1b\\",
        b"\x1bP+q71756572792d6f732d6e616d65\x1b\\": (
            b"\x1bP0+r71756572792d6f732d6e616d65\x1b\\"
        ),
        b"\x1b[6n": b"\x1b[1;1R",
        b"\x1b[0c": b"\x1b[?1;2c",
    }

    def answer_queries(chunk: bytes) -> None:
        query_transcript.extend(chunk)
        for query, response in terminal_queries.items():
            observed = query_transcript.count(query)
            answered = answered_queries.get(query, 0)
            for _ in range(observed - answered):
                os.write(master, response)
            answered_queries[query] = observed

    def drain(seconds: float) -> bytes:
        deadline = time.monotonic() + seconds
        output = bytearray()
        while time.monotonic() < deadline:
            ready, _, _ = select.select([master], [], [], 0.05)
            if not ready:
                continue
            try:
                chunk = os.read(master, 65536)
                output.extend(chunk)
            except OSError:
                break
            answer_queries(chunk)
        return bytes(output)

    def drain_until(pattern: bytes, seconds: float = 5.0) -> bytes:
        deadline = time.monotonic() + seconds
        output = bytearray()
        compiled = re.compile(pattern)
        while time.monotonic() < deadline:
            ready, _, _ = select.select([master], [], [], 0.05)
            if not ready:
                continue
            try:
                chunk = os.read(master, 65536)
                output.extend(chunk)
            except OSError:
                break
            answer_queries(chunk)
            if compiled.search(output):
                break
        return bytes(output)

    def drain_until_completion(seconds: float) -> tuple[bytes, float]:
        started = time.monotonic()
        output = drain_until(
            rb"\x1b\]777;kettle-completion;4;(?:show|update);[^\x07]*\x07", seconds
        )
        return output, time.monotonic() - started

    def managed_prompt() -> bytes:
        pattern = rb"\x1b\]777;kettle-completion;4;sync;([0-9]+);3\x07"
        output = drain_until(pattern)
        sessions = re.findall(pattern, output)
        if not sessions:
            raise RuntimeError(
                "Fish prompt did not advertise Kettle-owned Tab and Shift-Tab: "
                f"{output[-1024:]!r}"
            )
        return sessions[-1]

    try:
        managed_prompt()
        os.write(
            master,
            b"function __kettle_probe_keep; "
            b"printf '\\nKETTLE_AMBIGUOUS_BUFFER=<%s>\\n' (commandline -b); "
            b"end; bind \\cg __kettle_probe_keep\n",
        )
        session_before_clear = managed_prompt()
        os.write(master, b"\x0c")
        after_clear = drain_until(rb"\x1b\[2J")
        if b"\x1b[2J" not in after_clear:
            raise RuntimeError(f"Fish Ctrl-L did not clear the screen: {after_clear[-512:]!r}")
        os.write(master, b"git ch\t")
        after_tab, initial_elapsed = drain_until_completion(5.0)
        # The private OSC is emitted before Fish has finished its complete key
        # binding. Drain a short quiet window as well; otherwise a pager drawn
        # immediately after the metadata escapes this assertion.
        after_tab += drain(0.25)
        sequences = re.findall(
            rb"\x1b\]777;kettle-completion;[^\x07]*\x07", after_tab
        )
        if (
            not sequences
            or b";show;" not in sequences[-1]
            or b";fish;ch;git%20ch;" not in sequences[-1]
            or b";checkout;" not in sequences[-1]
        ):
            raise RuntimeError(
                "Fish Tab did not leave its completion list visible: "
                f"{sequences[-3:]!r}; output tail={after_tab[-512:]!r}"
            )
        show_fields = sequences[-1][2:-1].split(b";")
        if len(show_fields) < 5 or show_fields[4] != session_before_clear:
            raise RuntimeError(
                "Fish Ctrl-L changed the prompt without preserving the managed session: "
                f"before={session_before_clear!r}, show={sequences[-1]!r}, "
                f"clear_tail={after_clear[-512:]!r}"
            )
        shell_output = re.sub(
            rb"\x1b\]777;kettle-completion;[^\x07]*\x07", b"", after_tab
        )
        if b"checkout" in shell_output:
            raise RuntimeError(
                "Fish drew its pager as well as Kettle's detached list: "
                f"{shell_output[-512:]!r}"
            )
        os.write(master, b"\x07")
        ambiguous_buffer = drain_until(rb"KETTLE_AMBIGUOUS_BUFFER=<[^>]*>", 5.0)
        if b"KETTLE_AMBIGUOUS_BUFFER=<git ch>" not in ambiguous_buffer:
            raise RuntimeError(
                "Fish's first ambiguous Tab edited the command line instead of staying detached: "
                f"{ambiguous_buffer[-1024:]!r}"
            )

        os.write(master, b"\x1b[Z")
        reverse_output = drain_until(
            rb"\x1b\]777;kettle-completion;[^\x07]*;update;[^\x07]*\x07", 5.0
        )
        # Allow Fish to finish redrawing the selected candidate onto the line
        # before sending Ctrl-C to clear the buffer for the next fixture.
        reverse_output += drain(0.25)
        reverse = re.findall(
            rb"\x1b\]777;kettle-completion;[^\x07]*\x07", reverse_output
        )
        reverse_fields = reverse[-1][2:-1].split(b";") if reverse else []
        version = reverse_fields[2] if len(reverse_fields) > 2 else b""
        reverse_header = {
            b"4": 14,
            b"3": 12,
            b"2": 10,
        }.get(version, 8)
        reverse_count = max(0, (len(reverse_fields) - reverse_header) // 2)
        selected_index = 8 if version in {b"3", b"4"} else 6
        selected_field = (
            reverse_fields[selected_index]
            if len(reverse_fields) > selected_index
            else b""
        )
        reverse_selected = (
            int(selected_field)
            if len(reverse_fields) >= reverse_header and selected_field.isdigit()
            else -1
        )
        if (
            not reverse
            or b";update;" not in reverse[-1]
            or b";fish;ch;git%20ch;" not in reverse[-1]
            or reverse_count < 2
            or reverse_selected != reverse_count - 1
        ):
            raise RuntimeError(
                "Fish Shift-Tab did not start at the final candidate: "
                f"{reverse[-3:]!r}"
            )

        # Exercise a real Fish editor buffer as well as the deterministic mock
        # above. An ordinary unique completion ends with one delimiter, while
        # Kettle's detached metadata remains the only list Fish publishes.
        os.write(master, b"\x03")
        drain(0.25)
        # The next Ctrl-C can interrupt the binding as soon as we read the buffer.
        os.write(
            master,
            b"function __kettle_probe_buffer; "
            b"set -l buffer (commandline -b); commandline -r ''; "
            b"printf '\\nKETTLE_SINGLETON_BUFFER=<%s>\\n' $buffer; end; "
            b"function kettle-singleton; end; "
            b"bind \\cg __kettle_probe_buffer; "
            b"complete -c kettle-singleton -f -a ordinary\n",
        )
        managed_prompt()
        os.write(master, b"kettle-singleton o\t")
        singleton_output, _ = drain_until_completion(5.0)
        os.write(master, b"\x07")
        singleton_output += drain_until(rb"KETTLE_SINGLETON_BUFFER=<[^>]*>", 5.0)
        if b"KETTLE_SINGLETON_BUFFER=<kettle-singleton ordinary >" not in singleton_output:
            raise RuntimeError(
                "Fish's real editor lost the ordinary singleton delimiter: "
                f"{singleton_output[-1024:]!r}"
            )
        if b";show;" not in singleton_output:
            raise RuntimeError(
                "Fish's real singleton edit did not publish the detached card: "
                f"{singleton_output[-1024:]!r}"
            )

        # A leading-dash candidate is data, not an `abbr --query` option.
        # Without the explicit option terminator, `--help` exits successfully
        # and incorrectly suppresses Fish's ordinary singleton delimiter.
        os.write(
            master,
            b"function kettle-option; end; "
            b"complete -c kettle-option -f -a --help\n",
        )
        managed_prompt()
        os.write(master, b"kettle-option --h\t")
        option_output, _ = drain_until_completion(5.0)
        os.write(master, b"\x07")
        option_output += drain_until(rb"KETTLE_SINGLETON_BUFFER=<[^>]*>", 5.0)
        if b"KETTLE_SINGLETON_BUFFER=<kettle-option --help >" not in option_output:
            raise RuntimeError(
                "Fish treated a leading-dash completion as an abbr option: "
                f"{option_output[-1024:]!r}"
            )
        if b";show;" not in option_output or b"string length:" in option_output:
            raise RuntimeError(
                "Fish did not publish a leading-dash completion cleanly: "
                f"{option_output[-1024:]!r}"
            )

        # The delimiter check reads the character after the cursor. On a
        # multi-line buffer it must index the whole buffer, not each line at
        # the whole-buffer offset; the probe prints one record per line.
        os.write(master, b"echo first\x1b\rkettle-singleton o\t")
        multiline_output, _ = drain_until_completion(5.0)
        os.write(master, b"\x07")
        multiline_output += drain_until(
            rb"KETTLE_SINGLETON_BUFFER=<kettle-singleton[^>]*>", 5.0
        )
        if (
            b"KETTLE_SINGLETON_BUFFER=<echo first>" not in multiline_output
            or b"KETTLE_SINGLETON_BUFFER=<kettle-singleton ordinary >"
            not in multiline_output
        ):
            raise RuntimeError(
                "Fish lost the singleton delimiter on a multi-line command line: "
                f"{multiline_output[-1024:]!r}"
            )

        # The prefix hint is the cursor's editor line up to the cursor. Right
        # after a line continuation that line is empty, not the line above.
        os.write(master, b"kettle-singleton \\\x1b\r\t")
        continuation_output, _ = drain_until_completion(5.0)
        os.write(master, b"\x07")
        # Fish can keep the leading escape on the continuation line.
        completed = rb"KETTLE_SINGLETON_BUFFER=<\\?ordinary >"
        continuation_output += drain_until(completed)
        if not re.search(completed, continuation_output):
            raise RuntimeError(
                f"Fish did not complete the continuation line: {continuation_output[-1024:]!r}"
            )
        continuation_shows = re.findall(
            rb"\x1b\]777;kettle-completion;4;show;[^\x07]*\x07", continuation_output
        )
        continuation_fields = (
            continuation_shows[-1][2:-1].split(b";") if continuation_shows else []
        )
        if (
            len(continuation_fields) < 12
            or continuation_fields[9] != b"fish"
            or continuation_fields[10] != b""
            or continuation_fields[11] != b""
        ):
            raise RuntimeError(
                "Fish reported the previous editor line as the completion prefix: "
                f"{continuation_shows[-1:]!r}"
            )

        os.write(
            master,
            b"function kettle-options; end; "
            b"complete -c kettle-options -f -a '--help --hidden'\n",
        )
        managed_prompt()
        os.write(master, b"kettle-options --h\t")
        option_list, _ = drain_until_completion(5.0)
        os.write(master, b"\x07")
        option_list += drain_until(rb"KETTLE_SINGLETON_BUFFER=<[^>]*>")
        option_sequences = re.findall(
            rb"\x1b\]777;kettle-completion;[^\x07]*\x07", option_list
        )
        if (
            b"KETTLE_SINGLETON_BUFFER=<kettle-options --h>" not in option_list
            or not option_sequences
            or b";show;" not in option_sequences[-1]
            or b";--help;" not in option_sequences[-1]
            or b";--hidden;" not in option_sequences[-1]
            or b"string length:" in option_list
        ):
            raise RuntimeError(
                "Fish did not publish an ambiguous leading-dash completion list: "
                f"{option_list[-1024:]!r}"
            )

        # Fish marks ~user completions DONT_ESCAPE_TILDES + NO_SPACE. Its
        # public provider output hides those flags, so this live editor check
        # catches both quoting the tilde and adding a delimiter.
        user = getpass.getuser()
        prefix = username_completion_prefix(executable, user)
        if prefix is None:
            print("Fish ~user singleton fixture: SKIP (no unique native prefix)")
        else:
            os.write(master, f"echo ~{prefix}\t".encode())
            user_output, _ = drain_until_completion(5.0)
            os.write(master, b"\x07")
            user_output += drain_until(rb"KETTLE_SINGLETON_BUFFER=<[^>]*>", 5.0)
            expected_user = f"KETTLE_SINGLETON_BUFFER=<echo ~{user}>".encode()
            if expected_user not in user_output:
                raise RuntimeError(
                    "Fish's ~user singleton lost its expandable native spelling: "
                    f"{user_output[-1024:]!r}"
                )

        os.write(
            master,
            b'fish_vi_key_bindings; source "$KETTLE_FISH_INTEGRATION"\n',
        )
        managed_prompt()
        os.write(
            master,
            b"bind -M custom x 'set -g fish_bind_mode insert'; "
            b"set -g fish_bind_mode custom\n",
        )
        custom_mode = drain_until(
            rb"\x1b\]777;kettle-completion;4;keymap;[0-9]+;0\x07", 5.0
        )
        if not re.search(
            rb"\x1b\]777;kettle-completion;4;keymap;[0-9]+;0\x07", custom_mode
        ):
            raise RuntimeError(
                "Fish custom mode did not withdraw Kettle's completion keys: "
                f"{custom_mode[-1024:]!r}"
            )
        # Wait for the post-command prompt sync before delivering `x`; `keymap`
        # fires mid-command when `fish_bind_mode` changes, before prompt setup.
        if not re.search(
            rb"\x1b\]777;kettle-completion;4;sync;[0-9]+;0\x07", custom_mode
        ):
            custom_mode += drain_until(
                rb"\x1b\]777;kettle-completion;4;sync;[0-9]+;0\x07", 5.0
            )
        if not re.search(
            rb"\x1b\]777;kettle-completion;4;sync;[0-9]+;0\x07", custom_mode
        ):
            raise RuntimeError(
                "Fish custom mode did not reach the next prompt before key delivery: "
                f"{custom_mode[-1024:]!r}"
            )
        os.write(master, b"x")
        insert_mode = drain_until(
            rb"\x1b\]777;kettle-completion;4;keymap;[0-9]+;3\x07", 5.0
        )
        if not re.search(
            rb"\x1b\]777;kettle-completion;4;keymap;[0-9]+;3\x07", insert_mode
        ):
            raise RuntimeError(
                "Fish Vi insert mode did not restore Kettle's completion keys: "
                f"{insert_mode[-1024:]!r}"
            )
        os.write(master, b"git ch\t")
        vi_output, vi_elapsed = drain_until_completion(5.0)
        vi_sequences = re.findall(
            rb"\x1b\]777;kettle-completion;[^\x07]*\x07", vi_output
        )
        if not vi_sequences or b";show;" not in vi_sequences[-1]:
            raise RuntimeError(
                "Fish Vi insert-mode Tab did not publish completions: "
                f"{vi_sequences[-3:]!r}; output tail={vi_output[-512:]!r}"
            )

        os.write(master, b"\x1b[D\t")
        moved_output, moved_elapsed = drain_until_completion(5.0)
        moved_cursor = re.findall(
            rb"\x1b\]777;kettle-completion;[^\x07]*\x07", moved_output
        )
        if not moved_cursor or b";show;" not in moved_cursor[-1]:
            raise RuntimeError(
                "Fish reused a completion cycle after the cursor moved: "
                f"{moved_cursor[-3:]!r}; output tail={moved_output[-512:]!r}"
            )

    finally:
        os.close(master)
        try:
            process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=2)
    print(
        "Fish interactive completion binding fixture: PASS "
        f"(default {initial_elapsed:.2f}s, Vi {vi_elapsed:.2f}s, "
        f"moved cursor {moved_elapsed:.2f}s)"
    )


def assert_powershell_prompt_order(output: bytes) -> None:
    rendered = output.split(b"KETTLE_PROMPT_ORDER_BEGIN", 1)[1].split(
        b"KETTLE_PROMPT_ORDER_END", 1
    )[0]
    markers = (b"\x1b]133;D;", b"\x1b]133;A;", b"USER-HEADER",
               b"USER-CONSOLE", b"USER-PROMPT", OSC_B)
    positions = [rendered.find(marker) for marker in markers]
    if any(position < 0 for position in positions) or positions != sorted(positions):
        raise RuntimeError("PowerShell must emit D and A before direct prompt output")


def check_powershell(executable: str) -> None:
    check_correlation_binding_ownership(executable, "ps1")
    common = [
        executable,
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ]
    cwd_output = run(
        [*common, str(FIXTURES / "powershell-cwd.ps1"),
         "-IntegrationPath", str(INTEGRATION / "kettle.ps1")],
        f"{Path(executable).name} cwd-hostname fixture",
    )
    if b"KETTLE_POWERSHELL_CWD_OK" not in cwd_output:
        raise RuntimeError("PowerShell cwd fixture omitted its success sentinel")
    token = b"0123456789abcdef0123456789abcdef"
    for replacement in ["Arm", "Enter", "Vi"]:
        correlation = run(
            [*common, str(FIXTURES / "powershell-correlation.ps1"), "-IntegrationPath", str(INTEGRATION / "kettle.ps1"), "-ReplaceBinding", replacement],
            f"{Path(executable).name} correlation token fixture ({replacement})", announce=False,
        )
        for mark in [b"\x1b]133;C;kettle=" + token + b"\x07", b"\x1b]133;D;7;kettle=" + token + b"\x07", b"KETTLE_POWERSHELL_CORRELATION_OK"]:
            if mark not in correlation:
                raise RuntimeError(f"PowerShell omitted correlation marker: {mark!r}")
        print(f"{Path(executable).name} correlation token fixture ({replacement}): PASS")
    prompt_output = run(
        [
            *common,
            str(FIXTURES / "powershell-prompt.ps1"),
            "-IntegrationPath",
            str(INTEGRATION / "kettle.ps1"),
        ],
        f"{Path(executable).name} prompt-status fixture",
    )
    prompt_mark = re.search(rb"\x1b\]133;A(?:;kettle=1;shell=powershell|;kettle=0)?\x07", prompt_output)
    prompt_start = prompt_mark.start() if prompt_mark else -1
    user_prompt = prompt_output.find(b"USER-PROMPT")
    prompt_end = prompt_output.find(OSC_B)
    if not (0 <= prompt_start < user_prompt < prompt_end):
        raise RuntimeError(
            "PowerShell prompt markers were not ordered A, rendered prompt, B: "
            f"{prompt_output!r}"
        )
    if b"KETTLE_POWERSHELL_PROMPT_OK" not in prompt_output:
        raise RuntimeError("PowerShell prompt fixture omitted its success sentinel")
    assert_powershell_prompt_order(prompt_output)
    syncs = re.findall(
        rb"\x1b\]777;kettle-completion;4;sync;([0-9]+);([0-3])\x07",
        prompt_output,
    )
    if not syncs or any(int(session) <= 0 for session, _keys in syncs):
        raise RuntimeError(
            "PowerShell prompt omitted a valid v4 completion-session sync: "
            f"{prompt_output!r}"
        )

    handlers_output = run(
        [
            *common,
            str(FIXTURES / "powershell-prompt-handlers.ps1"),
            "-IntegrationPath",
            str(INTEGRATION / "kettle.ps1"),
        ],
        f"{Path(executable).name} prompt key-handler fixture",
    )
    if b"KETTLE_POWERSHELL_PROMPT_HANDLERS_OK" not in handlers_output:
        raise RuntimeError("PowerShell prompt key-handler fixture omitted its success sentinel")

    enter_output = run(
        [
            *common,
            str(FIXTURES / "powershell-enter.ps1"),
            "-IntegrationPath",
            str(INTEGRATION / "kettle.ps1"),
        ],
        f"{Path(executable).name} Enter-handler preservation fixture",
    )
    if b"KETTLE_POWERSHELL_ENTER_OK" not in enter_output:
        raise RuntimeError("PowerShell Enter fixture omitted its success sentinel")

    completion_output = run(
        [
            *common,
            str(FIXTURES / "powershell-completion.ps1"),
            "-IntegrationPath",
            str(INTEGRATION / "kettle.ps1"),
        ],
        f"{Path(executable).name} Unicode completion field fixture",
    )
    if b"KETTLE_POWERSHELL_COMPLETION_OK" not in completion_output:
        raise RuntimeError("PowerShell completion fixture omitted its success sentinel")

    enabled_output = run(
        [
            *common,
            str(FIXTURES / "powershell-completion-enabled.ps1"),
            "-IntegrationPath",
            str(INTEGRATION / "kettle.ps1"),
        ],
        f"{Path(executable).name} completion binding fixture",
    )
    if b"KETTLE_POWERSHELL_COMPLETION_ENABLED_OK" not in enabled_output:
        raise RuntimeError("PowerShell enabled completion fixture omitted its success sentinel")
    pages = re.findall(
        rb"\x1b\]777;kettle-completion;[^\x07]*\x07", enabled_output
    )
    expected_update = [
        b"777",
        b"kettle-completion",
        b"4",
        b"update",
        b"12",
        b"1",
        b"7",
        b"completion",
        b"1",
        b"powershell",
        b"",
        b"",
        b"64",
        b"66",
        b"item-65",
        b"description-65",
        b"item-66",
        b"description-66",
    ]
    page_fields = [page[2:-1].split(b";") for page in pages]
    if expected_update not in page_fields:
        raise RuntimeError(
            "PowerShell did not publish a structurally valid request-numbered second page: "
            f"{page_fields!r}"
        )
    lifecycle = {
        (fields[3], fields[4], fields[6])
        for fields in page_fields
        if len(fields) >= 7 and fields[2] == b"4" and fields[3] in {b"show", b"update"}
    }
    if (b"show", b"21", b"1") not in lifecycle or (
        b"update",
        b"21",
        b"2",
    ) not in lifecycle:
        raise RuntimeError(
            "PowerShell real-cycle mock did not advance and publish requests 1 then 2: "
            f"{page_fields!r}"
        )


CODEX_STAND_IN = "/kettle-stand-in/bin/kettle"
CODEX_FORWARDED = "<agent-setup><--launch-codex><--><a b><*><>"


def codex_startup(temporary: Path) -> tuple[Path, str, Path]:
    """Lay out Kettle's Codex startup as a pane gets it, naming a stand-in
    Kettle that prints its arguments: the zsh startup file's directory, the
    fish code, and an empty home."""
    kettle = temporary / "bin" / "kettle"
    kettle.parent.mkdir(parents=True)
    kettle.write_text("#!/bin/sh\nprintf '<%s>' \"$@\"\n", encoding="utf-8")
    kettle.chmod(0o755)
    zsh = temporary / "shim" / "zsh"
    zsh.mkdir(parents=True)
    text = (FIXTURES / "codex-zshenv").read_text(encoding="utf-8")
    (zsh / ".zshenv").write_text(text.replace(CODEX_STAND_IN, str(kettle)), encoding="utf-8")
    fish = (FIXTURES / "codex-init.fish").read_text(encoding="utf-8")
    home = temporary / "home"
    (home / ".config" / "fish" / "functions").mkdir(parents=True)
    return zsh, fish.replace(CODEX_STAND_IN, str(kettle)), home


def codex_run(
    command: list[str],
    home: Path,
    variables: dict[str, str],
    stdin: str = "",
) -> tuple[str, str]:
    """Run a shell with only a pane's variables and `stdin` as its input;
    return its output and the trace its user startup files wrote."""
    trace = home / "trace"
    trace.unlink(missing_ok=True)
    environment = {"HOME": str(home), "TERM": "dumb", "PATH": "/usr/bin:/bin", **variables}
    result = subprocess.run(
        command,
        env=environment,
        input=stdin.encode("utf-8"),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        # Interactive zsh can read /dev/tty even when stdin is a pipe.
        start_new_session=True,
        timeout=20,
        check=False,
    )
    output = result.stdout.decode("utf-8", errors="replace")
    return output, trace.read_text(encoding="utf-8") if trace.exists() else ""


def assert_codex_marker(output: str, state: str, label: str) -> None:
    """The marker names the defining shell, and remains exported to children."""
    pid = re.search(r"(?m)^SHELL_PID=([1-9][0-9]*)$", output)
    if pid is None:
        raise RuntimeError(f"{label} omitted the shell's PID: {output!r}")
    expected = f"{state}:{pid[1]}" if state else ""
    for prefix in ("OWN=", "CHILD_OWN="):
        if prefix + expected not in output.splitlines():
            raise RuntimeError(f"{label} omitted {prefix + expected!r}: {output!r}")


def check_codex_zsh(executable: str) -> None:
    """Kettle's .zshenv restores ZDOTDIR exactly, runs the user's startup
    files once each from where zsh would have found them, and defines codex
    before the first prompt, forwarding every argument, only in an
    interactive shell that has none, an autoloadable one included."""
    with tempfile.TemporaryDirectory(prefix="kettle codex ") as temporary:
        shim, _, home = codex_startup(Path(temporary))
        (home / ".zshenv").write_text('print -r -- zshenv >> "$HOME/trace"\n', encoding="utf-8")
        (home / ".zshrc").write_text('print -r -- zshrc >> "$HOME/trace"\n', encoding="utf-8")

        def borrowed(original: str | None) -> dict[str, str]:
            return {
                "ZDOTDIR": str(shim),
                "KETTLE_ZDOTDIR": original or "",
                "KETTLE_ZDOTDIR_SET": "1" if original is not None else "",
            }

        marker_probe = (
            'printf "\\nSHELL_PID=%s\\n" "$$"\n'
            'printf "\\nOWN=%s\\n" "${KETTLE_OWN_CODEX-unset}"\n'
            'command sh -c \'printf "\\nCHILD_OWN=%s\\n" "$KETTLE_OWN_CODEX"\'\n'
        )
        output, trace = codex_run(
            [executable, "-i"],
            home,
            {**borrowed(None), "KETTLE_OWN_CODEX": "1:999999"},
            'print -r -- "ZDOTDIR=${ZDOTDIR-unset} saved=${KETTLE_ZDOTDIR_SET-gone}"\n'
            'whence -w codex\n' + marker_probe + 'codex "a b" "*" ""\nexit\n',
        )
        assert_codex_marker(output, "0", "Codex zsh startup")
        if (
            "ZDOTDIR=unset saved=gone" not in output
            or "codex: function" not in output
            or CODEX_FORWARDED not in output
            or trace != "zshenv\nzshrc\n"
        ):
            raise RuntimeError(f"Codex zsh startup: {output!r} trace {trace!r}")
        output, trace = codex_run(
            [executable, "-i"],
            home,
            borrowed(""),
            'print -r -- "ZDOTDIR=[${ZDOTDIR-unset}]"\nexit\n',
        )
        if "ZDOTDIR=[]" not in output or trace != "" or "no such file" in output:
            raise RuntimeError(f"Codex zsh empty ZDOTDIR: {output!r} trace {trace!r}")
        output, _ = codex_run([executable, "-c", "whence -w codex"], home, borrowed(None))
        if "codex: none" not in output:
            raise RuntimeError(f"Codex zsh non-interactive: {output!r}")
        (home / ".zshrc").write_text("alias codex='codex --alias-arg'\n", encoding="utf-8")
        output, _ = codex_run(
            [executable, "-i"], home,
            {**borrowed(None), "KETTLE_OWN_CODEX": "1:999999"},
            marker_probe + 'print -r -- "FUNCTION=${+functions[codex]}"\ncodex\nexit\n',
        )
        assert_codex_marker(output, "", "Codex zsh alias")
        if "FUNCTION=1" not in output or "<agent-setup><--launch-codex><--><--alias-arg>" not in output:
            raise RuntimeError(f"Codex zsh alias did not reach Kettle's function: {output!r}")
        (home / "functions").mkdir()
        (home / "functions" / "codex").write_text("print -r -- autoloaded\n", encoding="utf-8")
        (home / ".zshrc").write_text(
            "fpath=($HOME/functions $fpath)\nautoload -Uz codex\n", encoding="utf-8"
        )
        output, _ = codex_run(
            [executable, "-i"],
            home,
            {**borrowed(None), "KETTLE_OWN_CODEX": "0:999999"},
            marker_probe + 'codex\nexit\n',
        )
        assert_codex_marker(output, "1", "Codex zsh autoloadable codex")
        if "autoloaded" not in output or "<agent-setup>" in output:
            raise RuntimeError(f"Codex zsh autoloadable codex: {output!r}")
    print("Codex zsh startup: PASS")


def check_codex_fish(executable: str) -> None:
    """Kettle's fish code runs after the user's configuration, which it
    leaves as it is, XDG_DATA_DIRS included, and defines codex, forwarding
    every argument, only in an interactive shell that has none, an
    autoloadable one included."""
    with tempfile.TemporaryDirectory(prefix="kettle codex ") as temporary:
        _, code, home = codex_startup(Path(temporary))
        (home / ".config" / "fish" / "config.fish").write_text(
            'echo config >> "$HOME/trace"\n', encoding="utf-8"
        )
        fish = [executable, "-C", code]
        show_xdg = 'set -q XDG_DATA_DIRS; and echo "XDG=$XDG_DATA_DIRS"; or echo XDG=unset'

        def xdg(command: list[str]) -> str:
            """XDG_DATA_DIRS as an interactive fish leaves it. The system's
            own fish configuration may set it (snapd's does), so Kettle's
            code is compared with the same fish without it."""
            output, _ = codex_run([*command, "-i", "-c", show_xdg], home, {})
            return next((line for line in output.splitlines() if line.startswith("XDG=")), output)

        marker_probe = (
            'echo SHELL_PID=$fish_pid; echo OWN=$KETTLE_OWN_CODEX; '
            'command sh -c \'printf "CHILD_OWN=%s\\n" "$KETTLE_OWN_CODEX"\'; '
        )
        probe = f"{show_xdg}; type -t codex; {marker_probe}codex 'a b' '*' ''"
        output, trace = codex_run([*fish, "-i", "-c", probe], home, {"KETTLE_OWN_CODEX": "1:999999"})
        assert_codex_marker(output, "0", "Codex fish startup")
        if (
            xdg([executable]) not in output.splitlines()
            or "function" not in output
            or CODEX_FORWARDED not in output
            or trace != "config\n"
        ):
            raise RuntimeError(f"Codex fish startup: {output!r} trace {trace!r}")
        conf = home / ".config" / "fish" / "conf.d"
        conf.mkdir()
        (conf / "paths.fish").write_text("set -gx XDG_DATA_DIRS /opt/share\n", encoding="utf-8")
        with_kettle, without = xdg(fish), xdg([executable])
        if not with_kettle.startswith("XDG=/opt/share") or with_kettle != without:
            raise RuntimeError(f"Codex fish user XDG_DATA_DIRS: {with_kettle!r}, without Kettle {without!r}")
        output, _ = codex_run([*fish, "-c", "type -q codex; and echo yes; or echo no"], home, {})
        if not output.rstrip().endswith("no"):
            raise RuntimeError(f"Codex fish non-interactive: {output!r}")
        (home / ".config" / "fish" / "config.fish").write_text(
            "abbr --add codex codex --alias-arg\n", encoding="utf-8"
        )
        output, _ = codex_run(
            [*fish, "-i", "-c", probe], home, {"KETTLE_OWN_CODEX": "1:999999"}
        )
        assert_codex_marker(output, "0", "Codex fish abbreviation")
        if "function" not in output or CODEX_FORWARDED not in output:
            raise RuntimeError(f"Codex fish abbreviation suppressed Kettle's function: {output!r}")
        (home / ".config" / "fish" / "functions" / "codex.fish").write_text(
            "function codex\n    echo mine\nend\n", encoding="utf-8"
        )
        output, _ = codex_run(
            [*fish, "-i", "-c", marker_probe + "codex"], home, {"KETTLE_OWN_CODEX": "0:999999"}
        )
        assert_codex_marker(output, "1", "Codex fish autoloadable codex")
        if "mine" not in output or "<agent-setup>" in output:
            raise RuntimeError(f"Codex fish autoloadable codex: {output!r}")
    print("Codex fish startup: PASS")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--fish-only", action="store_true", help="Require Fish and run only its fixtures")
    fish_only = parser.parse_args().fish_only
    check_no_inline_completion_fallbacks()

    fish = shutil.which("fish")
    if fish is None:
        if fish_only:
            parser.error("Fish is required for --fish-only")
        print("fish fixture: SKIP (fish unavailable; Linux CI is the required native leg)")
    else:
        check_fish(fish)
        if os.name != "nt":
            check_codex_fish(fish)
    if fish_only:
        print("Fish integration fixtures PASSED")
        return 0

    system = platform.system()

    if system == "Darwin":
        check_zsh("/bin/zsh")
        check_codex_zsh("/bin/zsh")
        check_bash("/bin/bash", require_32=True)
        # The shipped 3.2 skips the widget and re-scan checks; a newer Bash on
        # PATH runs them.
        newer_bash = shutil.which("bash")
        if newer_bash is not None and Path(newer_bash).resolve() != Path("/bin/bash"):
            check_bash_command_markers(newer_bash, subprocess.check_output([newer_bash, "--version"]))
            check_bash_prompt_history(newer_bash)
            check_bash_widget_command_marks(newer_bash)
            check_bash_readline_line_cleanup(newer_bash)
            check_correlation_rescan_skips_unchanged_bindings(newer_bash, "bash")
    elif os.name != "nt":
        zsh = shutil.which("zsh")
        if zsh is None:
            print("zsh fixture: SKIP (zsh unavailable; macOS CI is the required native leg)")
        else:
            check_zsh(zsh)
            check_codex_zsh(zsh)
        bash = shutil.which("bash")
        if bash is None:
            raise RuntimeError("Bash fixture requires bash")
        check_bash(bash, require_32=False)

    powershells: list[str] = []
    if os.name == "nt":
        for name in ("powershell.exe", "pwsh.exe"):
            executable = shutil.which(name)
            if executable is not None:
                powershells.append(executable)
        if not powershells:
            raise RuntimeError("PowerShell fixture requires powershell.exe or pwsh.exe")
    else:
        pwsh = shutil.which("pwsh")
        if pwsh is not None:
            powershells.append(pwsh)
        else:
            print("PowerShell fixture: SKIP (pwsh unavailable; Windows CI is required)")

    for executable in powershells:
        check_powershell(executable)

    print("shell-integration fixtures PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
