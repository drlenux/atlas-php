#!/usr/bin/env python3
"""PreToolUse hook (Claude Code): adds `worktree` to Atlas calls made from a linked git worktree.

Without it an agent that forgets the argument gets answers about the main checkout. The hook only
fills in a missing argument; it neither allows nor denies the call. Register it with
examples/claude-settings.hooks.json. See docs/worktrees.md.
"""
import json
import sys
from pathlib import Path


def in_linked_worktree(folder: Path) -> bool:
    """The nearest `.git` is the pointer file of a linked worktree; submodules are skipped."""
    for directory in [folder, *folder.parents]:
        marker = directory / ".git"
        if marker.is_dir():
            return False
        if marker.is_file():
            target = directory / marker.read_text(encoding="utf-8").partition("gitdir:")[2].strip()
            # The Git folder of a submodule `worktrees/x` ends the same but has no `commondir`.
            if target.parent.name == "worktrees" and (
                not target.is_dir() or (target / "commondir").is_file()
            ):
                return True
    return False


def main() -> None:
    payload = json.load(sys.stdin)
    arguments = payload.get("tool_input") or {}
    folder = payload.get("cwd")
    if not folder or arguments.get("worktree") or not in_linked_worktree(Path(folder)):
        return
    if payload.get("tool_name", "").endswith("atlas_correct"):
        return  # corrections belong to the main checkout
    output = {"hookEventName": "PreToolUse", "updatedInput": {**arguments, "worktree": folder}}
    print(json.dumps({"hookSpecificOutput": output}))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError):
        pass  # a hint must never break the call
