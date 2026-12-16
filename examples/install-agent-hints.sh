#!/usr/bin/env bash
# Installs the Code Atlas agent hints into a consumer project (never edits its code):
#   .atlas/hooks/php-search-hint.sh   soft PreToolUse hook
#   .atlas/hooks/atlas-worktree.py    adds the current git worktree to Atlas calls (Claude Code)
#   .atlas/atlas-grep.py              grep CLI → local walk by setup.yaml (fallback: .atlas/grep.local)
#   .atlas/grep.local                 symlink: system grep, or ast-grep for atlas-grep.py --ast/--rule
#   .claude/skills/atlas-navigation/  navigation skill
#   .claude/settings.json             hook registration, only if the file does not exist
#   .cursor/hooks.json                Cursor hook registration, only if the file does not exist
# Usage: examples/install-agent-hints.sh [--search=grep|ast-grep] /path/to/project
#   --search omitted: an existing .atlas/grep.local is kept, otherwise it links the system grep.
#   --search=ast-grep needs ast-grep on PATH (brew install ast-grep | cargo install ast-grep --locked).
set -euo pipefail

usage="usage: $0 [--search=grep|ast-grep] /path/to/project"
search=""
project=""
for arg in "$@"; do
  case "$arg" in
    --search=grep | --search=ast-grep) search="${arg#--search=}" ;;
    --search=*) echo "unknown backend ${arg#--search=}; $usage" >&2; exit 1 ;;
    -*) echo "unknown option $arg; $usage" >&2; exit 1 ;;
    *) project="$arg" ;;
  esac
done
[[ -n "$project" ]] || { echo "$usage" >&2; exit 1; }
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
[[ -d "$project" ]] || { echo "not a directory: $project" >&2; exit 1; }

# atlas-grep.py itself or a wrapper around it: as grep.local it would call itself.
is_atlas_grep() { # <file>
  [[ -n "$(LC_ALL=C sed -n '/atlas-grep/p' "$1" 2>/dev/null)" ]]
}

# Prints the binary for .atlas/grep.local. ast-grep is checked by version: on Linux
# /usr/bin/sg is shadow-utils, not ast-grep.
backend_binary() {
  local candidate
  if [[ "$1" == grep ]]; then
    while IFS= read -r candidate; do
      if ! is_atlas_grep "$candidate"; then
        echo "$candidate"
        return
      fi
    done < <(type -aP grep)
    echo "system grep not found on PATH" >&2
    return 1
  fi
  for candidate in ast-grep sg; do
    candidate="$(command -v "$candidate" || true)"
    if [[ -n "$candidate" ]] && "$candidate" --version 2>/dev/null | grep -q '^ast-grep'; then
      echo "$candidate"
      return
    fi
  done
  echo "ast-grep not found on PATH: brew install ast-grep, or cargo install ast-grep --locked" >&2
  return 1
}

link="$project/.atlas/grep.local"
if [[ -z "$search" && ( -e "$link" || -L "$link" ) ]] && ! is_atlas_grep "$link"; then
  target=""
else
  target="$(backend_binary "${search:-grep}")"
fi

install -d "$project/.atlas/hooks" "$project/.claude/skills" "$project/.cursor"
install -m 0755 "$here/hooks/php-search-hint.sh" "$project/.atlas/hooks/php-search-hint.sh"
install -m 0755 "$here/hooks/atlas-worktree.py" "$project/.atlas/hooks/atlas-worktree.py"
install -m 0755 "$here/atlas-grep.py" "$project/.atlas/atlas-grep.py"
if [[ -n "$target" ]]; then
  ln -sfn "$target" "$link"
  echo "linked $link -> $target"
else
  echo "kept $link -> $(readlink "$link")"
fi
rm -rf "$project/.claude/skills/atlas-navigation"
cp -R "$here/skills/atlas-navigation" "$project/.claude/skills/atlas-navigation"

register() { # <source example> <target file>
  if [[ -e "$2" ]]; then
    echo "kept existing $2 - merge $1 into it by hand"
  else
    cp "$1" "$2"
    echo "created $2"
  fi
}
register "$here/claude-settings.hooks.json" "$project/.claude/settings.json"
register "$here/cursor-hooks.json" "$project/.cursor/hooks.json"
echo "done: hook + skill installed in $project (hint mode, nothing is blocked)"
