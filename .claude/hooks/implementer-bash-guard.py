#!/usr/bin/env python3
"""PreToolUse guard for the implementer agent: Bash may read files and run cargo, git and the
ritual; file contents change only through Edit and Write. Exit 2 blocks the call and hands
stderr to the agent; exit 0 lets it through. See `.claude/agents/implementer.md`, `hooks:`."""
import json
import re
import sys


def verdict(cmd):
    """Why `cmd` is refused, or None."""
    # The one allowed heredoc: a commit message, `git commit -m "$(cat <<'EOF' ... EOF)"`.
    if re.search(r"\bgit\b[^|;&]*\bcommit\b", cmd):
        cmd = re.sub(r"\$\(cat <<-?\s*(['\"]?)(\w+)\1\n.*?\n\s*\2\s*\)", "MSG", cmd, flags=re.S)
    word = r"(?:^|[^\w./-])"
    # Single-quoted text is data (a grep pattern naming `sed -i`), not a command.
    unquoted = re.sub(r"'[^']*'", "", cmd)
    for pattern, why in [
        (word + r"sed\s+(?:[^|;&]*\s)?(?:-[A-Za-z]*i|--in-place)", "sed -i edits files in place"),
        (word + r"perl\s+(?:[^|;&]*\s)?-[A-Za-z]*[ie]", "perl -i / -e edits or scripts"),
        (word + r"(?:python[\d.]*|ruby|node)\s+(?:-\S+\s+)*(?:-[A-Za-z]*[ce]|-)(?:\s|$)",
         "an inline script can write files"),
        (r"(?:^|[|;&(])\s*tee(?:\s|$)", "tee writes to files"),
    ]:
        if re.search(pattern, unquoted):
            return why
    # Redirections and heredocs are judged with quoted text removed, so a `>` or `<<` inside
    # a grep pattern is not shell syntax. Allowed: fd duplication (2>&1) and /dev/null.
    bare = re.sub(r"'[^']*'|\"(?:\\.|[^\"\\])*\"", "", cmd)
    bare = re.sub(r"\d*>&\d+|[&\d]?>>?\s*/dev/null", "", bare)
    if "<<" in bare:
        return "heredocs and here-strings are not needed (a commit message's is the exception)"
    if ">" in bare:
        return "output redirection writes to a file"
    return None


def main():
    call = json.load(sys.stdin)
    if call.get("agent_type", "implementer") != "implementer":
        return 0
    why = verdict(call.get("tool_input", {}).get("command", ""))
    if why is None:
        return 0
    print(f"Blocked: {why}. Change files with Edit or Write; Bash only reads and runs "
          "cargo, git and scripts/ritual.sh. Do not retry another shell form.", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
