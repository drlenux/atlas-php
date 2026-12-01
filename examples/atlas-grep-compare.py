#!/usr/bin/env python3
"""Compare .atlas/atlas-grep.py with /usr/bin/grep on the same argv.

Run from the consumer project root (where `.atlas/atlas-grep.py` is installed).
Adapt WATCH / EXCLUDED to that project's `.atlas/setup.yaml` before trusting DIFF lines.
"""
import re
import subprocess
import sys
import time

ATLAS = [sys.executable, "-I", ".atlas/atlas-grep.py"]
GREP = ["/usr/bin/grep"]
# From a Yii project index.watch — replace with your setup.yaml watch list.
WATCH = ["common", "partner", "admin", "api", "console", "grcallback", "frontend", "backend"]
# Paths Atlas excludes inside operands (.atlas/setup.yaml + always-skipped) — dropped from grep's side.
EXCLUDED = re.compile(
    r"^(\./)?([^:]*/)?(runtime|node_modules|\.git)/|/web/assets/|^(\./)?partner/web/|-local\.php[:\-\x00]|"
    r"-local\.php$|\.min\.(js|css)([:\-]|$)|/tests/_output/"
)

CASES = [
    ("literal, dir", ["-rn", "useMaster", "common/services"], None),
    ("-l", ["-rl", "useMaster", "common"], None),
    ("-c (zeros dropped)", ["-rc", "useMaster", "common"], None),
    ("BRE $ literal", ["-rn", "$this->db->useMaster", "common"], None),
    ("-w", ["-rnw", "useMaster", "common"], None),
    ("-w miss", ["-rnw", "Master", "common/modules/happyhours"], None),
    ("-i", ["-rni", "usemaster", "admin"], None),
    ("-E group", ["-rnE", r"use(Master|Slave)\(", "common/models"], None),
    ("BRE dot-star", ["-rn", r"Yii::\$app->db.*useMaster", "common"], None),
    ("BRE \\{n\\}", ["-rn", r"db[0-9]\{1\}->", "grcallback/controllers"], None),
    ("-A2 -B1", ["-rn", "-A2", "-B1", "processingGameTransaction", "grcallback/controllers"], None),
    ("-C1 no -n", ["-r", "-C1", "useMaster", "common/services"], None),
    ("-o", ["-rno", r"Yii::\$app->db[0-9]*", "common/services"], None),
    ("--include md", ["-rn", "--include=*.md", "useMaster", "common"], None),
    ("tests included", ["-rln", "useMaster", "common/tests"], None),
    ("single file", ["-n", "function", "common/models/User.php"], None),
    ("single file -c 0", ["-c", "NoSuchThing123", "common/models/User.php"], None),
    ("-m1 per file", ["-rn", "-m1", "useMaster", "common"], None),
    ("-q hit", ["-rq", "useMaster", "common"], None),
    ("-q miss", ["-rq", "NoSuchThing123xyz", "common"], None),
    ("root .", ["-rn", "useMaster", "."], ["-rn", "useMaster"] + ["./" + w for w in WATCH]),
    ("fallback scripts/", ["-rn", "go-parity", "scripts"], None),
    ("-F", ["-rnF", "@go-parity", "common"], None),
    ("-e -e", ["-rn", "-e", "useMaster", "-e", "useSlave", "common/models"], None),
    ("-x", ["-rnx", "    }", "common/services/advent"], None),
    ("--exclude-dir", ["-rl", "--exclude-dir=happyhours", "useMaster", "common"], None),
    ("two operands", ["-rn", "useMaster", "common/jobs", "admin/components"], None),
    ("./ operand", ["-rn", "useMaster", "./common/services"], None),
    ("-v delegated", ["-vc", "e", "common/models/User.php"], None),
    ("--area=admin", ["-rn", "--area=admin", "useMaster", "."], ["-rn", "useMaster", "./admin"]),
    ("-h", ["-rh", "useMaster", "common/services"], None),
    ("broad -rn", ["-rn", "function", "common"], None),
    ("broad -rc", ["-rc", "function", "common"], None),
    ("-c -m2", ["-rc", "-m2", "function", "common/models"], None),
    ("3 operands + fallback", ["-rn", "useMaster", "common/jobs", "admin/components", "scripts", "common/models/Freespin.php"], None),
    ("operands + --include", ["-rn", "--include=*Job.php", "useMaster", "common/jobs", "admin"], None),
    ("tests hit", ["-rln", "function test", "common/tests/unit/helpers"], None),
    ("BRE ^anchor", ["-rn", "^class ", "common/services/keitaro"], None),
    ("BRE $anchor", ["-rn", ";$", "common/services/keitaro/DbKeitaroGateway.php"], None),
    ("missing operand", ["-rn", "x", "no/such/dir"], None),
    ("vendor operand", ["-rln", "function useMaster", "vendor/yiisoft/yii2/db"], None),
    ("-wi regex", ["-rnwiE", "use(master|slave)", "common/modules/happyhours"], None),
]


def run(cmd):
    started = time.time()
    proc = subprocess.run(cmd, capture_output=True)
    return proc.returncode, proc.stdout.decode("utf-8", "replace"), proc.stderr.decode("utf-8", "replace"), time.time() - started


def normalize(text, drop_zero, drop_excluded):
    lines = [ln for ln in text.splitlines() if ln]
    if drop_excluded:
        lines = [ln for ln in lines if not EXCLUDED.search(ln)]
    if drop_zero:
        lines = [ln for ln in lines if not re.search(r":0$", ln)]
    return lines


failures = 0
for title, argv, grep_argv in CASES:
    a_code, a_out, a_err, a_t = run(ATLAS + argv)
    g_code, g_out, g_err, g_t = run(GREP + (grep_argv or argv))
    drop_zero = "-rc" in argv
    a_lines = normalize(a_out, drop_zero, False)
    g_lines = normalize(g_out, drop_zero, True)
    context = any(x.startswith(("-A", "-B", "-C")) for x in argv)
    same_set = sorted(a_lines) == sorted(g_lines) if not context else a_lines == g_lines
    if context and not same_set:
        # grep's file order differs; compare per-file blocks split by `--`
        split = lambda ls: sorted("\n".join(ls).split("\n--\n"))
        same_set = split(a_lines) == split(g_lines)
    ok = same_set and a_code == g_code
    failures += not ok
    print(f"{'OK  ' if ok else 'DIFF'} {title:22} atlas={len(a_lines):4} lines exit={a_code} {a_t:5.2f}s | grep={len(g_lines):4} exit={g_code} {g_t:5.2f}s")
    if a_err.strip():
        print("     atlas stderr:", a_err.strip()[:300])
    if not ok:
        only_a = sorted(set(a_lines) - set(g_lines))[:5]
        only_g = sorted(set(g_lines) - set(a_lines))[:5]
        for ln in only_a:
            print("     +atlas:", ln[:200])
        for ln in only_g:
            print("     +grep: ", ln[:200])
print(f"\n{len(CASES) - failures}/{len(CASES)} match")
