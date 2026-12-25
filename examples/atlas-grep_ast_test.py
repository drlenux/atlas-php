"""`.atlas/grep.local` backend and `--ast` / `--rule` structural search (agent-hints HINT-01..04).

Run: python3 examples/atlas-grep_ast_test.py
ast-grep cases need ATLAS_TEST_AST_GREP=<path to ast-grep> or `ast-grep` on PATH; they are
skipped otherwise.
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

SCRIPT = Path(__file__).with_name("atlas-grep.py")
HOOK = Path(__file__).with_name("hooks") / "atlas-worktree.py"
INSTALLER = Path(__file__).with_name("install-agent-hints.sh")
TIMEOUT = 20  # seconds: a call that keeps starting itself must fail, not hang the suite
AST_GREP = os.environ.get("ATLAS_TEST_AST_GREP") or shutil.which("ast-grep")

MODEL = textwrap.dedent(
    """\
    <?php
    class M {
      function f($m) {
        $m->save(false);
        $m->save(
          false
        );
        $m->save();
      }
    }
    """
)
RULE = textwrap.dedent(
    """\
    id: save-without-validation
    language: php
    rule:
      pattern: $M->save(false)
      inside:
        kind: method_declaration
        stopBy: end
    """
)


SAVE = "<?php $m->save(false);\n"
# Picks its command from the name it was started by, like BusyBox.
MULTI_CALL = 'case "${0##*/}" in grep) echo APPLET-GREP;; *) echo "${0##*/}: applet not found" >&2; exit 127;; esac\n'


def _executable(path: Path, body: str) -> Path:
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(0o755)
    return path


def _bounded(command: list, cwd: Path, env: dict) -> subprocess.CompletedProcess:
    """Run in its own process group and kill the whole group on timeout."""
    process = subprocess.Popen(
        command, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, encoding="utf-8", start_new_session=True,
    )
    try:
        out, err = process.communicate(timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.communicate()
        raise AssertionError(f"no result in {TIMEOUT} s: {command}") from None
    return subprocess.CompletedProcess(command, process.returncode, out, err)


class Project:
    """Temporary consumer project with `.atlas/atlas-grep.py` and `.atlas/setup.yaml`."""

    def __init__(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name).resolve()
        atlas = self.root / ".atlas"
        atlas.mkdir()
        shutil.copy(SCRIPT, atlas / "atlas-grep.py")
        (atlas / "setup.yaml").write_text(
            "version: 1\nexclude:\n  - runtime\nindex:\n  watch: [common]\n"
        )
        for folder in ("common", "runtime"):
            (self.root / folder).mkdir()
            (self.root / folder / "M.php").write_text(MODEL)
        (self.root / "rule.yml").write_text(RULE)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        # The "system grep" found on PATH: prints a marker so tests can tell it apart.
        _executable(self.bin / "grep", 'echo SYSTEM-GREP; exit 0\n')

    def link(self, target: Path) -> None:
        link = self.root / ".atlas" / "grep.local"
        if link.is_symlink() or link.exists():
            link.unlink()
        link.symlink_to(target)

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def shim_dir(self) -> Path:
        """Directory that precedes the system grep on PATH (see `run`)."""
        shims = self.root / "shims"
        shims.mkdir(exist_ok=True)
        return shims

    def env(self) -> dict:
        path = [self.root / "shims", self.bin, "/usr/bin", "/bin"]
        return dict(os.environ, PATH=os.pathsep.join(str(p) for p in path))

    def run(self, *args: str) -> subprocess.CompletedProcess:
        return _bounded([sys.executable, str(self.root / ".atlas" / "atlas-grep.py"), *args], self.root, self.env())

    def close(self) -> None:
        self._tmp.cleanup()


class GrepLocalBackend(unittest.TestCase):
    """HINT-01: the fallback grep is `.atlas/grep.local` unless it is ast-grep."""

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)

    def test_fallback_runs_grep_local_when_it_is_grep(self):
        tools = self.project.root / "tools"
        tools.mkdir()
        self.project.link(_executable(tools / "grep", 'echo LOCAL-GREP; exit 0\n'))
        result = self.project.run("-v", "save", "common/M.php")
        self.assertIn("LOCAL-GREP", result.stdout, result.stderr)

    def test_fallback_runs_system_grep_when_grep_local_is_ast_grep(self):
        tools = self.project.root / "tools"
        tools.mkdir()
        fake = _executable(
            tools / "ast-grep",
            'if [ "$1" = "--version" ]; then echo "ast-grep 0.51.3"; exit 0; fi\necho AST; exit 0\n',
        )
        self.project.link(fake)
        result = self.project.run("-v", "save", "common/M.php")
        self.assertIn("SYSTEM-GREP", result.stdout, result.stderr)

    def test_grep_local_on_atlas_grep_itself_is_skipped(self):
        self.project.link(self.project.root / ".atlas" / "atlas-grep.py")
        result = self.project.run("-v", "save", "common/M.php")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "SYSTEM-GREP\n")

    def test_wrapper_around_atlas_grep_on_path_terminates(self):
        script = self.project.root / ".atlas" / "atlas-grep.py"
        wrapper = _executable(
            self.project.shim_dir() / "grep", f'exec "{sys.executable}" "{script}" "$@"\n'
        )
        for linked in (False, True):
            with self.subTest(linked=linked):
                if linked:
                    self.project.link(wrapper)
                result = self.project.run("-v", "save", "common/M.php")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, "SYSTEM-GREP\n")

    def test_multi_call_binary_is_started_under_its_own_name(self):
        tools = self.project.root / "tools"
        tools.mkdir()
        box = _executable(tools / "busybox", MULTI_CALL)
        (tools / "grep").symlink_to(box)
        self.project.link(tools / "grep")
        result = self.project.run("-v", "save", "common/M.php")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "APPLET-GREP\n")


class InstallerGrepLink(unittest.TestCase):
    """HINT-01: the installer never links `.atlas/grep.local` to atlas-grep."""

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)
        self.link = self.project.root / ".atlas" / "grep.local"

    def install(self) -> None:
        result = _bounded(
            ["bash", str(INSTALLER), str(self.project.root)], self.project.root, self.project.env()
        )
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_plain_grep_is_linked(self):
        self.install()
        self.assertEqual(os.readlink(self.link), str(self.project.bin / "grep"))

    def test_atlas_grep_on_path_is_skipped(self):
        script = self.project.root / ".atlas" / "atlas-grep.py"
        (self.project.shim_dir() / "grep").symlink_to(script)
        self.install()
        self.assertEqual(os.readlink(self.link), str(self.project.bin / "grep"))

    def test_wrapper_on_path_is_skipped(self):
        _executable(self.project.shim_dir() / "grep", 'exec python3 .atlas/atlas-grep.py "$@"\n')
        self.install()
        self.assertEqual(os.readlink(self.link), str(self.project.bin / "grep"))

    def test_existing_link_to_atlas_grep_is_replaced_and_others_are_kept(self):
        self.project.link(self.project.root / ".atlas" / "atlas-grep.py")
        self.install()
        self.assertEqual(os.readlink(self.link), str(self.project.bin / "grep"))
        self.project.link(Path("/usr/bin/grep"))
        self.install()
        self.assertEqual(os.readlink(self.link), "/usr/bin/grep")


class AtlasFlagsAsValues(unittest.TestCase):
    """HINT-04: the value of a grep option is never an Atlas option."""

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)
        self.project.write("common/flags.php", "<?php // --ast and --nodes\n")

    def test_search_for_the_text_of_an_atlas_option(self):
        for args in (
            ("-rn", "-e", "--ast"), ("-rne", "--nodes"), ("-rn", "--regexp", "--ast"), ("-rn", "-e--ast"),
        ):
            with self.subTest(args=args):
                result = self.project.run(*args, "common")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, "common/flags.php:1:<?php // --ast and --nodes\n")

    def test_value_that_looks_like_an_atlas_option_goes_to_the_system_grep(self):
        self.project.link(_executable(self.project.root / "args", 'for a; do echo "$a"; done\n'))
        result = self.project.run("-v", "--exclude-from", "--nodes", "x", "common/M.php")
        self.assertIn("--nodes", result.stdout.splitlines(), result.stderr)


class AstWithoutAstGrep(unittest.TestCase):
    """HINT-03: `--ast` refuses instead of handing an ast-grep pattern to grep."""

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)

    def test_grep_local_on_grep_is_an_error(self):
        self.project.link(Path("/usr/bin/grep"))
        result = self.project.run("--ast", "$M->save(false)", ".")
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn("install-agent-hints.sh --search=ast-grep", result.stderr)
        self.assertNotIn("SYSTEM-GREP", result.stdout)

    def test_missing_grep_local_is_an_error(self):
        result = self.project.run("--ast", "$M->save(false)", ".")
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn("grep.local", result.stderr)


@unittest.skipUnless(AST_GREP, "ast-grep not available (set ATLAS_TEST_AST_GREP)")
class AstSearch(unittest.TestCase):
    """HINT-02 / HINT-03 with a real ast-grep."""

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)
        self.project.link(Path(AST_GREP))

    def test_multiline_match_prints_every_line(self):
        result = self.project.run("--ast", "$M->save(false)", "-n", ".")
        self.assertEqual(result.returncode, 0, result.stderr)
        for line in (4, 5, 6, 7):
            self.assertIn(f"common/M.php:{line}:", result.stdout)
        self.assertNotIn("common/M.php:8:", result.stdout)

    def test_excluded_paths_are_not_searched(self):
        result = self.project.run("--ast", "$M->save(false)", "-l", ".")
        # grep layout: operand `.` keeps its `./` prefix.
        self.assertEqual(result.stdout.splitlines(), ["./common/M.php"])
        self.assertNotIn("runtime", result.stdout)

    def test_only_excluded_match_means_exit_one(self):
        (self.project.root / "common" / "M.php").write_text("<?php\n")
        result = self.project.run("--ast", "$M->save(false)", ".")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout, "")

    def test_count_counts_matches(self):
        result = self.project.run("--ast", "$M->save(false)", "-c", ".")
        self.assertEqual(result.stdout.splitlines(), ["./common/M.php:2"])

    def test_context_lines_use_grep_layout(self):
        result = self.project.run("--ast", "$M->save()", "-n", "-B1", "common/M.php")
        self.assertEqual(
            result.stdout.splitlines(),
            ["common/M.php-7-    );", "common/M.php:8:    $m->save();"],
        )

    def test_rule_file(self):
        result = self.project.run("--rule", "rule.yml", "-l", ".")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["./common/M.php"])

    def test_unsupported_option_is_an_error(self):
        result = self.project.run("--ast", "$M->save(false)", "-i", ".")
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn("-i", result.stderr)
        self.assertNotIn("SYSTEM-GREP", result.stdout)

    def test_atlas_option_after_an_option_value(self):
        result = self.project.run("-A", "1", "--ast", "$M->save()", "-n", "common")
        self.assertEqual(
            result.stdout.splitlines(), ["common/M.php:8:    $m->save();", "common/M.php-9-  }"], result.stderr
        )

    def test_filters_apply_outside_the_setup_scope(self):
        for rel in ("runtime/A.php", "runtime/B.php", "runtime/old/A.php"):
            self.project.write(rel, SAVE)
        result = self.project.run(
            "--ast", "$M->save(false)", "-l", "--include=A.php", "--exclude-dir=old", "runtime"
        )
        self.assertEqual(result.stdout.splitlines(), ["runtime/A.php"], result.stderr)
        result = self.project.run("--ast", "$M->save(false)", "-l", "--exclude=A.php", "runtime/A.php")
        self.assertEqual((result.returncode, result.stdout), (1, ""), result.stderr)

    def test_filters_outside_the_project_use_the_path_inside_the_operand(self):
        with tempfile.TemporaryDirectory() as other:
            (Path(other) / "A.php").write_text(SAVE)
            name = Path(other).name
            result = self.project.run("--ast", "$M->save(false)", "-l", f"--exclude-dir={name}", other)
            self.assertEqual(result.stdout.splitlines(), [f"{other}/A.php"], result.stderr)

    def test_ignored_and_hidden_files_of_a_named_directory_are_searched(self):
        self.project.write("runtime/.gitignore", "*\n!.gitignore\n")
        self.project.write("runtime/.cache/B.php", SAVE)
        subprocess.run(["git", "init", "-q", "."], cwd=self.project.root, check=True)
        result = self.project.run("--ast", "$M->save(false)", "-l", "runtime")
        self.assertEqual(result.stdout.splitlines(), ["runtime/.cache/B.php", "runtime/M.php"], result.stderr)

    def test_unicode_line_separators_in_a_match(self):
        for separator in ("\u2028", "\u2029", "\u0085"):
            with self.subTest(separator=hex(ord(separator))):
                self.project.write("common/M.php", f'<?php $m->save("a{separator}b");\n')
                result = self.project.run("--ast", "$M->save($A)", "-n", "common")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, f'common/M.php:1:<?php $m->save("a{separator}b");\n')

    def test_files_are_printed_in_path_order(self):
        names = [f"common/F{i:02}.php" for i in range(40)]
        for i, name in enumerate(names):
            # Larger files first: parallel workers finish them later.
            self.project.write(name, SAVE + "$a = [1, 2, 3];\n" * (40 - i) * 50)
        for _ in range(3):
            result = self.project.run("--ast", "$M->save(false)", "-l", "common")
            self.assertEqual(result.stdout.splitlines(), [*names, "common/M.php"], result.stderr)

    def test_overlapping_operands_count_a_file_once(self):
        absolute = str(self.project.root / "common")
        result = self.project.run("--ast", "$M->save(false)", "-c", "common", "common/M.php", "./common", absolute)
        self.assertEqual(result.stdout.splitlines(), ["common/M.php:2"], result.stderr)


class SubmoduleNamedWorktrees(unittest.TestCase):
    """WORKTREE-09: `worktrees/<name>` may be a submodule; only a worktree record has `commondir`."""

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)
        write = self.project.write
        write(".git/modules/worktrees/billing/HEAD", "ref: refs/heads/master\n")
        write("common/worktrees/billing/.git", "gitdir: ../../../.git/modules/worktrees/billing\n")
        write("common/worktrees/billing/B.php", "<?php function billed() {}\n")
        write(".git/worktrees/feature/commondir", "../..\n")
        write("common/feature/.git", "gitdir: ../../.git/worktrees/feature\n")
        write("common/feature/B.php", "<?php function billed() {}\n")

    def test_grep_searches_the_submodule_and_skips_the_worktree(self):
        result = self.project.run("-rl", "billed", "common")
        self.assertEqual(result.stdout.splitlines(), ["common/worktrees/billing/B.php"], result.stderr)

    def test_hook_names_the_worktree_only(self):
        for folder, expected in (("common/worktrees/billing", False), ("common/feature", True)):
            with self.subTest(folder=folder):
                cwd = str(self.project.root / folder)
                payload = {"cwd": cwd, "tool_name": "mcp__atlas__atlas_search", "tool_input": {"query": "x"}}
                result = subprocess.run(
                    [sys.executable, str(HOOK)], input=json.dumps(payload),
                    capture_output=True, text=True, timeout=TIMEOUT,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(cwd in result.stdout, expected, result.stdout)


class FakeAtlas:
    """Answers MCP tool calls through `reply(tool, arguments) -> text` and remembers the arguments."""

    def __init__(self, reply) -> None:
        self.calls = []
        fake = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                params = request["params"]
                fake.calls.append((params["name"], params["arguments"]))
                try:
                    result = {"content": [{"type": "text", "text": reply(params["name"], params["arguments"])}]}
                except LookupError as error:
                    result = {"isError": True, "content": [{"type": "text", "text": str(error.args[0])}]}
                body = json.dumps({"jsonrpc": "2.0", "id": 1, "result": result}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def env(self) -> dict:
        return {"ATLAS_URL": f"http://127.0.0.1:{self.server.server_port}", "ATLAS_AGENT_TOKEN": "agent"}

    def worktrees(self) -> list:
        return [arguments.get("worktree") for _, arguments in self.calls]

    def close(self) -> None:
        self.server.shutdown()
        self.server.server_close()


class SeveralCheckouts(unittest.TestCase):
    """WORKTREE-12, WORKTREE-13: every path is searched in the checkout it belongs to."""

    MAIN, TREE = "common/A.php:1:<?php function wanted() {}", ".wt/feature/common/A.php:1:<?php function wanted() {}"

    def setUp(self) -> None:
        self.project = Project()
        self.addCleanup(self.project.close)
        self.root = self.project.root
        self.tree = self.root / ".wt" / "feature"
        write = self.project.write
        write(".git/HEAD", "ref: refs/heads/master\n")
        write(".git/worktrees/feature/commondir", "../..\n")
        write(".wt/feature/.git", f"gitdir: {self.root}/.git/worktrees/feature\n")
        for folder in ("", ".wt/feature/"):
            for name in ("common", "runtime"):  # `runtime` is excluded in setup.yaml
                write(f"{folder}{name}/A.php", "<?php function wanted() {}\n")

    def atlas(self, reply) -> FakeAtlas:
        atlas = FakeAtlas(reply)
        self.addCleanup(atlas.close)
        return atlas

    def run_script(self, *args: str, atlas=None, root=None, **env) -> subprocess.CompletedProcess:
        root = root or self.root
        env = dict(self.project.env(), **(atlas.env() if atlas else {}), **env)
        return _bounded([sys.executable, str(root / ".atlas" / "atlas-grep.py"), *args], root, env)

    def test_order_of_checkouts_does_not_matter(self):
        for paths, expected in (
            (("common", ".wt/feature"), [self.MAIN, self.TREE]),
            ((".wt/feature", "common"), [self.TREE, self.MAIN]),
            ((".wt/feature", "."), [self.TREE, "./" + self.MAIN]),
        ):
            with self.subTest(paths=paths):
                result = self.run_script("-rn", "wanted", *paths)
                self.assertEqual(result.stdout.splitlines(), expected, result.stderr)

    def test_structural_search_covers_both_checkouts(self):
        tools = self.root / "tools"
        tools.mkdir()
        self.project.link(_executable(
            tools / "ast-grep",
            'if [ "$1" = "--version" ]; then echo "ast-grep 0.51.3"; exit 0; fi\n'
            'while [ "$1" != "--" ]; do shift; done; shift\n'
            'for f; do printf \'{"file":"%s","range":{"start":{"line":0},"end":{"line":0}}}\\n\' "$f"; done\n',
        ))
        result = self.run_script("--ast", "wanted()", "-l", "common/A.php", ".wt/feature")
        self.assertEqual(result.stdout.splitlines(), ["common/A.php", ".wt/feature/common/A.php"], result.stderr)

    def test_a_named_checkout_of_another_repository_is_searched(self):
        self.project.write("common/foreign/.git", "gitdir: /elsewhere/.git/worktrees/foreign\n")
        self.project.write("common/foreign/B.php", "<?php function wanted() {}\n")
        found = self.run_script("-rl", "wanted", "common/foreign")
        self.assertEqual(found.stdout.splitlines(), ["common/foreign/B.php"], found.stderr)
        found = self.run_script("-rl", "wanted", "common")
        self.assertEqual(found.stdout.splitlines(), ["common/A.php"], found.stderr)

    @staticmethod
    def nodes(tool, arguments):
        name = arguments.get("worktree", "main")
        return f"# index state=completed\n# search nodes=1\ncommon/A.php:1: function wanted_{name} | id=function:wanted"

    def test_nodes_come_from_the_graph_of_each_checkout(self):
        atlas = self.atlas(self.nodes)
        result = self.run_script("-rn", "--nodes", "wanted", "common", ".wt/feature", "common/A.php", atlas=atlas)
        self.assertEqual(atlas.worktrees(), [None, "feature"], result.stderr)
        nodes = result.stdout[result.stdout.index("# atlas nodes"):].splitlines()
        self.assertEqual(nodes, [
            "# atlas nodes worktree=main",
            "common/A.php:1: function wanted_main | id=function:wanted",
            "# atlas nodes worktree=feature",
            "common/A.php:1: function wanted_feature | id=function:wanted",
        ])

    def test_one_checkout_keeps_the_plain_header(self):
        atlas = self.atlas(self.nodes)
        result = self.run_script("-rn", "--nodes", "wanted", ".wt/feature", atlas=atlas)
        self.assertEqual(atlas.worktrees(), ["feature"], result.stderr)
        self.assertIn("# atlas nodes\n", result.stdout)

    def test_a_graph_that_is_not_ready_does_not_hide_the_others(self):
        def reply(tool, arguments):
            if arguments.get("worktree") == "feature":
                raise LookupError("it is being prepared")
            return self.nodes(tool, arguments)

        result = self.run_script("-rn", "--nodes", "wanted", ".wt/feature", "common", atlas=self.atlas(reply))
        self.assertIn("wanted_main", result.stdout)
        self.assertIn("it is being prepared", result.stderr)
        self.assertEqual(result.returncode, 0)

    def test_remote_mode_asks_every_checkout(self):
        atlas = self.atlas(lambda tool, arguments: "# grep hits=1 complete\ncommon/A.php")
        result = self.run_script(
            "-rn", "wanted", "common", ".wt/feature", atlas=atlas, ATLAS_GREP_REMOTE="1"
        )
        self.assertEqual(result.stdout.splitlines(), [self.MAIN, self.TREE], result.stderr)
        self.assertEqual(atlas.worktrees(), [None, "feature"])

    def test_a_script_installed_in_the_worktree_names_it(self):
        shutil.copytree(self.root / ".atlas", self.tree / ".atlas")
        atlas = self.atlas(self.nodes)
        result = self.run_script("-rn", "--nodes", "wanted", "common", atlas=atlas, root=self.tree)
        self.assertIn("common/A.php:1:<?php", result.stdout, result.stderr)
        self.assertEqual(atlas.worktrees(), [str(self.tree)])


if __name__ == "__main__":
    unittest.main()
