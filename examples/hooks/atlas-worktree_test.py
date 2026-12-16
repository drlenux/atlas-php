#!/usr/bin/env python3
"""Checks of the atlas-worktree.py hook through the command registered for Claude Code.

Run: python3 examples/hooks/atlas-worktree_test.py
"""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

EXAMPLES = Path(__file__).resolve().parent.parent
ENV = {**os.environ, "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}


def registered_command():
    settings = json.loads((EXAMPLES / "claude-settings.hooks.json").read_text())
    return next(hook["command"] for entry in settings["hooks"]["PreToolUse"]
                for hook in entry["hooks"] if "atlas-worktree.py" in hook["command"])


class AtlasWorktreeHookTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.main = Path(temporary.name).resolve() / "my app"
        self.main.mkdir()
        self.git("init", "-q")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.com",
                 "commit", "-q", "--allow-empty", "-m", "start")
        self.linked = self.main / ".claude/worktrees/feature"
        self.git("worktree", "add", "-q", str(self.linked))
        # As in a consumer project: `.atlas` is ignored, so worktrees do not have it.
        hooks = self.main / ".atlas/hooks"
        hooks.mkdir(parents=True)
        shutil.copy(EXAMPLES / "hooks/atlas-worktree.py", hooks)

    def git(self, *arguments):
        subprocess.run(["git", "-C", str(self.main), *arguments], check=True, env=ENV,
                       capture_output=True)

    def call(self, cwd, tool="mcp__atlas__atlas_search", project=None, **arguments):
        """Arguments the tool is called with after the hook."""
        payload = {"tool_name": tool, "tool_input": arguments, "cwd": str(cwd)}
        result = subprocess.run(registered_command(), shell=True, input=json.dumps(payload),
                                cwd=cwd, env={**ENV, "CLAUDE_PROJECT_DIR": str(project or self.main)},
                                capture_output=True, text=True)
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        if not result.stdout:
            return arguments
        output = json.loads(result.stdout)["hookSpecificOutput"]
        self.assertNotIn("permissionDecision", output)
        return output["updatedInput"]

    def test_call_from_a_worktree_gets_its_folder(self):
        self.assertEqual(self.call(self.linked, query="X"),
                         {"query": "X", "worktree": str(self.linked)})
        nested = self.linked / "app/models"
        nested.mkdir(parents=True)
        self.assertEqual(self.call(nested, query="X")["worktree"], str(nested))

    def test_session_started_in_the_worktree_finds_the_hook(self):
        self.assertEqual(self.call(self.linked, project=self.linked, query="X")["worktree"],
                         str(self.linked))

    def test_call_from_the_main_checkout_is_untouched(self):
        self.assertEqual(self.call(self.main, query="X"), {"query": "X"})

    def test_explicit_worktree_wins(self):
        self.assertEqual(self.call(self.linked, query="X", worktree="main")["worktree"], "main")

    def test_corrections_are_untouched(self):
        self.assertEqual(self.call(self.linked, tool="mcp__atlas__atlas_correct", text="X"),
                         {"text": "X"})


if __name__ == "__main__":
    unittest.main()
