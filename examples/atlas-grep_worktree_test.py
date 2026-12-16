"""WORKTREE-07, INDEX-12: atlas-grep.py started in or pointed at a linked git worktree."""
import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("atlas-grep.py")


class Atlas(http.server.BaseHTTPRequestHandler):
    requests: list = []
    answer = {"isError": False, "text": "# index state=completed\n"}

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        Atlas.requests.append(body["params"]["arguments"])
        content = [{"type": "text", "text": Atlas.answer["text"]}]
        result = {"content": content, "isError": Atlas.answer["isError"]}
        reply = json.dumps({"jsonrpc": "2.0", "id": 1, "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(reply)))
        self.end_headers()
        self.wfile.write(reply)

    def log_message(self, *args):
        pass


def git(root: Path, *arguments: str) -> None:
    identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    # The developer's own settings may sign commits and wait for a key.
    env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
    subprocess.run(["git", *identity, *arguments], cwd=root, env=env, check=True, capture_output=True, timeout=30)


class Worktree(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        base = Path(self.temp.name).resolve()
        self.main = base / "project"
        (self.main / "app/runtime").mkdir(parents=True)
        (self.main / "app/a.php").write_text("<?php // needle main\n")
        (self.main / "app/runtime/x.php").write_text("<?php // needle excluded\n")
        git(self.main, "init", "-q")
        git(self.main, "add", ".")
        git(self.main, "commit", "-qm", "init")
        (self.main / ".atlas").mkdir()
        self.setup("watch: [app]")
        self.inner = self.main / ".claude/worktrees/inner"
        self.outer = base / "outer"
        for checkout in (self.inner, self.outer):
            git(self.main, "worktree", "add", "-q", str(checkout))
            (checkout / "app/a.php").write_text(f"<?php // needle {checkout.name}\n")
        self.server = http.server.HTTPServer(("127.0.0.1", 0), Atlas)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        Atlas.requests = []
        Atlas.answer = {"isError": False, "text": "# index state=completed\n"}

    def setup(self, index: str) -> None:
        (self.main / ".atlas/setup.yaml").write_text(
            f"version: 1\nexclude:\n  - '*/runtime'\nindex:\n  {index}\n"
        )

    def grep(self, cwd: Path, *arguments: str) -> subprocess.CompletedProcess:
        # A copy in .atlas, as the installer makes it: the script finds its project by location.
        script = self.main / ".atlas/atlas-grep.py"
        script.write_text(SCRIPT.read_text())
        env = {
            **os.environ,
            "ATLAS_AGENT_TOKEN": "agent",
            "ATLAS_URL": f"http://127.0.0.1:{self.server.server_port}",
        }
        return subprocess.run(
            [sys.executable, str(script), *arguments], cwd=cwd, env=env, capture_output=True, text=True, timeout=30,
            stdin=subprocess.DEVNULL,
        )

    def test_current_folder_selects_the_worktree_with_the_scope_of_the_project(self):
        for checkout in (self.inner, self.outer):
            result = self.grep(checkout, "-r", "needle")
            self.assertEqual(result.stdout, f"app/a.php:<?php // needle {checkout.name}\n", result.stderr)

    def test_operand_selects_the_worktree(self):
        result = self.grep(self.main, "-r", "needle", ".claude/worktrees/inner/app")
        self.assertEqual(result.stdout, ".claude/worktrees/inner/app/a.php:<?php // needle inner\n")

    def test_nodes_are_asked_for_the_worktree(self):
        Atlas.answer["text"] = "# index state=completed\n# search nodes=1 complete\napp/a.php:1: class A | id=class:A rev=1\n"
        result = self.grep(self.outer, "-rn", "--nodes", "needle", "app")
        self.assertIn("class A", result.stdout)
        self.assertEqual([r.get("worktree") for r in Atlas.requests], ["outer"])
        self.grep(self.main, "-rn", "--nodes", "needle", "app")
        self.assertNotIn("worktree", Atlas.requests[-1])

    def test_a_graph_in_preparation_keeps_the_matches(self):
        Atlas.answer = {"isError": True, "text": "worktree inner has no graph yet"}
        result = self.grep(self.inner, "-rn", "--nodes", "needle")
        self.assertEqual(result.stdout, "app/a.php:1:<?php // needle inner\n")
        self.assertIn("no graph yet", result.stderr)
        self.assertEqual(result.returncode, 0)

    def test_search_of_the_main_checkout_skips_nested_worktrees(self):
        self.setup('watch: ["."]')
        git(self.main, "worktree", "add", "-q", str(self.main / "trees/nested"))
        result = self.grep(self.main, "-r", "needle", ".")
        self.assertEqual(result.stdout, "./app/a.php:<?php // needle main\n")


if __name__ == "__main__":
    unittest.main()
