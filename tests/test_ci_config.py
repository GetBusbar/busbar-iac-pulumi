"""CI must run on the native (Mac host) class and bound the Go test run (a stuck run once burned the 1h job timeout)."""
from pathlib import Path
import re
import os
import subprocess
import tempfile
import unittest

CI = (Path(__file__).resolve().parent.parent / ".gitlab-ci.yml").read_text()


ROOT = Path(__file__).resolve().parents[1]
RUN = ROOT / "ci/run.sh"
COMMANDS = [
    "provider:build ./...", "provider:vet ./...", "provider:test -timeout 20m ./...",
    "sdk:build ./...", "sdk:vet ./...", "sdk:test -timeout 20m ./...",
    "repo:-m unittest discover -s tests -p test_*.py",
]


class CiConfigTests(unittest.TestCase):
    def test_default_tag_is_native(self):
        match = re.search(r"^default:\n(?:  .*\n)*?  tags: \[(.*?)\]", CI, re.M)
        self.assertIsNotNone(match)
        self.assertEqual(match.group(1), "native")

    def test_go_toolchain_matches_darwin_arm64(self):
        self.assertIn("darwin-arm64.tar.gz", CI)
        self.assertNotIn("linux-amd64", CI)
        self.assertIn("e3a42e67a7a8acf450ebada2b074c7ca863000ca514907b7185b45e8f5cdff57", CI)

    def test_one_ordinary_job(self):
        jobs = re.findall(r"^([a-z][a-z-]*):$", CI, re.M)
        self.assertEqual(jobs, ["workflow", "default", "variables", "ci"])
        self.assertIn("    - sh ci/run.sh", CI)

    def test_checks_and_fail_fast(self):
        self.assertTrue(RUN.is_file(), "sequential CI entry point missing")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for directory in ("provider", "sdk", "bin"):
                (root / directory).mkdir()
            stub = """#!/bin/sh
name=${PWD##*/}
[ "$name" = sdk ] || [ "$name" = provider ] || name=repo
printf '%s:%s\\n' "$name" "$*" >> "$LOG"
count=$(wc -l < "$LOG" | tr -d ' ')
[ "$count" != "$FAIL_AT" ] || exit 19
"""
            for executable in ("go", "python3"):
                path = root / "bin" / executable
                path.write_text(stub)
                path.chmod(0o755)
            for failure in range(8):
                with self.subTest(failure=failure):
                    log = root / "commands"
                    log.write_text("")
                    env = dict(os.environ, PATH=str(root / "bin") + ":" + os.environ["PATH"],
                               LOG=str(log), FAIL_AT=str(failure))
                    result = subprocess.run(["sh", str(RUN)], cwd=root, env=env,
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 19 if failure else 0, result.stderr)
                    expected = COMMANDS[:failure] if failure else COMMANDS
                    self.assertEqual(log.read_text().splitlines(), expected)


if __name__ == "__main__":
    unittest.main()
