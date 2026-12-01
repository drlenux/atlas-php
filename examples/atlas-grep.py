#!/usr/bin/env python3
"""Drop-in grep CLI → Code Atlas (`atlas_search` withGrep=true + `atlas_grep`).

Install: copy to <project>/.atlas/atlas-grep.py && chmod +x
Usage:   .atlas/atlas-grep.py [grep-options] <pattern> [path ...]

Mapping:
  atlas_search(withGrep=true)  → graph nodes (always)
  atlas_grep                   → text hits with full engine flags
  client                       → -l/-c/-L/-v/-o/-H/-h/-n/-b/-q/--color/--null

ENV: ATLAS_AGENT_TOKEN (required), ATLAS_HOST_PORT (8080) or ATLAS_URL.
"""
from __future__ import annotations

import json
import os
import re
import sys
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

EXIT_MATCH = 0
EXIT_NO_MATCH = 1
EXIT_ERROR = 2
DEFAULT_LIMIT = 50
MAX_PAGES = 40
ATLAS_CONTEXT_MAX = 5


def _die(message: str, code: int = EXIT_ERROR) -> None:
    print(f"atlas-grep: {message}", file=sys.stderr)
    raise SystemExit(code)


def _load_dotenv(start: Path) -> None:
    for directory in [start, *start.parents]:
        env_path = directory / ".env"
        if not env_path.is_file():
            continue
        try:
            text = env_path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return
        for raw in text.splitlines():
            line = raw.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            key, value = line.split("=", 1)
            key = key.strip()
            if key and key not in os.environ:
                os.environ[key] = value.strip().strip("'").strip('"')
        return


def _base_url() -> str:
    explicit = os.environ.get("ATLAS_URL", "").rstrip("/")
    if explicit:
        return explicit
    return f"http://127.0.0.1:{os.environ.get('ATLAS_HOST_PORT', '8080')}"


def _token() -> str:
    token = os.environ.get("ATLAS_AGENT_TOKEN", "").strip()
    if not token:
        _die("ATLAS_AGENT_TOKEN is required")
    return token


@dataclass
class GrepArgs:
    patterns: List[str] = field(default_factory=list)
    paths: List[str] = field(default_factory=list)
    ignore_case: bool = False
    word: bool = False
    line_regexp: bool = False
    invert: bool = False
    line_number: bool = False
    with_filename: Optional[bool] = None
    count: bool = False
    files_with_matches: bool = False
    files_without_match: bool = False
    only_matching: bool = False
    byte_offset: bool = False
    max_count: Optional[int] = None
    context_before: int = 0
    context_after: int = 0
    quiet: bool = False
    recursive: bool = False
    extended_regexp: bool = False
    fixed_strings: bool = False
    basic_regexp: bool = False
    null_output: bool = False
    null_data: bool = False
    color: str = "auto"
    label: str = "(standard input)"
    include_globs: List[str] = field(default_factory=list)
    exclude_globs: List[str] = field(default_factory=list)
    exclude_dirs: List[str] = field(default_factory=list)
    include_tests: bool = False
    include_vendor: bool = False
    area: Optional[str] = None
    limit: int = DEFAULT_LIMIT
    text_all: bool = False
    binary_without_match: bool = False
    binary_files: str = "binary"
    no_messages: bool = False
    devices: str = "read"
    directories: str = "read"
    follow_symlinks: Optional[bool] = None
    decompress: bool = False
    help: bool = False
    version: bool = False


def _need_arg(flag: str, value: Optional[str], argv: List[str], i: int) -> Tuple[str, int]:
    if value is not None:
        return value, i
    if i >= len(argv):
        _die(f"option requires an argument -- {flag.lstrip('-')}")
    return argv[i], i + 1


def _need_int(flag: str, value: Optional[str], argv: List[str], i: int) -> Tuple[int, int]:
    raw, i = _need_arg(flag, value, argv, i)
    try:
        return int(raw), i
    except ValueError:
        _die(f"invalid number for {flag}: {raw}")


def _read_patterns_file(path: str) -> List[str]:
    try:
        text = Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError as exc:
        _die(f"{path}: {exc}")
    return [line.rstrip("\n") for line in text.splitlines() if line != ""]


def _set_flag(args: GrepArgs, name: str) -> None:
    if name in ("i", "y", "ignore-case"):
        args.ignore_case = True
    elif name in ("w", "word-regexp"):
        args.word = True
    elif name in ("x", "line-regexp"):
        args.line_regexp = True
    elif name in ("v", "invert-match"):
        args.invert = True
    elif name in ("n", "line-number"):
        args.line_number = True
    elif name in ("H", "with-filename"):
        args.with_filename = True
    elif name in ("h", "no-filename"):
        args.with_filename = False
    elif name in ("c", "count"):
        args.count = True
    elif name in ("l", "files-with-matches"):
        args.files_with_matches = True
    elif name in ("L", "files-without-match"):
        args.files_without_match = True
    elif name in ("o", "only-matching"):
        args.only_matching = True
    elif name in ("b", "byte-offset"):
        args.byte_offset = True
    elif name in ("q", "quiet", "silent"):
        args.quiet = True
    elif name in ("r", "R", "recursive"):
        args.recursive = True
        args.directories = "recurse"
    elif name in ("E", "extended-regexp"):
        args.extended_regexp = True
        args.fixed_strings = False
    elif name in ("F", "fixed-strings"):
        args.fixed_strings = True
        args.extended_regexp = False
        args.basic_regexp = False
    elif name in ("G", "basic-regexp"):
        args.basic_regexp = True
        args.fixed_strings = False
    elif name in ("a", "text"):
        args.text_all = True
        args.binary_files = "text"
    elif name == "I":
        args.binary_without_match = True
        args.binary_files = "without-match"
    elif name in ("U", "binary"):
        args.binary_files = "binary"
    elif name in ("s", "no-messages"):
        args.no_messages = True
    elif name == "null":
        args.null_output = True
    elif name in ("z", "null-data"):
        args.null_data = True
    elif name in ("Z", "decompress", "J", "bz2decompress", "M", "lzma", "X", "xz"):
        args.decompress = True
    elif name in ("V", "version"):
        args.version = True
    elif name == "help":
        args.help = True
    elif name == "include-tests":
        args.include_tests = True
    elif name == "include-vendor":
        args.include_vendor = True
    elif name in ("O", "p"):
        args.follow_symlinks = False
    elif name == "S":
        args.follow_symlinks = True
    elif name in ("u", "mmap", "line-buffered"):
        pass
    else:
        _die(f"invalid option -- {name}")


def parse_argv(argv: Sequence[str]) -> GrepArgs:
    args = GrepArgs()
    i = 0
    items = list(argv)
    while i < len(items):
        token = items[i]
        i += 1

        if token == "--":
            args.paths.extend(items[i:])
            break

        if token.startswith("--"):
            key, _, attached = token.partition("=")
            value: Optional[str] = attached if _ else None
            if key in ("--regexp",):
                val, i = _need_arg(key, value, items, i)
                args.patterns.append(val)
            elif key == "--file":
                val, i = _need_arg(key, value, items, i)
                args.patterns.extend(_read_patterns_file(val))
            elif key == "--max-count":
                num, i = _need_int(key, value, items, i)
                args.max_count = num
            elif key == "--after-context":
                num, i = _need_int(key, value, items, i)
                args.context_after = num
            elif key == "--before-context":
                num, i = _need_int(key, value, items, i)
                args.context_before = num
            elif key == "--context":
                num, i = _need_int(key, value, items, i)
                args.context_before = args.context_after = num
            elif key in ("--color", "--colour"):
                if value is not None:
                    args.color = value
                elif i < len(items) and items[i] in ("never", "always", "auto"):
                    args.color = items[i]
                    i += 1
                else:
                    args.color = "auto"
            elif key == "--label":
                val, i = _need_arg(key, value, items, i)
                args.label = val
            elif key == "--include":
                val, i = _need_arg(key, value, items, i)
                args.include_globs.append(val)
            elif key == "--exclude":
                val, i = _need_arg(key, value, items, i)
                args.exclude_globs.append(val)
            elif key == "--exclude-dir":
                val, i = _need_arg(key, value, items, i)
                args.exclude_dirs.append(val)
            elif key == "--devices":
                val, i = _need_arg(key, value, items, i)
                args.devices = val
            elif key == "--directories":
                val, i = _need_arg(key, value, items, i)
                args.directories = val
                if val == "recurse":
                    args.recursive = True
            elif key == "--binary-files":
                val, i = _need_arg(key, value, items, i)
                args.binary_files = val
                args.text_all = val == "text"
                args.binary_without_match = val == "without-match"
            elif key == "--area":
                val, i = _need_arg(key, value, items, i)
                args.area = val
            elif key == "--limit":
                num, i = _need_int(key, value, items, i)
                args.limit = max(1, min(100, num))
            elif key.startswith("--") and key[2:]:
                _set_flag(args, key[2:])
            else:
                _die(f"unrecognized option '{token}'")
            continue

        if token.startswith("-") and token != "-":
            cluster = token[1:]
            j = 0
            while j < len(cluster):
                ch = cluster[j]
                j += 1
                if ch == "e":
                    rest = cluster[j:]
                    if rest:
                        args.patterns.append(rest)
                        break
                    val, i = _need_arg("-e", None, items, i)
                    args.patterns.append(val)
                elif ch == "f":
                    rest = cluster[j:]
                    if rest:
                        args.patterns.extend(_read_patterns_file(rest))
                        break
                    val, i = _need_arg("-f", None, items, i)
                    args.patterns.extend(_read_patterns_file(val))
                elif ch == "m":
                    rest = cluster[j:]
                    num, i = _need_int("-m", rest or None, items, i)
                    args.max_count = num
                    break
                elif ch == "A":
                    rest = cluster[j:]
                    num, i = _need_int("-A", rest or None, items, i)
                    args.context_after = num
                    break
                elif ch == "B":
                    rest = cluster[j:]
                    num, i = _need_int("-B", rest or None, items, i)
                    args.context_before = num
                    break
                elif ch == "C":
                    rest = cluster[j:]
                    num, i = _need_int("-C", rest or None, items, i)
                    args.context_before = args.context_after = num
                    break
                elif ch == "D":
                    rest = cluster[j:]
                    val, i = _need_arg("-D", rest or None, items, i)
                    args.devices = val
                    break
                elif ch == "d":
                    rest = cluster[j:]
                    val, i = _need_arg("-d", rest or None, items, i)
                    args.directories = val
                    if val == "recurse":
                        args.recursive = True
                    break
                else:
                    _set_flag(args, ch)
            continue

        if not args.patterns:
            args.patterns.append(token)
        else:
            args.paths.append(token)
            args.paths.extend(items[i:])
            break
    return args


def _regex_mode(args: GrepArgs) -> bool:
    if args.fixed_strings:
        return False
    return args.extended_regexp or args.basic_regexp


def _compile_pattern(pattern: str, args: GrepArgs) -> re.Pattern[str]:
    flags = re.IGNORECASE if args.ignore_case else 0
    if args.fixed_strings or not _regex_mode(args):
        body = re.escape(pattern)
    else:
        body = pattern
    if args.word and not args.line_regexp:
        body = rf"\b(?:{body})\b"
    if args.line_regexp:
        body = rf"^(?:{body})$"
    try:
        return re.compile(body, flags)
    except re.error as exc:
        _die(f"invalid pattern: {exc}")
        raise


def _atlas_query(pattern: str, args: GrepArgs) -> Tuple[str, bool]:
    """Return (query, force_regex) for atlas_grep."""
    if args.line_regexp:
        if args.fixed_strings or not _regex_mode(args):
            return f"^{re.escape(pattern)}$", True
        return f"^(?:{pattern})$", True
    return pattern, _regex_mode(args)


def _path_globs(args: GrepArgs) -> List[str]:
    globs: List[str] = []
    globs.extend(args.include_globs)
    for g in args.exclude_globs:
        globs.append(g if g.startswith("!") else f"!{g}")
    for d in args.exclude_dirs:
        pat = d.strip("/")
        globs.extend([f"!{pat}", f"!{pat}/**", f"!*/{pat}", f"!*/{pat}/**"])
    if _path_prefix(args):
        return globs
    for path in args.paths:
        p = path.rstrip("/")
        if any(ch in p for ch in "*?[{"):
            globs.append(p)
        else:
            path_obj = Path(p)
            if path_obj.suffix or (path_obj.exists() and path_obj.is_file()):
                globs.extend([p, f"**/{p}"])
            else:
                globs.extend([f"{p}/**", f"**/{p}/**", p])
    return globs


def _path_prefix(args: GrepArgs) -> Optional[str]:
    if len(args.paths) != 1:
        return None
    if args.include_globs or args.exclude_globs or args.exclude_dirs:
        return None
    p = args.paths[0].rstrip("/")
    if any(ch in p for ch in "*?[{"):
        return None
    return p


def _page_limit(args: GrepArgs, cap: int = 200) -> int:
    limit = args.limit
    if args.max_count is not None:
        limit = min(limit, max(1, args.max_count))
    return max(1, min(cap, limit))


def _context(args: GrepArgs) -> int:
    return max(0, min(ATLAS_CONTEXT_MAX, max(args.context_before, args.context_after)))


def _grep_output_mode(args: GrepArgs) -> str:
    if args.files_with_matches or args.files_without_match:
        return "files_with_matches"
    if args.count and not args.invert:
        return "count"
    return "content"


def _search_payload(pattern: str, args: GrepArgs, cursor: Optional[str]) -> dict:
    mode = "text" if args.word and not args.line_regexp else "substring"
    payload = {
        "query": pattern,
        "withGrep": True,
        "mode": mode,
        "limit": _page_limit(args, cap=100),
        "include_tests": args.include_tests,
    }
    if args.area:
        payload["area"] = args.area
    if cursor:
        payload["cursor"] = cursor
    return payload


def _grep_payload(pattern: str, args: GrepArgs, cursor: Optional[str]) -> dict:
    query, force_regex = _atlas_query(pattern, args)
    payload = {
        "query": query,
        "regex": force_regex,
        "case_sensitive": not args.ignore_case,
        "word": bool(args.word and not args.line_regexp),
        "include_tests": args.include_tests,
        "include_vendor": args.include_vendor,
        "output": _grep_output_mode(args),
        "context": _context(args),
        "limit": _page_limit(args),
    }
    if args.area:
        payload["area"] = args.area
    prefix = _path_prefix(args)
    if prefix:
        payload["path_prefix"] = prefix
    globs = _path_globs(args)
    if globs:
        payload["path_glob"] = globs if len(globs) != 1 else globs[0]
    if cursor:
        payload["cursor"] = cursor
    return payload


def _mcp_call(name: str, arguments: dict, no_messages: bool = False) -> str:
    url = f"{_base_url()}/mcp"
    payload = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }
    request = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        method="POST",
        headers={
            "Authorization": f"Bearer {_token()}",
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            body = response.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode("utf-8", errors="replace")
        msg = f"HTTP {exc.code} from {url}: {detail or exc.reason}"
        if no_messages:
            raise SystemExit(EXIT_ERROR) from exc
        _die(msg)
    except urllib.error.URLError as exc:
        if no_messages:
            raise SystemExit(EXIT_ERROR) from exc
        _die(f"cannot reach {url}: {exc.reason}")

    if body.lstrip().startswith("event:") or "\ndata:" in body or body.startswith("data:"):
        chunks = [line[5:].lstrip() for line in body.splitlines() if line.startswith("data:")]
        body = "\n".join(chunks) if chunks else body
    try:
        message = json.loads(body)
    except json.JSONDecodeError:
        _die(f"non-JSON MCP response: {body[:300]}")
    if "error" in message:
        _die(f"MCP error: {message['error'].get('message', message['error'])}")
    result = message.get("result") or {}
    if result.get("isError"):
        _die(_content_text(result) or f"{name} failed")
    return _content_text(result)


def _content_text(result: dict) -> str:
    parts = [
        str(block.get("text") or "")
        for block in (result.get("content") or [])
        if isinstance(block, dict) and block.get("type") == "text"
    ]
    if parts:
        return "\n".join(parts)
    if isinstance(result.get("text"), str):
        return result["text"]
    return ""


def _next_cursor(text: str, header_prefix: str, key: str = "next_cursor=") -> Optional[str]:
    for line in text.splitlines():
        if line.startswith(header_prefix) and key in line:
            return line.split(key, 1)[1].split()[0]
    return None


def _strip_grep_supplement(text: str) -> str:
    out: List[str] = []
    skipping = False
    for line in text.splitlines():
        if line.startswith("# grep supplement"):
            skipping = True
            continue
        if skipping:
            if line.startswith("# ") and not line.startswith(("# skipped", "# error")):
                skipping = False
                out.append(line)
            continue
        out.append(line)
    return "\n".join(out).rstrip()


def _search_nodes(pattern: str, args: GrepArgs) -> str:
    chunks: List[str] = []
    cursor = None
    for _ in range(MAX_PAGES):
        text = _mcp_call(
            "atlas_search",
            _search_payload(pattern, args, cursor),
            no_messages=args.no_messages,
        )
        chunks.append(_strip_grep_supplement(text))
        cursor = _next_cursor(text, "# search ")
        if not cursor:
            break
    return "\n".join(c for c in chunks if c).rstrip()


def _grep_pages(pattern: str, args: GrepArgs) -> str:
    chunks: List[str] = []
    cursor = None
    total = 0
    for _ in range(MAX_PAGES):
        text = _mcp_call(
            "atlas_grep",
            _grep_payload(pattern, args, cursor),
            no_messages=args.no_messages,
        )
        chunks.append(text.rstrip())
        total += sum(1 for ln in text.splitlines() if ln and not ln.startswith("#"))
        cursor = _next_cursor(text, "# grep ")
        if not cursor:
            break
        if args.max_count is not None and total >= args.max_count:
            break
    return "\n".join(c for c in chunks if c).rstrip()


_HIT_RE = re.compile(r"^(?P<path>[^:]+):(?P<line>\d+)(?::(?P<col>\d+))?:(?P<text>.*)$")
_CTX_RE = re.compile(r"^(?P<path>[^:]+)-(?P<line>\d+)-(?P<text>.*)$")
_COUNT_RE = re.compile(r"^(?P<path>[^:]+):(?P<count>\d+)$")


@dataclass
class Hit:
    path: str
    line: int
    col: Optional[int]
    text: str
    is_context: bool = False


def _trim_text(raw: str) -> str:
    return raw[1:] if raw.startswith(" ") else raw


def _parse_hits(text: str) -> Tuple[List[Hit], List[str], Dict[str, int]]:
    hits: List[Hit] = []
    files: List[str] = []
    counts: Dict[str, int] = {}
    for line in text.splitlines():
        if not line or line.startswith("#"):
            continue
        m = _HIT_RE.match(line)
        if m:
            hits.append(
                Hit(
                    path=m.group("path"),
                    line=int(m.group("line")),
                    col=int(m.group("col")) if m.group("col") else None,
                    text=_trim_text(m.group("text")),
                )
            )
            continue
        m = _CTX_RE.match(line)
        if m:
            hits.append(
                Hit(
                    path=m.group("path"),
                    line=int(m.group("line")),
                    col=None,
                    text=_trim_text(m.group("text")),
                    is_context=True,
                )
            )
            continue
        m = _COUNT_RE.match(line)
        if m:
            counts[m.group("path")] = int(m.group("count"))
            continue
        if ":" not in line:
            files.append(line)
    return hits, files, counts


def _use_color(args: GrepArgs) -> bool:
    if args.color == "never" or args.quiet:
        return False
    if args.color == "always":
        return True
    return sys.stdout.isatty()


def _colorize(text: str, pattern: re.Pattern[str], args: GrepArgs) -> str:
    if not _use_color(args):
        return text
    return pattern.sub(lambda m: f"\033[01;31m{m.group(0)}\033[0m", text)


def _byte_offset(path: str, line_no: int) -> Optional[int]:
    try:
        data = Path(path).read_bytes()
    except OSError:
        return None
    offset = 0
    current = 1
    for piece in data.splitlines(keepends=True):
        if current == line_no:
            return offset
        offset += len(piece)
        current += 1
    return None


def _show_filename(args: GrepArgs, multi_file: bool) -> bool:
    if args.with_filename is not None:
        return args.with_filename
    return multi_file


def _format_content_line(hit: Hit, pattern: re.Pattern[str], args: GrepArgs, multi_file: bool) -> str:
    path = args.label if hit.path in ("-", "") else hit.path
    show_file = _show_filename(args, multi_file)
    texts: List[str]
    if args.only_matching and not hit.is_context:
        found = pattern.findall(hit.text)
        if not found:
            return ""
        texts = [p if isinstance(p, str) else "".join(p) for p in found]
    else:
        texts = [hit.text if hit.is_context else _colorize(hit.text, pattern, args)]

    sep = "-" if hit.is_context else ":"
    lines_out: List[str] = []
    for text in texts:
        if args.only_matching and not hit.is_context:
            text = _colorize(text, pattern, args)
        chunks: List[str] = []
        if show_file:
            chunks.append(path)
        if args.line_number:
            chunks.append(str(hit.line))
        if args.byte_offset and not hit.is_context:
            off = _byte_offset(path, hit.line)
            if off is not None:
                chunks.append(str(off))
        if args.null_output and show_file:
            head = f"{path}\0"
            rest_bits = []
            if args.line_number:
                rest_bits.append(str(hit.line))
            if args.byte_offset and not hit.is_context and _byte_offset(path, hit.line) is not None:
                rest_bits.append(str(_byte_offset(path, hit.line)))
            mid = sep.join(rest_bits)
            lines_out.append(f"{head}{mid}{sep}{text}" if mid else f"{head}{text}")
            continue
        if chunks:
            lines_out.append(sep.join(chunks) + sep + text)
        else:
            lines_out.append(text)
    return "\n".join(lines_out)


def _collect_files(args: GrepArgs) -> List[str]:
    files: List[str] = []
    roots = args.paths or ["."]
    for raw in roots:
        p = Path(raw)
        if p.is_dir() or (args.recursive and not p.exists()):
            base = p if p.is_dir() else Path(".")
            for root, dirs, names in os.walk(base):
                dirs[:] = [
                    d
                    for d in dirs
                    if d not in set(args.exclude_dirs) | {".git", ".hg", ".svn", ".atlas", ".idea"}
                ]
                for name in names:
                    files.append(str(Path(root) / name))
        elif p.exists():
            files.append(str(p))
        elif not args.no_messages:
            print(f"atlas-grep: {raw}: No such file or directory", file=sys.stderr)
    return files


def _invert_local(pattern: re.Pattern[str], args: GrepArgs) -> Tuple[str, bool]:
    files = _collect_files(args)
    multi = len(files) > 1
    out: List[str] = []
    matched_any = False
    for path in files:
        try:
            content = Path(path).read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            if not args.no_messages:
                print(f"atlas-grep: {path}: {exc}", file=sys.stderr)
            continue
        sep = "\0" if args.null_data else "\n"
        file_has_match = False
        local: List[str] = []
        for idx, line in enumerate(content.split(sep), 1):
            if pattern.search(line):
                file_has_match = True
                continue
            hit = Hit(path=path, line=idx, col=None, text=line)
            formatted = _format_content_line(hit, pattern, args, multi)
            if formatted:
                local.append(formatted)
            if args.max_count is not None and len(local) >= args.max_count:
                break
        if args.files_with_matches:
            if not file_has_match:
                out.append(path)
                matched_any = True
        elif args.count:
            out.append(f"{path}:{len(local)}" if multi or args.with_filename is not False else str(len(local)))
            matched_any = matched_any or bool(local)
        else:
            out.extend(local)
            matched_any = matched_any or bool(local)
        if args.quiet and matched_any:
            return "", True
    sep = "\0" if args.null_output and args.files_with_matches else "\n"
    return sep.join(out), matched_any


def _same_path(a: str, b: str) -> bool:
    return a == b or a.endswith("/" + b) or b.endswith("/" + a)


def _render(search_text: str, grep_text: str, pattern: str, args: GrepArgs) -> Tuple[str, bool]:
    rx = _compile_pattern(pattern, args)
    if args.invert:
        return _invert_local(rx, args)

    hits, files, counts = _parse_hits(grep_text)
    node_body = "\n".join(ln for ln in search_text.splitlines() if ln and not ln.startswith("#"))
    node_hits, _, _ = _parse_hits(node_body)

    if args.quiet:
        return "", bool(hits or node_hits or files or counts)

    if args.files_without_match:
        matched = set(files) | {h.path for h in hits} | {h.path for h in node_hits} | set(counts)
        all_files = _collect_files(args)
        missing = [f for f in all_files if not any(_same_path(f, m) for m in matched)]
        sep = "\0" if args.null_output else "\n"
        return sep.join(missing), bool(missing)

    if args.files_with_matches:
        paths: List[str] = []
        seen = set()
        for p in list(files) + [h.path for h in hits] + [h.path for h in node_hits] + list(counts):
            if p not in seen:
                seen.add(p)
                paths.append(p)
        sep = "\0" if args.null_output else "\n"
        return sep.join(paths), bool(paths)

    if args.count:
        tallies: Dict[str, int] = dict(counts)
        for h in hits:
            if not h.is_context:
                tallies[h.path] = tallies.get(h.path, 0) + 1
        for h in node_hits:
            tallies[h.path] = tallies.get(h.path, 0) + 1
        if args.max_count is not None:
            tallies = {p: min(c, args.max_count) for p, c in tallies.items()}
        multi = len(tallies) > 1 or bool(args.paths) or args.with_filename is True
        lines = []
        for path, c in tallies.items():
            if not multi and args.with_filename is not True:
                lines.append(str(c))
            else:
                lines.append(f"{path}:{c}")
        return "\n".join(lines), bool(tallies)

    multi = len({h.path for h in hits} | {h.path for h in node_hits}) > 1 or bool(args.paths)
    out: List[str] = []
    for line in search_text.splitlines():
        if line.startswith("#"):
            out.append(line)
            continue
        m = _HIT_RE.match(line)
        if not m:
            continue
        hit = Hit(
            path=m.group("path"),
            line=int(m.group("line")),
            col=int(m.group("col")) if m.group("col") else None,
            text=_trim_text(m.group("text")),
        )
        # Graph node lines: keep atlas `path:line: …` shape unless -h/-o ask otherwise.
        if args.only_matching:
            formatted = _format_content_line(hit, rx, args, multi)
        else:
            show_file = _show_filename(args, multi)
            bits: List[str] = []
            if show_file:
                bits.append(hit.path)
            if args.line_number or show_file:
                # Without -n grep still prints path:line when filename shown via atlas nodes.
                bits.append(str(hit.line))
            prefix = ":".join(bits) + ":" if bits else ""
            formatted = prefix + _colorize(hit.text, rx, args)
        if formatted:
            out.append(formatted)

    emitted = 0
    for hit in hits:
        if args.max_count is not None and not hit.is_context and emitted >= args.max_count:
            break
        formatted = _format_content_line(hit, rx, args, multi)
        if not formatted:
            continue
        # If -n not set and single file without filename, strip path but keep text only?
        if not args.line_number and not _show_filename(args, multi) and not hit.is_context:
            # classic grep: only the line text
            text = hit.text if hit.is_context else _colorize(hit.text, rx, args)
            if args.only_matching:
                out.append(formatted)
            else:
                out.append(text if not args.byte_offset else formatted)
        else:
            out.append(formatted)
        if not hit.is_context:
            emitted += 1

    return "\n".join(out).rstrip(), bool(hits or node_hits)


def _usage() -> str:
    return """usage: atlas-grep.py [OPTION]... PATTERN [FILE]...
Grep-compatible frontend for Code Atlas.

  atlas_search withGrep=true  → graph nodes
  atlas_grep                  → text hits (mapped engine flags)

Matching:  -e -f -i -w -x -E -F -G -m --include --exclude --exclude-dir PATH
Output:    -n -H -h -c -l -L -o -b -v -q -A -B -C --color --label --null -z
Atlas:     --area --include-tests --include-vendor --limit
Accepted:  -r -R -a -I -U -s -O -p -S -Z -J -M -X -u -d -D --mmap --line-buffered
"""


def main(argv: Optional[Sequence[str]] = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    _load_dotenv(Path.cwd())
    args = parse_argv(argv)

    if args.help:
        print(_usage())
        return EXIT_MATCH
    if args.version:
        print("atlas-grep.py (Code Atlas grep frontend)")
        return EXIT_MATCH
    if not args.patterns:
        print(_usage(), file=sys.stderr)
        return EXIT_ERROR

    any_hits = False
    outputs: List[str] = []
    for pattern in args.patterns:
        search_text = _search_nodes(pattern, args)
        grep_text = _grep_pages(pattern, args)
        rendered, hits = _render(search_text, grep_text, pattern, args)
        any_hits = any_hits or hits
        if rendered:
            outputs.append(rendered)
        if args.quiet and any_hits:
            break

    if not args.quiet and outputs:
        body = "\n\n".join(outputs)
        if args.null_data:
            sys.stdout.buffer.write(body.encode("utf-8").replace(b"\n", b"\0"))
            sys.stdout.buffer.write(b"\0")
        else:
            sys.stdout.write(body)
            sys.stdout.write("\n")

    return EXIT_MATCH if any_hits else EXIT_NO_MATCH


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except BrokenPipeError:
        try:
            sys.stdout.close()
        except Exception:
            pass
        raise SystemExit(EXIT_MATCH)
