"""`.atlas/grep.local` backend and `--ast` / `--rule` structural search (OpenSpec atlas-grep-ast).

Run: python3 examples/atlas-grep_ast_test.py
ast-grep cases need ATLAS_TEST_AST_GREP=<path to ast-grep> or `ast-grep` on PATH; they are
skipped otherwise.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("atlas-grep.py")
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


def _executable(path: Path, body: str) -> Path:
    path.write_text("#!/bin/sh\n" + body)
    path.chmod(0o755)
    return path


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

    def run(self, *args: str) -> subprocess.CompletedProcess:
        env = dict(os.environ, PATH=f"{self.bin}{os.pathsep}/usr/bin{os.pathsep}/bin")
        return subprocess.run(
            [sys.executable, str(self.root / ".atlas" / "atlas-grep.py"), *args],
            cwd=self.root,
            env=env,
            capture_output=True,
            text=True,
        )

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


if __name__ == "__main__":
    unittest.main()
