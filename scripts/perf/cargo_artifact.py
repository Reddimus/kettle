"""Build a benchmark executable and select it from Cargo's artifact messages."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


def build(repo: Path, package: str, *, profile: str | None = None) -> Path:
    profile_args = ["--release"] if profile is None else ["--profile", profile]
    result = subprocess.run(
        ["cargo", "build", "--locked", *profile_args, "-p", package, "--bin", package,
         "--message-format=json-render-diagnostics"],
        cwd=repo, check=True, stdout=subprocess.PIPE, encoding="utf-8",
    )
    executables = set()
    for line in result.stdout.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(message, dict) or message.get("reason") != "compiler-artifact":
            continue
        target, executable = message.get("target"), message.get("executable")
        if (isinstance(target, dict) and target.get("name") == package
                and target.get("kind") == ["bin"] and isinstance(executable, str) and executable):
            executables.add((repo / executable).resolve())
    if len(executables) != 1:
        raise ValueError(f"Cargo reported {len(executables)} executables for {package}, expected one")
    executable = executables.pop()
    if not executable.is_file() or not os.access(executable, os.X_OK):
        raise ValueError(f"Cargo reported an executable that cannot be run: {executable}")
    return executable


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", help="Cargo package and binary name")
    parser.add_argument("--profile", help="Cargo profile (default: release)")
    args = parser.parse_args()
    try:
        print(build(Path(__file__).resolve().parents[2], args.package, profile=args.profile))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"cargo_artifact.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
