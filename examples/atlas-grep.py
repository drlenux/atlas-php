#!/usr/bin/env python3
"""grep-compatible CLI over Code Atlas scope (local walk + match).

Usage: .atlas/atlas-grep.py [grep options] PATTERN [FILE|DIR ...]

Scope comes from `.atlas/setup.yaml` (`index.watch`, `exclude`, `grep.exclude`, areas).
Matching is local (same speed class as system grep on the watched tree). MCP is used only
for `--nodes` (`atlas_search`). Set ATLAS_GREP_REMOTE=1 to discover files via `atlas_grep`
instead (slow: ~1.6 s/call, kept for debugging).

Handed to the system grep (same argv, Atlas-only options removed):
  - options Atlas cannot serve: -v -L -z -b -P with backrefs, unknown/abbreviated options, ...;
  - reading stdin (no operand without -r, or `-`), an empty pattern, a directory without -r;
  - any error in remote mode: unreachable, no token, a regex Atlas rejects.
Per operand / file, to the system grep as well:
  - operands outside Atlas scope: outside `index.watch`, under `exclude`, outside the project;
  - files larger than `grep.max_file_bytes` (default 2_000_000).

Differences from grep that remain:
  - `-r PAT .` (or no operand with -r) searches `index.watch` only — not vendor/, .env, *-local.php;
    vendor/ needs --include-vendor or an operand under vendor/;
  - inside an operand, setup.yaml excludes (runtime, web/assets, *.min.js, …) and
    .git/.idea/.vscode/node_modules/.atlas are skipped — name that path as the operand to search it;
  - `-c` over a directory omits files with 0 matches;
  - with `-r` and a single file operand, the filename is printed (BSD grep / ugrep); GNU grep 3.8 does not.

Linked git worktrees of the project: every operand (or the current directory) is searched in the
checkout it belongs to, with the scope of this script's `.atlas/setup.yaml`; `--nodes` asks for the
graph of each of these checkouts.

Atlas-only options:
  --area=NAME[,NAME]  limit to areas of .atlas/setup.yaml (an operand inside an area passes it itself)
  --include-vendor    search vendor/ too when the operand is the project root
  --nodes             after the grep output, print graph nodes: class, resolution, short conditions
  --ast=PATTERN       structural PHP search with an ast-grep pattern, e.g. '$M->save(false)'
  --rule=FILE         structural search with an ast-grep YAML rule
    Both need .atlas/grep.local -> ast-grep and search the same setup.yaml scope (-r implied).
    Supported: -n -H -h -l -c -q -A/-B/-C --include/--exclude/--exclude-dir --color --area
    --include-vendor; -c counts matches. Other options are an error (exit 2), never grep.

Backend: the fallback grep is the target of .atlas/grep.local (a symlink made by
install-agent-hints.sh) when it is neither ast-grep nor this script; otherwise the system grep
from PATH.

ENV: ATLAS_AGENT_TOKEN / ATLAS_HOST_PORT / ATLAS_URL for `--nodes` or ATLAS_GREP_REMOTE;
     unset ones are read from <root>/.atlas/.env.
"""
from __future__ import annotations

import fnmatch
import functools
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

EXIT_MATCH, EXIT_NO_MATCH, EXIT_ERROR = 0, 1, 2
PAGE_LIMIT = 200
MAX_PAGES = 2000
MCP_PROTOCOL_VERSION = "2025-11-25"
ALWAYS_SKIPPED = {".git", ".idea", ".vscode", "node_modules", ".atlas"}
ATLAS_ONLY_FLAGS = {"--nodes", "--include-vendor"}
ATLAS_VALUE_FLAGS = {"--area", "--ast", "--rule"}
GREP_LOCAL = "grep.local"
# Set for child processes only: fallback greps already started, so wrappers around this script end.
TRIED_ENV = "ATLAS_GREP_TRIED"
AST_BATCH = 1000  # paths per ast-grep call: keeps argv far below ARG_MAX


class Delegate(Exception):
    """Hand the whole call to the system grep."""


class AtlasError(Exception):
    """Atlas could not answer; the whole call goes to the system grep."""


class AstError(Exception):
    """`--ast` / `--rule` cannot run; never handed to grep (grep cannot read the pattern)."""


# --------------------------------------------------------------------------- project / env


def _project_root() -> Optional[Path]:
    here = Path(__file__).resolve().parent
    if here.name == ".atlas":
        return here.parent
    for directory in [Path.cwd(), *Path.cwd().parents]:
        if (directory / ".atlas").is_dir():
            return directory
    return None


def _git_pointer(directory: Path) -> Optional[Path]:
    """Target of a `.git` file (linked worktree or submodule); None for a directory."""
    try:
        text = (directory / ".git").read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    return (directory / text.partition("gitdir:")[2].strip()).resolve()


def _is_linked(directory: Path) -> bool:
    """A linked worktree, not a submodule: `modules/worktrees/x` has no `commondir`."""
    target = _git_pointer(directory)
    if target is None or target.parent.name != "worktrees":
        return False
    return not target.is_dir() or (target / "commondir").is_file()


def _worktree_of(path: Path, root: Path) -> Optional[Path]:
    """The linked worktree of the project at `root` that contains `path`."""
    root = root.resolve()
    own = _git_pointer(root)  # the project itself may be a linked worktree
    common = own.parent.parent if own is not None and own.parent.name == "worktrees" else root / ".git"
    path = path.resolve()
    for directory in [path, *path.parents]:
        if directory == root:
            return None
        if _is_linked(directory) and _git_pointer(directory).parent.parent == common:
            return directory
    return None


def _load_env(root: Path) -> None:
    env_path = root / ".atlas" / ".env"
    try:
        text = env_path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        key, value = line.split("=", 1)
        key = key.strip().removeprefix("export ").strip()
        if key and key not in os.environ:
            os.environ[key] = value.strip().strip("'").strip('"')


def _base_url() -> str:
    explicit = os.environ.get("ATLAS_URL", "").rstrip("/")
    if explicit:
        return explicit
    return f"http://127.0.0.1:{os.environ.get('ATLAS_HOST_PORT', '8080')}"


DEFAULT_MAX_FILE_BYTES = 2_000_000


@dataclass
class Setup:
    watch: List[str] = field(default_factory=lambda: ["."])
    exclude: List[str] = field(default_factory=list)
    areas: Dict[str, List[str]] = field(default_factory=dict)
    max_file_bytes: int = DEFAULT_MAX_FILE_BYTES


def _flow_list(raw: str) -> List[str]:
    return [item.strip().strip("'\"") for item in raw.split(",") if item.strip()]


def _parse_setup_fallback(text: str) -> dict:
    """Minimal reader for the keys used here, when PyYAML is not installed."""
    data: dict = {"index": {}, "grep": {}, "areas": {}}
    section: Optional[str] = None
    list_target: Optional[List[str]] = None
    for raw in text.splitlines():
        line = raw.split(" #", 1)[0].rstrip()
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        indent = len(line) - len(line.lstrip())
        stripped = line.strip()
        if stripped.startswith("- ") and list_target is not None:
            list_target.append(stripped[2:].strip().strip("'\""))
            continue
        list_target = None
        if indent == 0:
            key, _, rest = stripped.partition(":")
            section = key
            if key == "exclude":
                data["exclude"] = _flow_list(rest.strip()[1:-1]) if rest.strip().startswith("[") else []
                list_target = data["exclude"]
            continue
        key, _, rest = stripped.partition(":")
        rest = rest.strip()
        if section == "areas":
            match = re.search(r"paths:\s*\[([^\]]*)\]", rest)
            if match:
                data["areas"][key] = {"paths": _flow_list(match.group(1))}
        elif section in ("index", "grep") and key in ("watch", "exclude"):
            target = data[section].setdefault(key, [])
            if rest.startswith("["):
                target.extend(_flow_list(rest[1:-1]))
            else:
                list_target = target
    return data


def _load_setup(root: Path) -> Setup:
    path = root / ".atlas" / "setup.yaml"
    try:
        text = path.read_text(encoding="utf-8")
    except OSError:
        return Setup()
    try:
        import yaml  # type: ignore

        data = yaml.safe_load(text) or {}
    except ImportError:
        data = _parse_setup_fallback(text)
    index = data.get("index") or {}
    grep = data.get("grep") or {}
    areas = {}
    for name, spec in (data.get("areas") or {}).items():
        paths = (spec or {}).get("paths") or [] if isinstance(spec, dict) else []
        areas[str(name)] = [str(p).strip("/") for p in paths]
    max_bytes = grep.get("max_file_bytes")
    if max_bytes is None:
        max_bytes = DEFAULT_MAX_FILE_BYTES
    try:
        max_file_bytes = int(max_bytes)
    except (TypeError, ValueError):
        max_file_bytes = DEFAULT_MAX_FILE_BYTES
    return Setup(
        watch=[str(w).strip("/") or "." for w in (index.get("watch") or ["."])],
        exclude=[str(p) for p in (data.get("exclude") or [])] + [str(p) for p in (grep.get("exclude") or [])],
        areas=areas,
        max_file_bytes=max(1, max_file_bytes),
    )


# --------------------------------------------------------------------------- argv


@dataclass
class Opts:
    patterns: List[str] = field(default_factory=list)
    operands: List[str] = field(default_factory=list)
    passthrough: List[str] = field(default_factory=list)
    ignore_case: bool = False
    word: bool = False
    line_regexp: bool = False
    line_number: bool = False
    with_filename: Optional[bool] = None
    count: bool = False
    files_with_matches: bool = False
    only_matching: bool = False
    quiet: bool = False
    no_messages: bool = False
    recursive: bool = False
    syntax: str = "basic"  # basic | extended | fixed | perl
    max_count: Optional[int] = None
    before: int = 0
    after: int = 0
    color: bool = False
    null: bool = False
    include_globs: List[str] = field(default_factory=list)
    exclude_globs: List[str] = field(default_factory=list)
    exclude_dirs: List[str] = field(default_factory=list)
    areas: List[str] = field(default_factory=list)
    include_vendor: bool = False
    nodes: bool = False


NO_ARG_SHORT = {
    "i": "ignore_case", "y": "ignore_case", "w": "word", "x": "line_regexp", "n": "line_number",
    "c": "count", "l": "files_with_matches", "o": "only_matching", "q": "quiet", "s": "no_messages",
    "r": "recursive", "R": "recursive", "E": "extended", "F": "fixed", "G": "basic", "P": "perl",
    "H": "with_filename", "h": "no_filename", "I": None, "a": None, "U": None,
}
NO_ARG_LONG = {
    "ignore-case": "i", "word-regexp": "w", "line-regexp": "x", "line-number": "n", "count": "c",
    "files-with-matches": "l", "only-matching": "o", "quiet": "q", "silent": "q", "no-messages": "s",
    "recursive": "r", "dereference-recursive": "R", "extended-regexp": "E", "fixed-strings": "F",
    "basic-regexp": "G", "perl-regexp": "P", "with-filename": "H", "no-filename": "h", "text": "a",
    "binary": "U", "null": None, "line-buffered": None,
}
ARG_SHORT = {"e", "f", "m", "A", "B", "C", "d"}
ARG_LONG = {
    "regexp": "e", "file": "f", "max-count": "m", "after-context": "A", "before-context": "B",
    "context": "C", "directories": "d", "include": None, "exclude": None, "exclude-dir": None,
}
# Value options only the system grep serves; their value must not be read as an Atlas option.
GREP_ONLY_ARG_SHORT = {"D"}
GREP_ONLY_ARG_LONG = {"binary-files", "devices", "exclude-from", "label"}


@dataclass
class AtlasFlags:
    areas: List[str] = field(default_factory=list)
    include_vendor: bool = False
    nodes: bool = False
    ast: Optional[str] = None
    rule: Optional[str] = None

    @property
    def structural(self) -> bool:
        return self.ast is not None or self.rule is not None


def _set_value_flag(flags: AtlasFlags, name: str, value: str) -> None:
    if name == "--area":
        flags.areas.extend(_flow_list(value))
    elif name == "--ast":
        flags.ast = value
    else:
        flags.rule = value


def _value_follows(token: str) -> bool:
    """The grep option `token` takes the next argument as its value: `-e`, `-rne`, `--regexp`."""
    if token.startswith("--"):
        return token[2:] in ARG_LONG or token[2:] in GREP_ONLY_ARG_LONG
    if not token.startswith("-"):
        return False
    for position, ch in enumerate(token[1:], 2):
        if ch in ARG_SHORT or ch in GREP_ONLY_ARG_SHORT:
            return position == len(token)
    return False


def _split_atlas_flags(argv: Sequence[str]) -> Tuple[List[str], AtlasFlags]:
    """Remove Atlas-only options (anywhere before `--`). Returns grep argv and the options."""
    grep_argv: List[str] = []
    flags = AtlasFlags()
    items = list(argv)
    i = 0
    while i < len(items):
        token = items[i]
        i += 1
        if token == "--":
            grep_argv.extend(items[i - 1:])
            break
        if _value_follows(token):
            grep_argv.extend(items[i - 1:i + 1])
            i += 1
            continue
        name, has_value, value = token.partition("=")
        if name in ATLAS_VALUE_FLAGS and not has_value and i < len(items):
            value, has_value = items[i], "="
            i += 1
        if name in ATLAS_VALUE_FLAGS and has_value:
            _set_value_flag(flags, name, value)
        elif token == "--include-vendor":
            flags.include_vendor = True
        elif token == "--nodes":
            flags.nodes = True
        else:
            grep_argv.append(token)
    return grep_argv, flags


def _apply_flag(opts: Opts, name: Optional[str]) -> None:
    if name is None:
        return
    if name in ("extended", "fixed", "basic", "perl"):
        opts.syntax = name
    elif name == "with_filename":
        opts.with_filename = True
    elif name == "no_filename":
        opts.with_filename = False
    else:
        setattr(opts, name, True)


def _read_patterns_file(path: str) -> List[str]:
    try:
        return Path(path).read_text(encoding="utf-8", errors="surrogateescape").splitlines()
    except OSError as exc:
        raise Delegate(str(exc)) from exc


def _int(value: str) -> int:
    try:
        return int(value)
    except ValueError as exc:
        raise Delegate(f"invalid number {value}") from exc


def _apply_arg(opts: Opts, short: Optional[str], long_name: str, value: str) -> None:
    if short == "e":
        opts.patterns.append(value)
        return
    if short == "f":
        opts.patterns.extend(_read_patterns_file(value))
        return
    if short == "m":
        opts.max_count = _int(value)
    elif short == "A":
        opts.after = _int(value)
    elif short == "B":
        opts.before = _int(value)
    elif short == "C":
        opts.before = opts.after = _int(value)
    elif short == "d":
        if value == "recurse":
            opts.recursive = True
        elif value != "read":
            raise Delegate(f"--directories={value}")
    elif long_name == "include":
        opts.include_globs.append(value)
    elif long_name == "exclude":
        opts.exclude_globs.append(value)
    elif long_name == "exclude-dir":
        opts.exclude_dirs.append(value)
    opts.passthrough.append(f"--{long_name}={value}" if short is None else f"-{short}{value}")


def parse_argv(argv: Sequence[str]) -> Opts:
    opts = Opts()
    items = list(argv)
    positional: List[str] = []
    i = 0
    while i < len(items):
        token = items[i]
        i += 1
        if token == "--":
            positional.extend(items[i:])
            break
        if token.startswith("--"):
            key, has_value, value = token[2:].partition("=")
            if key in ("color", "colour"):
                mode = value if has_value else "auto"
                if mode not in ("auto", "always", "never"):
                    raise Delegate(token)
                opts.color = mode == "always" or (mode == "auto" and sys.stdout.isatty())
                opts.passthrough.append(f"--color={mode}")
            elif key in NO_ARG_LONG and not has_value:
                if key == "null":
                    opts.null = True
                    opts.passthrough.append("--null")
                elif NO_ARG_LONG[key] is not None:
                    short = NO_ARG_LONG[key]
                    _apply_flag(opts, NO_ARG_SHORT[short])
                    opts.passthrough.append(f"-{short}")
            elif key in ARG_LONG:
                if not has_value:
                    if i >= len(items):
                        raise Delegate(token)
                    value = items[i]
                    i += 1
                _apply_arg(opts, ARG_LONG[key], key, value)
            else:
                raise Delegate(token)
            continue
        if token.startswith("-") and token != "-":
            cluster = token[1:]
            if cluster.isdigit():
                opts.before = opts.after = int(cluster)
                opts.passthrough.append(f"-C{cluster}")
                continue
            j = 0
            while j < len(cluster):
                ch = cluster[j]
                j += 1
                if ch in NO_ARG_SHORT:
                    _apply_flag(opts, NO_ARG_SHORT[ch])
                    opts.passthrough.append(f"-{ch}")
                elif ch in ARG_SHORT:
                    value = cluster[j:]
                    if not value:
                        if i >= len(items):
                            raise Delegate(token)
                        value = items[i]
                        i += 1
                    _apply_arg(opts, ch, ch, value)
                    break
                else:
                    raise Delegate(f"-{ch}")
            continue
        positional.append(token)
    if not opts.patterns:
        if not positional:
            raise Delegate("no pattern")
        opts.patterns.append(positional.pop(0))
    opts.operands = positional
    # grep: a newline inside a pattern separates patterns.
    opts.patterns = [p for raw in opts.patterns for p in raw.split("\n")]
    return opts


# --------------------------------------------------------------------------- regex


META = set(".^$|?*+()[]{}\\")


def _escape(text: str) -> str:
    """Escape for both the Rust regex engine and Python re (no escaping of plain punctuation)."""
    return "".join("\\" + ch if ch in META else ch for ch in text)


def _bre_to_ere(pattern: str, basic: bool) -> str:
    out: List[str] = []
    i = 0
    n = len(pattern)
    while i < n:
        ch = pattern[i]
        if ch == "[":
            j = i + 1
            if j < n and pattern[j] == "^":
                j += 1
            if j < n and pattern[j] == "]":
                j += 1
            while j < n and pattern[j] != "]":
                if pattern[j] == "[" and j + 1 < n and pattern[j + 1] in ":.=":
                    close = pattern.find(pattern[j + 1] + "]", j + 2)
                    j = close + 2 if close != -1 else j + 1
                else:
                    j += 1
            out.append(pattern[i:j + 1])
            i = j + 1
            continue
        if ch == "\\" and i + 1 < n:
            nxt = pattern[i + 1]
            if nxt in "<>":
                out.append(r"\b")
            elif basic and nxt in "(){}|+?":
                out.append(nxt)
            else:
                out.append("\\" + nxt)
            i += 2
            continue
        if basic and ch in "(){}|+?":
            out.append("\\" + ch)
        elif basic and ch == "*" and (not out or out[-1] in ("(", "^", "|")):
            out.append(r"\*")
        elif basic and ch == "^" and out and out[-1] != "(":
            out.append(r"\^")  # BRE: `^` anchors only at the start
        elif basic and ch == "$" and i + 1 < n and pattern[i + 1:i + 3] != "\\)":
            out.append(r"\$")  # BRE: `$` anchors only at the end — `$this->db` is literal
        else:
            out.append(ch)
        i += 1
    return "".join(out)


@dataclass
class Query:
    text: str
    regex: bool
    local: re.Pattern


def build_query(opts: Opts) -> Query:
    if any(p == "" for p in opts.patterns):
        raise Delegate("empty pattern")
    if opts.syntax == "fixed":
        parts = [(_escape(p), False, p) for p in opts.patterns]
    else:
        parts = []
        for p in opts.patterns:
            converted = _bre_to_ere(p, opts.syntax == "basic")
            is_regex = any(ch in META for ch in converted)
            parts.append((converted, is_regex, p if not is_regex else converted))
    if len(parts) == 1 and not parts[0][1] and not opts.line_regexp:
        text, regex = parts[0][2], False
        body = _escape(text)
    else:
        body = "|".join(f"(?:{rx})" for rx, _, _ in parts) if len(parts) > 1 else parts[0][0]
        if opts.line_regexp:
            body = f"^(?:{body})$"
        text, regex = body, True
    local_body = body
    if opts.word and not opts.line_regexp:
        local_body = rf"(?<![A-Za-z0-9_])(?:{body})(?![A-Za-z0-9_])"
    try:
        local = re.compile(local_body, re.IGNORECASE if opts.ignore_case else 0)
    except re.error as exc:
        raise Delegate(f"pattern for local matching: {exc}") from exc
    return Query(text=text, regex=regex, local=local)


# --------------------------------------------------------------------------- Atlas MCP


def _mcp_call(name: str, arguments: dict) -> str:
    token = os.environ.get("ATLAS_AGENT_TOKEN", "").strip()
    if not token:
        raise AtlasError("ATLAS_AGENT_TOKEN is not set")
    url = f"{_base_url()}/mcp"
    body = json.dumps(
        {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}
    ).encode("utf-8")
    request = urllib.request.Request(
        url,
        data=body,
        method="POST",
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": MCP_PROTOCOL_VERSION,
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            raw = response.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")
        raise AtlasError(f"HTTP {exc.code} from {url}: {detail or exc.reason}") from exc
    except (urllib.error.URLError, OSError) as exc:
        raise AtlasError(f"cannot reach {url}: {exc}") from exc
    if raw.lstrip().startswith(("event:", "data:")):
        raw = "\n".join(line[5:].lstrip() for line in raw.splitlines() if line.startswith("data:"))
    try:
        message = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise AtlasError(f"non-JSON MCP response: {raw[:200]}") from exc
    if "error" in message:
        raise AtlasError(f"MCP error: {message['error'].get('message', message['error'])}")
    result = message.get("result") or {}
    text = "\n".join(
        str(block.get("text") or "")
        for block in (result.get("content") or [])
        if isinstance(block, dict) and block.get("type") == "text"
    )
    if result.get("isError"):
        raise AtlasError(text or f"{name} failed")
    return text


@dataclass
class AtlasResult:
    files: List[str] = field(default_factory=list)  # files with a match, in Atlas order
    skipped: List[str] = field(default_factory=list)  # files Atlas did not scan (too large)


def _is_vendor_path(rel: str) -> bool:
    return (
        rel == "vendor"
        or rel.startswith("vendor/")
        or "/vendor/" in rel
    )


def _remote_vendor_ok(rel: str, opts: Opts, operand: Operand) -> bool:
    """Without --include-vendor, drop vendor hits (parity with local_files; servers may
    still return declaration_paths). Explicit vendor/ operands stay allowed."""
    if opts.include_vendor or operand.rel == "vendor" or operand.rel.startswith("vendor/"):
        return True
    return not _is_vendor_path(rel)


def atlas_files(arguments: dict) -> AtlasResult:
    """Remote discovery via atlas_grep files_with_matches (ATLAS_GREP_REMOTE=1)."""
    result = AtlasResult()
    cursor: Optional[str] = None
    seen = set()
    for _ in range(MAX_PAGES):
        args = dict(arguments, output="files_with_matches", limit=PAGE_LIMIT)
        if cursor:
            args["cursor"] = cursor
        text = _mcp_call("atlas_grep", args)
        next_cursor = None
        incomplete = False
        for line in text.splitlines():
            if line.startswith("# grep "):
                incomplete = " incomplete" in f" {line} "
                if "next_cursor=" in line:
                    next_cursor = line.split("next_cursor=", 1)[1].split()[0]
                continue
            if line.startswith("# error"):
                raise AtlasError(line[2:])
            if line.startswith("# skipped "):
                result.skipped.append(line[len("# skipped "):].rsplit(" ", 1)[0])
                continue
            if line and not line.startswith("#"):
                result.files.append(line)
        if incomplete and not next_cursor:
            raise AtlasError("atlas_grep returned an incomplete result")
        if not next_cursor or next_cursor in seen:
            break
        seen.add(next_cursor)
        cursor = next_cursor
    else:
        raise AtlasError("too many result pages")
    return result


def _excluded_path(rel: str, setup: Setup) -> bool:
    if not rel:
        return False
    if any(part in ALWAYS_SKIPPED for part in rel.split("/")):
        return True
    if Path(rel).name.startswith(".env"):
        return True
    return any(_glob_match(rel, pattern) for pattern in setup.exclude)


def _area_allows(rel: str, opts: Opts, setup: Setup, operand: Operand) -> bool:
    areas = opts.areas or ([operand.area] if operand.area else [])
    if not areas:
        return True
    prefixes: List[str] = []
    for name in areas:
        prefixes.extend(setup.areas.get(name) or [])
    if not prefixes:
        return True
    return any(_under(rel, p) for p in prefixes)


def local_files(setup: Setup, operand: Operand, opts: Opts) -> AtlasResult:
    """List candidate files under the operand using setup.yaml scope (no MCP)."""
    root = operand.root
    result = AtlasResult()
    if not operand.is_dir:
        if not _path_selected(operand.rel, opts) or not _area_allows(operand.rel, opts, setup, operand):
            return result
        full = root / operand.rel
        try:
            size = full.stat().st_size
        except OSError:
            return result
        if size > setup.max_file_bytes:
            result.skipped.append(operand.rel)
        else:
            result.files.append(operand.rel)
        return result

    start = root / operand.rel if operand.rel else root
    if operand.rel == "":
        # Project root: walk watch dirs only (and vendor when requested).
        starts = []
        for watch in setup.watch:
            if watch == ".":
                starts = [root]
                break
            starts.append(root / watch)
        if opts.include_vendor and starts != [root]:
            starts.append(root / "vendor")
    else:
        starts = [start]

    seen: set = set()
    for base in starts:
        if not base.exists():
            continue
        for dirpath, dirnames, filenames in os.walk(base):
            rel_dir = os.path.relpath(dirpath, root)
            rel_dir = "" if rel_dir == "." else rel_dir.replace(os.sep, "/")
            if rel_dir != operand.rel and ".git" in filenames and _is_linked(Path(dirpath)):
                dirnames[:] = []  # another checkout of the same code, unless it was named
                continue
            dirnames[:] = [
                name
                for name in dirnames
                if name not in ALWAYS_SKIPPED
                and not _excluded_path(f"{rel_dir}/{name}" if rel_dir else name, setup)
            ]
            vendor_ok = (
                opts.include_vendor
                or operand.rel == "vendor"
                or operand.rel.startswith("vendor/")
            )
            if not vendor_ok and (rel_dir == "vendor" or rel_dir.startswith("vendor/")):
                dirnames[:] = []
                continue
            for name in filenames:
                rel = f"{rel_dir}/{name}" if rel_dir else name
                if rel in seen or _excluded_path(rel, setup):
                    continue
                if operand.rel and not _under(rel, operand.rel):
                    continue
                if not _area_allows(rel, opts, setup, operand):
                    continue
                if not _path_selected(rel, opts):
                    continue
                seen.add(rel)
                full = root / rel
                try:
                    size = full.stat().st_size
                except OSError:
                    continue
                if size > setup.max_file_bytes:
                    result.skipped.append(rel)
                else:
                    result.files.append(rel)
    result.files.sort()
    result.skipped.sort()
    return result


# --------------------------------------------------------------------------- operands


def _glob_match(path: str, pattern: str) -> bool:
    """Atlas exclude semantics: path prefix, `*` crosses `/`, a pattern without `/` matches a name."""
    parts = path.split("/")
    for k in range(1, len(parts) + 1):
        if fnmatch.fnmatchcase("/".join(parts[:k]), pattern):
            return True
    if "/" not in pattern:
        return any(fnmatch.fnmatchcase(part, pattern) for part in parts)
    return False


def _under(path: str, base: str) -> bool:
    return base == "" or path == base or path.startswith(base + "/")


@dataclass
class Operand:
    given: Optional[str]  # None: no operand, -r searches the current directory
    root: Path  # the checkout it belongs to
    rel: str  # relative to `root`, "" for the root
    is_dir: bool
    atlas: bool
    area: Optional[str] = None
    worktree: Optional[str] = None  # `worktree` argument of Atlas calls; None: the main checkout

    def display(self, path: str) -> str:
        if self.given is None:
            return os.path.relpath(self.root / path, Path.cwd())
        if not self.is_dir:
            return self.given
        sub = path[len(self.rel) + 1:] if self.rel else path
        return self.given.rstrip("/") + "/" + sub if self.given.rstrip("/") else "/" + sub


def _checkout(path: Path, root: Path) -> Tuple[Path, Optional[str]]:
    """The checkout that contains `path`, and how Atlas calls name it."""
    worktree = _worktree_of(path, root)
    if worktree is not None:
        return worktree, _git_pointer(worktree).name
    # A script installed in a worktree cannot tell which checkout Atlas serves. A path fits both:
    # Atlas takes its own folder for the main checkout and finds a worktree by its place.
    return root, str(root) if _is_linked(root) else None


def classify(given: Optional[str], root: Path, setup: Setup, opts: Opts) -> Operand:
    # resolve(): on macOS /var → /private/var, so abspath alone can look outside the root.
    absolute = Path(given if given is not None else ".").resolve()
    root, worktree = _checkout(absolute, root.resolve())
    is_dir = absolute.is_dir()
    if not absolute.exists():
        return Operand(given, root, "", False, atlas=False)
    if is_dir and not opts.recursive:
        raise Delegate("directory operand without -r")
    try:
        rel = absolute.relative_to(root).as_posix()
    except ValueError:
        return Operand(given, root, str(absolute), is_dir, atlas=False)
    if rel == ".":
        rel = ""
    if rel and (
        any(_glob_match(rel, p) for p in setup.exclude)
        or any(part in ALWAYS_SKIPPED for part in rel.split("/"))
        or Path(rel).name.startswith(".env")
    ):
        return Operand(given, root, rel, is_dir, atlas=False)
    watched = rel == "" or rel == "vendor" or rel.startswith("vendor/") or any(
        w == "." or _under(rel, w) for w in setup.watch
    )
    if not watched:
        return Operand(given, root, rel, is_dir, atlas=False)
    area = next((name for name, paths in setup.areas.items() for p in paths if rel and _under(rel, p)), None)
    return Operand(given, root, rel, is_dir, atlas=True, area=area, worktree=worktree)


def _path_selected(path: str, opts: Opts) -> bool:
    name = path.rsplit("/", 1)[-1]
    if opts.include_globs and not any(
        fnmatch.fnmatchcase(name, g) or fnmatch.fnmatchcase(path, g) for g in opts.include_globs
    ):
        return False
    if any(fnmatch.fnmatchcase(name, g) or fnmatch.fnmatchcase(path, g) for g in opts.exclude_globs):
        return False
    dirs = path.split("/")[:-1]
    for g in opts.exclude_dirs:
        g = g.rstrip("/")
        if any(fnmatch.fnmatchcase(d, g) for d in dirs):
            return False
        if "/" in g and any(fnmatch.fnmatchcase("/".join(dirs[:k]), g) for k in range(1, len(dirs) + 1)):
            return False
    return True


# --------------------------------------------------------------------------- output


class Printer:
    def __init__(self, opts: Opts, query: Query, show_filename: bool) -> None:
        self.opts = opts
        self.query = query
        self.show = show_filename
        self.out = sys.stdout.buffer
        self.printed_group = False
        self.matched = False

    def write(self, text: str) -> None:
        self.out.write(text.encode("utf-8", errors="surrogateescape"))

    def _color(self, code: str, text: str) -> str:
        return f"\033[{code}m\033[K{text}\033[m\033[K" if self.opts.color else text

    def _prefix(self, name: str, line_no: Optional[int], sep: str) -> str:
        bits = ""
        if self.show:
            bits = self._color("35", name) + ("\0" if self.opts.null else self._color("36", sep))
        if line_no is not None and self.opts.line_number:
            bits += self._color("32", str(line_no)) + self._color("36", sep)
        return bits

    def _highlight(self, text: str) -> str:
        if not self.opts.color:
            return text
        return self.query.local.sub(lambda m: self._color("01;31", m.group(0)) if m.group(0) else "", text)

    def file_lines(self, name: str, lines: List[str], numbers: List[int]) -> None:
        if not numbers:
            return
        self.matched = True
        if self.opts.quiet:
            return

        def text_of(n: int) -> str:
            return lines[n - 1]

        if self.opts.only_matching:
            for n in numbers:
                for match in self.query.local.finditer(text_of(n)):
                    if match.group(0):
                        self.write(self._prefix(name, n, ":") + self._color("01;31", match.group(0)) + "\n")
            return
        before, after = self.opts.before, self.opts.after
        total = len(lines)
        matched = set(numbers)
        groups: List[List[int]] = []
        for n in numbers:
            start = max(1, n - before)
            end = min(total, n + after)
            if groups and start <= groups[-1][-1] + 1:
                groups[-1].extend(range(groups[-1][-1] + 1, end + 1))
            else:
                groups.append(list(range(start, end + 1)))
        for group in groups:
            if (before or after) and self.printed_group:
                self.write(self._color("36", "--") + "\n")
            self.printed_group = True
            for n in group:
                if n in matched:
                    self.write(self._prefix(name, n, ":") + self._highlight(text_of(n)) + "\n")
                else:
                    self.write(self._prefix(name, n, "-") + text_of(n) + "\n")

    def count(self, name: str, value: int) -> None:
        if value:
            self.matched = True
        if self.opts.quiet:
            return
        self.write((self._prefix(name, None, ":") if self.show else "") + f"{value}\n")

    def file_name(self, name: str) -> None:
        self.matched = True
        if not self.opts.quiet:
            self.write(self._color("35", name) + ("\0" if self.opts.null else "\n"))

    def flush(self) -> None:
        self.out.flush()


def _read_lines(path: Path) -> Optional[List[str]]:
    try:
        data = path.read_bytes()
    except OSError:
        return None
    text = data.decode("utf-8", errors="surrogateescape")
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    return lines


# --------------------------------------------------------------------------- system grep


def _grep_local() -> Optional[Path]:
    """The program `.atlas/grep.local` points to: the backend chosen at install time.

    The link target, not the link: multi-call binaries (BusyBox) pick the command by the name
    they are started under. One step only, /bin/grep must not become /bin/busybox.
    """
    root = _project_root()
    if root is None:
        return None
    link = root / ".atlas" / GREP_LOCAL
    path = link.parent / os.readlink(link) if link.is_symlink() else link
    return path if path.is_file() and os.access(path, os.X_OK) else None


def _tried_greps() -> List[str]:
    return [p for p in os.environ.get(TRIED_ENV, "").split(os.pathsep) if p]


def _env_after(path: Path) -> Dict[str, str]:
    """Environment for starting `path`: a nested atlas-grep must not start it again."""
    return dict(os.environ, **{TRIED_ENV: os.pathsep.join([*_tried_greps(), os.path.abspath(path)])})


def _usable_grep(path: Path) -> bool:
    return (
        path.is_file()
        and os.access(path, os.X_OK)
        and path.resolve() != Path(__file__).resolve()
        and os.path.abspath(path) not in _tried_greps()
    )


@functools.lru_cache(maxsize=None)
def _is_ast_grep(path: Path) -> bool:
    # By version, not by name: on Linux /usr/bin/sg is shadow-utils, not ast-grep.
    try:
        version = subprocess.run(
            [str(path), "--version"], capture_output=True, text=True, timeout=10, env=_env_after(path)
        ).stdout
    except (OSError, subprocess.SubprocessError):
        return False
    return version.startswith("ast-grep")


def _system_grep() -> Path:
    local = _grep_local()
    if local is not None and _usable_grep(local) and not _is_ast_grep(local):
        return local
    for directory in os.environ.get("PATH", "").split(os.pathsep):
        candidate = Path(directory or ".") / "grep"
        if _usable_grep(candidate):
            return candidate
    print("atlas-grep: system grep not found", file=sys.stderr)
    raise SystemExit(EXIT_ERROR)


def _run_system_grep(opts: Opts, paths: List[str], show_filename: bool) -> int:
    if not paths:
        return EXIT_NO_MATCH
    grep = _system_grep()
    argv = [str(grep), *opts.passthrough, "-H" if show_filename else "-h"]
    for pattern in opts.patterns:
        argv += ["-e", pattern]
    argv += ["--", *paths]
    sys.stdout.flush()
    return subprocess.call(argv, env=_env_after(grep))


# --------------------------------------------------------------------------- main


def _atlas_arguments(query: Query, opts: Opts, operand: Operand) -> dict:
    arguments: dict = {
        "query": query.text,
        "regex": query.regex,
        "case_sensitive": not opts.ignore_case,
        "word": bool(opts.word and not opts.line_regexp),
        "include_tests": True,
        "include_vendor": opts.include_vendor or operand.rel == "vendor" or operand.rel.startswith("vendor/"),
        "context": 0,
    }
    if operand.rel:
        arguments["path_prefix"] = operand.rel + ("/" if operand.is_dir else "")
    areas = opts.areas or ([operand.area] if operand.area else [])
    if areas:
        arguments["area"] = areas if len(areas) > 1 else areas[0]
    if operand.worktree:
        arguments["worktree"] = operand.worktree
    if opts.include_globs:
        arguments["path_glob"] = [g if g.startswith("*") else "*" + g for g in opts.include_globs]
    return arguments


def _combined_arguments(query: Query, opts: Opts, operands: List[Operand]) -> dict:
    """One atlas_grep call for several operands of one checkout: `*` crosses `/`, so `dir/*` is the
    whole subtree."""
    first = operands[0]
    whole = Operand(None, first.root, "", True, atlas=True, worktree=first.worktree)
    arguments = _atlas_arguments(query, opts, whole)
    arguments["include_vendor"] = opts.include_vendor or any(
        o.rel == "vendor" or o.rel.startswith("vendor/") for o in operands
    )
    arguments.pop("path_glob", None)  # --include is applied locally to the returned files
    if all(o.rel for o in operands):
        arguments["path_glob"] = [_glob_escape(o.rel) + ("/*" if o.is_dir else "") for o in operands]
    return arguments


def _by_checkout(operands: List[Operand]) -> Dict[Optional[str], List[Operand]]:
    """Operands in Atlas scope by the `worktree` argument they need, in operand order."""
    groups: Dict[Optional[str], List[Operand]] = {}
    for operand in operands:
        if operand.atlas:
            groups.setdefault(operand.worktree, []).append(operand)
    return groups


def _glob_escape(path: str) -> str:
    return re.sub(r"([*?\[\]{}])", r"[\1]", path)


# Same bounds as the callers tree (`short` / two innermost conditions). `--nodes` is
# printed on ordinary symbol searches; a full `if` and a commented-out call drown
# receiver_class and the resolution.
_NODE_TEXT_LIMIT = 100
_NODE_CONDITIONS_KEPT = 2


def _compact_node_line(line: str) -> str:
    head, identity = _split_identity(line)
    return _shorten_comment_expression(_rewrite_conditions(head)) + identity


def _split_identity(line: str) -> Tuple[str, str]:
    marker = " | id="
    at = line.rfind(marker)
    if at < 0:
        return line, ""
    return line[:at], line[at:]


def _rewrite_conditions(text: str) -> str:
    spans = _condition_spans(text)
    if not spans:
        return text
    kept = spans[-_NODE_CONDITIONS_KEPT:]
    parts: List[str] = []
    cursor = 0
    if len(spans) > len(kept):
        parts.append(text[: spans[0][0]])
        parts.append(" …")
        cursor = kept[0][0]
    for start, end in kept:
        parts.append(text[cursor:start])
        parts.append(_format_condition(text[start:end]))
        cursor = end
    parts.append(text[cursor:])
    return "".join(parts)


def _condition_spans(text: str) -> List[Tuple[int, int]]:
    """` if(...)` at paren depth 0. A call expression may contain `if(` inside parens."""
    spans: List[Tuple[int, int]] = []
    depth = 0
    quote = ""
    i = 0
    while i < len(text):
        char = text[i]
        if quote:
            if char == "\\":
                i += 2
                continue
            if char == quote:
                quote = ""
            i += 1
            continue
        if char in "'\"":
            quote = char
            i += 1
            continue
        if char == "(":
            depth += 1
            i += 1
            continue
        if char == ")":
            depth = max(0, depth - 1)
            i += 1
            continue
        if depth == 0 and text.startswith(" if(", i):
            end = _close_paren(text, i + 3)
            spans.append((i, end))
            i = end
            continue
        i += 1
    return spans


def _close_paren(text: str, open_at: int) -> int:
    depth = 1
    quote = ""
    i = open_at + 1
    while i < len(text) and depth:
        char = text[i]
        if quote:
            if char == "\\":
                i += 2
                continue
            if char == quote:
                quote = ""
            i += 1
            continue
        if char in "'\"":
            quote = char
        elif char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        i += 1
    return i


def _format_condition(chunk: str) -> str:
    if not (chunk.startswith(" if(") and chunk.endswith(")")):
        return chunk
    body = " ".join(_strip_comments(chunk[4:-1]).split())
    if len(body) > _NODE_TEXT_LIMIT:
        body = body[: _NODE_TEXT_LIMIT - 1] + "…"
    return f" if({body})"


def _strip_comments(body: str) -> str:
    """Drop `/* */`. A collapsed `//` / `#` comment has lost its newline: drop words
    until the next token that is still code (`$…`, `&&`, `->`)."""
    body = re.sub(r"/\*.*?\*/", " ", body)
    out: List[str] = []
    i = 0
    while i < len(body):
        line_comment = body.startswith("//", i) and (i == 0 or body[i - 1] != ":")
        hash_comment = (
            body[i] == "#"
            and (i == 0 or body[i - 1].isspace())
            and not body.startswith("#[", i)
        )
        if line_comment or hash_comment:
            i = _skip_comment_words(body, i + (2 if line_comment else 1))
            out.append(" ")
            continue
        out.append(body[i])
        i += 1
    return "".join(out)


def _skip_comment_words(body: str, i: int) -> int:
    i = _skip_space(body, i)
    while i < len(body):
        end = i
        while end < len(body) and not body[end].isspace():
            end += 1
        if _looks_like_code(body[i:end]):
            return i
        i = _skip_space(body, end)
    return i


def _skip_space(body: str, i: int) -> int:
    while i < len(body) and body[i].isspace():
        i += 1
    return i


def _looks_like_code(word: str) -> bool:
    if not word:
        return False
    if word in {"&&", "||", "and", "or", "xor"}:
        return True
    if word[0] in "$!(" or word[0].isdigit():
        return True
    if "->" in word or "::" in word or "(" in word:
        return True
    return any(op in word for op in ("===", "!==", "==", "!=", ">=", "<=", ">", "<"))


def _shorten_comment_expression(text: str) -> str:
    if not re.search(r"(?:^| )commented(?: |$)", _mask_conditions(text)):
        return text
    for match in re.finditer(r'(?<![\w.])expression=("(?:\\.|[^"\\])*"|[^\s]+)', text):
        if any(start <= match.start() < end for start, end in _condition_spans(text)):
            continue
        value = " ".join(_decode_field(match.group(1)).split()).lstrip("*").strip()
        if len(value) <= _NODE_TEXT_LIMIT:
            return text
        value = value[: _NODE_TEXT_LIMIT - 1] + "…"
        encoded = json.dumps(value, ensure_ascii=False) if _needs_quotes(value) else value
        return text[: match.start(1)] + encoded + text[match.end(1) :]
    return text


def _mask_conditions(text: str) -> str:
    parts: List[str] = []
    cursor = 0
    for start, end in _condition_spans(text):
        parts.append(text[cursor:start])
        parts.append(" " * (end - start))
        cursor = end
    parts.append(text[cursor:])
    return "".join(parts)


def _decode_field(raw: str) -> str:
    if raw.startswith('"'):
        try:
            loaded = json.loads(raw)
        except json.JSONDecodeError:
            return raw
        if isinstance(loaded, str):
            return loaded
    return raw


def _needs_quotes(value: str) -> bool:
    return not value or any(char.isspace() or char == '"' for char in value) or value[0] in "[{"


def _print_nodes(opts: Opts, operands: List[Operand], printer: Printer) -> None:
    if opts.quiet or opts.count or opts.files_with_matches:
        return
    groups = _by_checkout(operands)
    for worktree, group in groups.items():
        # The matches are already found: without Atlas only the nodes are missing.
        try:
            lines = _node_lines(opts, worktree, group)
        except AtlasError as exc:
            if not opts.no_messages:
                print(f"atlas-grep: no graph nodes: {exc}", file=sys.stderr)
            continue
        if lines:
            # Paths are relative to their checkout, so several of them must be told apart.
            title = f" worktree={worktree or 'main'}" if len(groups) > 1 else ""
            printer.write(f"# atlas nodes{title}\n" + "\n".join(lines) + "\n")


def _node_lines(opts: Opts, worktree: Optional[str], operands: List[Operand]) -> List[str]:
    arguments: dict = {
        "query": opts.patterns[0],
        "mode": "text" if opts.word else "substring",
        "limit": 100,
        "include_tests": True,
    }
    if opts.areas:
        arguments["area"] = opts.areas
    if worktree:
        arguments["worktree"] = worktree
    lines: List[str] = []
    cursor = None
    for _ in range(20):
        if cursor:
            arguments["cursor"] = cursor
        text = _mcp_call("atlas_search", arguments)
        cursor = None
        for line in text.splitlines():
            if line.startswith("# search ") and "next_cursor=" in line:
                cursor = line.split("next_cursor=", 1)[1].split()[0]
            elif line and not line.startswith("#"):
                path = line.split(":", 1)[0]
                if any(_under(path, o.rel) for o in operands):
                    lines.append(_compact_node_line(line))
        if not cursor:
            break
    return lines


def run(opts: Opts, root: Path, setup: Setup) -> int:
    query = build_query(opts)
    givens: List[Optional[str]] = opts.operands or [None]
    if any(g == "-" for g in givens) or (not opts.operands and not opts.recursive):
        raise Delegate("stdin")
    operands = [classify(g, root, setup, opts) for g in givens]
    if opts.with_filename is not None:
        show = opts.with_filename
    else:
        # BSD grep and ugrep (Claude Code's grep) name the file under -r even for one file operand;
        # GNU grep would not.
        show = len(givens) > 1 or opts.recursive

    # Local walk by default (setup.yaml scope). ATLAS_GREP_REMOTE=1 uses atlas_grep instead.
    remote = os.environ.get("ATLAS_GREP_REMOTE", "").strip() not in ("", "0", "false", "no")
    answers: List[Optional[AtlasResult]] = []
    if remote:
        shared = {
            worktree: atlas_files(
                _atlas_arguments(query, opts, group[0])
                if len(group) == 1
                else _combined_arguments(query, opts, group)
            )
            for worktree, group in _by_checkout(operands).items()
        }
        answers = [
            AtlasResult(
                files=[
                    f
                    for f in shared[o.worktree].files
                    if _under(f, o.rel) and _remote_vendor_ok(f, opts, o)
                ],
                skipped=[f for f in shared[o.worktree].skipped if _under(f, o.rel)],
            )
            if o.atlas
            else None
            for o in operands
        ]
    else:
        answers = [
            local_files(setup, o, opts) if o.atlas else None for o in operands
        ]

    printer = Printer(opts, query, show)
    errors = False
    fallback_matched = False
    for operand, answer in zip(operands, answers):
        if opts.quiet and (printer.matched or fallback_matched):
            break
        if answer is None:
            if not os.path.exists(os.path.abspath(operand.given or ".")):
                if not opts.no_messages:
                    print(f"atlas-grep: {operand.given}: No such file or directory", file=sys.stderr)
                errors = True
                continue
            printer.flush()
            code = _run_system_grep(opts, [operand.given or "."], show)
            fallback_matched |= code == 0
            errors |= code > 1
            continue
        for path in answer.files:
            if not _under(path, operand.rel) or not _path_selected(path, opts):
                continue
            name = operand.display(path)
            lines = _read_lines(operand.root / path)
            if lines is None:
                if not opts.no_messages:
                    print(f"atlas-grep: {name}: cannot read", file=sys.stderr)
                errors = True
                continue
            # local_files() returns every candidate; match before -l/-q (unlike remote
            # atlas_grep files_with_matches, which already filtered).
            if opts.quiet or opts.files_with_matches:
                if any(query.local.search(text) for text in lines):
                    printer.file_name(name)
                    if opts.quiet:
                        break
                continue
            numbers = [n for n, text in enumerate(lines, 1) if query.local.search(text)]
            if opts.max_count is not None:
                numbers = numbers[: max(0, opts.max_count)]
            if opts.count:
                printer.count(name, len(numbers))
            else:
                printer.file_lines(name, lines, numbers)
        if opts.count and not operand.is_dir and operand.rel not in answer.files:
            printer.count(operand.display(operand.rel), 0)
        extra = [operand.display(p) for p in answer.skipped if _under(p, operand.rel)]
        if extra and not (opts.quiet and printer.matched):
            printer.flush()
            code = _run_system_grep(opts, extra, show)
            fallback_matched |= code == 0
            errors |= code > 1
    if opts.nodes:
        _print_nodes(opts, operands, printer)
    printer.flush()
    matched = printer.matched or fallback_matched
    if opts.quiet and matched:
        return EXIT_MATCH
    if errors:
        return EXIT_ERROR
    return EXIT_MATCH if matched else EXIT_NO_MATCH


def _delegate(grep_argv: List[str], reason: Optional[str], quiet_errors: bool) -> None:
    if reason and os.environ.get("ATLAS_GREP_DEBUG"):
        print(f"atlas-grep: system grep ({reason})", file=sys.stderr)
    elif reason and not quiet_errors and "invalid regex" not in reason:
        print(f"atlas-grep: using system grep: {reason}", file=sys.stderr)
    sys.stdout.flush()
    grep = _system_grep()
    os.execve(grep, [str(grep), *grep_argv], _env_after(grep))


# --------------------------------------------------------------------------- structural search


# Parsed grep options that have no meaning for an ast-grep pattern.
AST_UNSUPPORTED = (
    ("ignore_case", "-i"),
    ("word", "-w"),
    ("line_regexp", "-x"),
    ("only_matching", "-o"),
    ("max_count", "-m"),
)
NEVER_MATCHES = re.compile(r"(?!)")


def _ast_tool() -> Path:
    local = _grep_local()
    if local is None or not _is_ast_grep(local):
        raise AstError(
            f".atlas/{GREP_LOCAL} is not ast-grep; install ast-grep and link it with "
            "examples/install-agent-hints.sh --search=ast-grep <project>"
        )
    return local


def _structural_opts(grep_argv: List[str], flags: AtlasFlags, setup: Setup) -> Opts:
    if flags.ast is not None and flags.rule is not None:
        raise AstError("use either --ast or --rule")
    if flags.nodes:
        raise AstError("--nodes is not supported with --ast/--rule")
    problem = _unknown_areas(flags.areas, setup)
    if problem:
        raise AstError(problem)
    try:
        # The structural pattern stands in for the grep pattern, so every positional is an operand.
        opts = parse_argv(["-e", "ast", *grep_argv])
    except Delegate as exc:
        raise AstError(f"option not supported with --ast/--rule: {exc}") from exc
    used = [flag for name, flag in AST_UNSUPPORTED if getattr(opts, name) not in (False, None)]
    if opts.syntax != "basic":
        used.append("-E/-F/-P")
    if len(opts.patterns) > 1:
        used.append("-e/-f")
    if used:
        raise AstError(f"option not supported with --ast/--rule: {' '.join(used)}")
    opts.recursive = True
    opts.areas, opts.include_vendor = flags.areas, flags.include_vendor
    return opts


def _structural_command(tool: Path, flags: AtlasFlags) -> List[str]:
    if flags.ast is not None:
        return [str(tool), "run", "--pattern", flags.ast, "--lang", "php", "--json=stream"]
    return [str(tool), "scan", "--rule", str(flags.rule), "--json=stream"]


def _unscoped_files(operand: Operand, opts: Opts) -> List[str]:
    """Every regular file of an operand outside the setup.yaml scope, like `grep -r`.

    ast-grep does not walk the directory itself: it would obey .gitignore and skip hidden files.
    """
    base = operand.root / operand.rel
    if operand.is_dir:
        found = sorted(
            os.path.relpath(os.path.join(directory, name), base).replace(os.sep, "/")
            for directory, _, names in os.walk(base)
            for name in names
            if os.path.isfile(os.path.join(directory, name))
        )
    else:
        found = [base.name]
    # `rel` is absolute outside the project: filters then see only the path inside the operand.
    inside_project = not os.path.isabs(operand.rel)
    files = []
    for sub in found:
        path = f"{operand.rel}/{sub}" if operand.is_dir else operand.rel
        if _path_selected(path if inside_project else sub, opts):
            files.append(operand.display(path))
    return files


def _structural_paths(opts: Opts, root: Path, setup: Setup) -> List[str]:
    """Files for ast-grep in operand order, each file once under its first spelling."""
    paths: Dict[str, str] = {}
    for given in opts.operands or [None]:
        if given == "-":
            raise AstError("stdin is not supported with --ast/--rule")
        operand = classify(given, root, setup, opts)
        if operand.atlas:
            answer = local_files(setup, operand, opts)
            files = [operand.display(p) for p in sorted(answer.files + answer.skipped)]
        elif os.path.exists(given or "."):
            files = _unscoped_files(operand, opts)
        else:
            raise AstError(f"{given}: No such file or directory")
        for path in files:
            paths.setdefault(os.path.abspath(path), path)
    return list(paths.values())


def _structural_matches(command: List[str], paths: List[str]) -> Tuple[Dict[str, List[Tuple[int, int]]], bool]:
    """1-based line spans of the files with a match, in the order of `paths`; second value:
    ast-grep reported an error."""
    spans: Dict[str, List[Tuple[int, int]]] = {}
    failed = False
    for start in range(0, len(paths), AST_BATCH):
        sys.stdout.flush()
        result = subprocess.run(
            [*command, "--", *paths[start:start + AST_BATCH]], capture_output=True, text=True
        )
        if result.stderr:
            sys.stderr.write(result.stderr)
        failed |= result.returncode not in (0, 1)
        # Not splitlines(): ast-grep leaves U+2028, U+2029 and U+0085 unescaped inside a record.
        for raw in filter(None, result.stdout.split("\n")):
            match = json.loads(raw)
            span = match["range"]
            spans.setdefault(os.path.abspath(match["file"]), []).append(
                (span["start"]["line"] + 1, span["end"]["line"] + 1)
            )
    # ast-grep answers in the order its threads finish.
    found = ((path, spans.get(os.path.abspath(path))) for path in paths)
    return {path: lines for path, lines in found if lines}, failed


def run_structural(flags: AtlasFlags, opts: Opts, root: Path, setup: Setup) -> int:
    tool = _ast_tool()
    paths = _structural_paths(opts, root, setup)
    spans, failed = _structural_matches(_structural_command(tool, flags), paths) if paths else ({}, False)
    show = opts.with_filename if opts.with_filename is not None else True
    printer = Printer(opts, Query(text=flags.ast or "", regex=False, local=NEVER_MATCHES), show)
    for name, found in spans.items():
        if opts.quiet:
            printer.matched = True
            break
        if opts.files_with_matches:
            printer.file_name(name)
        elif opts.count:
            printer.count(name, len(found))
        else:
            lines = _read_lines(Path(name))
            if lines is None:
                print(f"atlas-grep: {name}: cannot read", file=sys.stderr)
                failed = True
                continue
            numbers = sorted({n for first, last in found for n in range(first, last + 1)})
            printer.file_lines(name, lines, numbers)
    printer.flush()
    if printer.matched:
        return EXIT_MATCH
    return EXIT_ERROR if failed else EXIT_NO_MATCH


def main_structural(grep_argv: List[str], flags: AtlasFlags, root: Optional[Path]) -> int:
    try:
        if root is None:
            raise AstError("no .atlas directory above the current one")
        setup = _load_setup(root)
        opts = _structural_opts(grep_argv, flags, setup)
        return run_structural(flags, opts, root, setup)
    except AstError as exc:
        print(f"atlas-grep: {exc}", file=sys.stderr)
        return EXIT_ERROR


def _unknown_areas(areas: List[str], setup: Setup) -> Optional[str]:
    unknown = [a for a in areas if a not in setup.areas]
    if not unknown:
        return None
    return f"unknown area {', '.join(unknown)}; known: {', '.join(setup.areas)}"


def main(argv: Optional[Sequence[str]] = None) -> int:
    raw = list(sys.argv[1:] if argv is None else argv)
    grep_argv, flags = _split_atlas_flags(raw)
    root = _project_root()
    if flags.structural:
        return main_structural(grep_argv, flags, root)
    if root is None:
        _delegate(grep_argv, "no .atlas directory above the current one", False)
    _load_env(root)
    setup = _load_setup(root)
    try:
        opts = parse_argv(grep_argv)
    except Delegate as exc:
        _delegate(grep_argv, str(exc) if os.environ.get("ATLAS_GREP_DEBUG") else None, True)
        return EXIT_ERROR
    problem = _unknown_areas(flags.areas, setup)
    if problem:
        print(f"atlas-grep: {problem}", file=sys.stderr)
        return EXIT_ERROR
    opts.areas, opts.include_vendor, opts.nodes = flags.areas, flags.include_vendor, flags.nodes
    try:
        return run(opts, root, setup)
    except Delegate as exc:
        _delegate(grep_argv, str(exc) if os.environ.get("ATLAS_GREP_DEBUG") else None, True)
    except AtlasError as exc:
        _delegate(grep_argv, str(exc), opts.no_messages)
    return EXIT_ERROR


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except BrokenPipeError:
        try:
            sys.stdout.close()
        except Exception:
            pass
        raise SystemExit(EXIT_MATCH)
