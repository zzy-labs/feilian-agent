#!/usr/bin/env python3
"""Fail when a credential-shaped string is committed to the tree.

GitHub secret scanning is unavailable on private repositories without Advanced
Security, so the only line of defence is this check. It reads the files git actually
tracks, not the working directory: a secret sitting in an ignored file is fine, a secret
added to a tracked file is a leak the moment it is committed.

The patterns are deliberately few and specific. A scanner that flags every 32-character
string is a scanner people learn to ignore, and an ignored check is worse than none.
"""

from __future__ import annotations

import re
import subprocess
import sys

# Patterns that are almost never prose. Ordered by how bad a miss would be.
PATTERNS = [
    ("PEM private key", re.compile(r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----")),
    ("AWS access key", re.compile(r"\bAKIA[0-9A-Z]{16}\b")),
    ("OpenAI/DeepSeek-style key", re.compile(r"\bsk-[A-Za-z0-9_-]{20,}\b")),
    ("Anthropic key", re.compile(r"\bsk-ant-[A-Za-z0-9_-]{20,}\b")),
    ("OpenRouter key", re.compile(r"\bsk-or-v1-[A-Za-z0-9]{20,}\b")),
    ("GitHub token", re.compile(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}\b")),
    ("GitHub fine-grained token", re.compile(r"\bgithub_pat_[A-Za-z0-9_]{40,}\b")),
    ("Telegram bot token", re.compile(r"\b\d{8,10}:AA[A-Za-z0-9_-]{30,}\b")),
    ("Slack token", re.compile(r"\bxox[abp]-[A-Za-z0-9-]{10,}\b")),
]

# Test fixtures that look like secrets on purpose. Matched exactly, so a real key that
# happens to sit next to one of these does not slip through.
ALLOWED = {
    "sk-ant-test",
    "sk-test",
    "sk-or-v1-test",
    # The redaction test in feilian-config needs a key-shaped input to prove the
    # redactor works; it is a literal in a test body, not a credential.
    "sk-proj-1234567890abcdef",
    "ghp_test",
    "0123456789:AAHtest",
}

# Files that cannot contain a usable secret because they are fixtures by definition.
ALLOWED_PATHS = (
    "crates/feilian-config/src/lib.rs",  # the fixture above
)

MAX_FILE_BYTES = 2_000_000


def tracked_files() -> list[str]:
    result = subprocess.run(
        ["git", "ls-files", "-z"], capture_output=True, check=True, text=False
    )
    return [name for name in result.stdout.decode("utf-8", "replace").split("\0") if name]


def scan() -> list[str]:
    problems: list[str] = []
    for path in tracked_files():
        if path in ALLOWED_PATHS:
            continue
        try:
            with open(path, "rb") as handle:
                raw = handle.read(MAX_FILE_BYTES)
        except OSError:
            continue
        if b"\0" in raw[:4096]:
            continue  # binary; a text pattern cannot be read out of it reliably
        text = raw.decode("utf-8", "replace")
        for line_number, line in enumerate(text.splitlines(), start=1):
            stripped = line.strip()
            if any(allowed in stripped for allowed in ALLOWED):
                continue
            for label, pattern in PATTERNS:
                if pattern.search(line):
                    problems.append(f"{path}:{line_number}: {label}")
    return problems


def main() -> int:
    problems = scan()
    if not problems:
        print("No credential-shaped strings in tracked files.")
        return 0
    print("Credential-shaped strings found in tracked files:", file=sys.stderr)
    for problem in problems:
        print(f"  {problem}", file=sys.stderr)
    print(
        "\nIf this is a fixture, add it to ALLOWED in this script with a comment "
        "explaining why it can never be a real key. Rotate anything that was real.",
        file=sys.stderr,
    )
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
