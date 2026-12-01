"""Compact `--nodes` lines: receiver, resolution and short conditions stay, comments go."""
import importlib.util
import json
import sys
import unittest
from pathlib import Path

_SPEC = importlib.util.spec_from_file_location(
    "atlas_grep", Path(__file__).with_name("atlas-grep.py")
)
atlas_grep = importlib.util.module_from_spec(_SPEC)
sys.modules["atlas_grep"] = atlas_grep
_SPEC.loader.exec_module(atlas_grep)

compact = atlas_grep._compact_node_line


class CompactNodeLine(unittest.TestCase):
    def test_short_line_is_unchanged(self):
        line = (
            "common/models/BonusCod.php:399: call_site $this->checkLifetime() [resolved] "
            "if(!($this->used_type != $typeToUse)) receiver_class=common\\models\\BonusCod "
            "| id=call_site:m:1 rev=2"
        )
        self.assertEqual(compact(line), line)

    def test_long_condition_keeps_receiver_resolution_and_identity(self):
        body = " && ".join(["$freespin->isEnded()"] * 20)
        line = (
            "common/models/BackgroundGameProcess.php:177: call_site $freespin->isEnded() "
            f"[resolved] if({body}) receiver_class=common\\models\\Freespin "
            "| id=call_site:m:1 rev=2"
        )
        out = compact(line)
        self.assertIn("[resolved]", out)
        self.assertIn("receiver_class=common\\models\\Freespin", out)
        self.assertIn("| id=call_site:m:1 rev=2", out)
        self.assertLess(out.count("$freespin->isEnded()"), 20)
        condition = out.split(" receiver_class=", 1)[0]
        self.assertTrue(condition.endswith("…)"), condition)

    def test_comments_inside_a_condition_are_dropped(self):
        raw = (
            '$qty > 0 /* legacy: keep until sync */ && $url == "http://x" '
            "&& // skip ended\n!$fs->isEnded()"
        )
        cond = " ".join(raw.split())
        line = (
            f"a.php:10: call_site $fs->isEnded() [resolved] if({cond}) "
            "receiver_class=FS | id=x"
        )
        out = compact(line)
        self.assertNotIn("legacy", out)
        self.assertNotIn("skip ended", out)
        self.assertIn("$qty > 0", out)
        self.assertIn('http://x', out)
        self.assertIn("!$fs->isEnded()", out)
        self.assertIn("receiver_class=FS", out)
        self.assertIn("[resolved]", out)

    def test_only_two_innermost_conditions_remain(self):
        line = (
            "a.php:1: call_site foo() [resolved] "
            "if($outer) if($middle) if($inner) receiver_class=A | id=i"
        )
        out = compact(line)
        self.assertNotIn("if($outer)", out)
        self.assertIn("…", out)
        self.assertIn("if($middle)", out)
        self.assertIn("if($inner)", out)
        self.assertIn("receiver_class=A", out)

    def test_commented_expression_is_shortened(self):
        comment = " ".join(["player loses the wager remainder"] * 30)
        line = (
            "a.php:4: call_site call_site [unresolved] commented "
            f"expression={json.dumps(comment)} receiver_class=common\\models\\UserBonus | id=c"
        )
        out = compact(line)
        self.assertIn("[unresolved]", out)
        self.assertIn("commented", out)
        self.assertIn("receiver_class=common\\models\\UserBonus", out)
        self.assertIn("| id=c", out)
        self.assertLess(len(out), len(line) - 200)
        value = out.split("expression=", 1)[1].split(" receiver_class=", 1)[0]
        text = json.loads(value) if value.startswith('"') else value
        self.assertLessEqual(len(text), 100)
        self.assertTrue(text.endswith("…"))


if __name__ == "__main__":
    unittest.main()
