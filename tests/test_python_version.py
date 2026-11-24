import json
from pathlib import Path
import re
import unittest


class PythonVersionTests(unittest.TestCase):
    def test_pulumi_dependency_meets_generator_runtime_floor(self):
        # pkg/v3 v3.251.0 python.MinimumValidSDKVersion is >=3.231.0,<4.0.0.
        root = Path(__file__).resolve().parents[1]
        setup = (root / "sdk/python/setup.py").read_text()
        match = re.search(r"^[ \t]*'pulumi>=(\d+)\.(\d+)\.(\d+),<4\.0\.0',[ \t]*$",
                          setup, re.MULTILINE)
        self.assertIsNotNone(match, "expected a Pulumi SDK requirement in setup.py")
        self.assertGreaterEqual(tuple(map(int, match.groups())), (3, 231, 0),
                                "regenerate Python SDK with the generator's minimum Pulumi version")

    def test_python_generator_uses_release_version(self):
        root = Path(__file__).resolve().parents[1]
        schema = json.loads((root / "provider/cmd/pulumi-resource-busbar/schema-embed.json").read_text())
        self.assertTrue(schema["language"]["python"].get("respectSchemaVersion", False))


if __name__ == "__main__":
    unittest.main()
