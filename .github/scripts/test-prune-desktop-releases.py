import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("retention", Path(__file__).with_name("prune-desktop-releases.py"))
retention = importlib.util.module_from_spec(spec)
spec.loader.exec_module(retention)

def releases(*versions):
    return [{"tag_name": f"v{v}-{p}", "draft": False, "prerelease": False}
            for v in versions for p in ("macos-arm64", "windows-x64")]

class RetentionTests(unittest.TestCase):
    def test_numeric_order_and_both_platforms(self):
        rows = releases("1.2.8", "1.2.9", "1.2.10", "1.2.17")
        kept, obsolete = retention.plan(rows, (1, 2, 17))
        self.assertEqual(kept, [(1, 2, 17), (1, 2, 10), (1, 2, 9)])
        self.assertEqual(set(obsolete), {"v1.2.8-macos-arm64", "v1.2.8-windows-x64"})

    def test_skip_drafts_previews_and_unrelated(self):
        rows = releases("1.2.15", "1.2.16", "1.2.17")
        rows += [{"tag_name": "v1.2.1-macos-arm64", "draft": True},
                 {"tag_name": "v1.2.2-macos-arm64", "prerelease": True},
                 {"tag_name": "unrelated"}]
        self.assertEqual(retention.plan(rows, (1, 2, 17))[1], [])

    def test_incomplete_and_stale_release_refused(self):
        with self.assertRaises(ValueError):
            retention.plan(releases("1.2.17")[:1], (1, 2, 17))
        with self.assertRaises(ValueError):
            retention.plan(releases("1.2.17", "1.2.18"), (1, 2, 17))

if __name__ == "__main__":
    unittest.main()
