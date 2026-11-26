"""CI must run on the arm on-prem pool and bound the Go test run (a stuck run once burned the 1h job timeout)."""
from pathlib import Path
import re
import unittest

CI = (Path(__file__).resolve().parent.parent / ".gitlab-ci.yml").read_text()


class CiConfigTests(unittest.TestCase):
    def test_default_tag_is_arm(self):
        match = re.search(r"^default:\n(?:  .*\n)*?  tags: \[(.*?)\]", CI, re.M)
        self.assertIsNotNone(match)
        self.assertEqual(match.group(1), "arm")

    def test_go_toolchain_matches_arm64(self):
        self.assertIn("linux-arm64.tar.gz", CI)
        self.assertNotIn("linux-amd64", CI)
        self.assertIn("6c2f29b458b5add0835f18b776f69c8881a6d88428f1484a6da55755e620757e", CI)

    def test_go_tests_have_a_timeout(self):
        tests = re.findall(r"^\s+- go test (.*)$", CI, re.M)
        self.assertEqual(len(tests), 2)
        for command in tests:
            self.assertRegex(command, r"-timeout \d+m")


if __name__ == "__main__":
    unittest.main()
