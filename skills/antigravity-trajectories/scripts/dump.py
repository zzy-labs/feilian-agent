#!/usr/bin/env python3
"""Dump an Antigravity conversation database as readable steps.

The `steps.step_payload` column is an unlabelled protobuf message, so the fields
have no names. This walks the wire format and yields the length-delimited strings,
which is enough to recover prompts, tool calls and edits.

Read-only on purpose: the Antigravity app may be running against the same file.
"""

from __future__ import annotations

import argparse
import json
import sqlite3
import sys
from pathlib import Path


def _varint(blob: bytes, offset: int) -> tuple[int, int]:
    shift = 0
    value = 0
    while offset < len(blob):
        byte = blob[offset]
        offset += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if not byte & 0x80:
            break
    return value, offset


def _strings(blob: bytes, depth: int = 0) -> list[str]:
    """Length-delimited protobuf fields that decode as text, recursively."""
    if depth > 6:
        return []
    out: list[str] = []
    offset = 0
    while offset < len(blob):
        key = blob[offset]
        offset += 1
        wire = key & 0x07
        if wire == 2:
            length, offset = _varint(blob, offset)
            chunk = blob[offset : offset + length]
            offset += length
            try:
                text = chunk.decode("utf-8")
            except UnicodeDecodeError:
                out.extend(_strings(chunk, depth + 1))
                continue
            if text.isprintable() and len(text) > 1:
                out.append(text)
        elif wire == 0:
            _, offset = _varint(blob, offset)
        elif wire == 1:
            offset += 8
        elif wire == 5:
            offset += 4
        else:
            break
    return out


def steps(path: Path):
    uri = f"file:{path}?mode=ro"
    connection = sqlite3.connect(uri, uri=True)
    try:
        rows = connection.execute(
            "select idx, step_type, status, step_payload from steps order by idx"
        )
        for idx, step_type, status, payload in rows:
            yield {
                "idx": idx,
                "step_type": step_type,
                "status": status,
                "text": _strings(payload or b""),
            }
    finally:
        connection.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("database", type=Path)
    parser.add_argument("--tail", type=int, default=0, help="only the last N steps")
    parser.add_argument("--grep", default="", help="only steps containing this substring")
    parser.add_argument("--json", action="store_true", help="emit JSON instead of text")
    args = parser.parse_args()

    if not args.database.is_file():
        print(f"no such database: {args.database}", file=sys.stderr)
        return 1

    collected = list(steps(args.database))
    if args.grep:
        needle = args.grep.lower()
        collected = [
            step for step in collected if any(needle in text.lower() for text in step["text"])
        ]
    if args.tail:
        collected = collected[-args.tail :]

    if args.json:
        json.dump(collected, sys.stdout, indent=2, ensure_ascii=False)
        print()
        return 0

    for step in collected:
        print(f"--- step {step['idx']} (type {step['step_type']}, status {step['status']}) ---")
        for text in step["text"]:
            if len(text) > 1:
                print(f"  {text[:400]}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
