#!/usr/bin/env python3

"""Fail when a workspace crate drifts from the shared manifest settings.

A crate that hardcodes its own version, edition, or license silently opts out of
workspace policy: version bumps miss it, and lint rules stop applying. Codex
enforces the same rule with `verify_cargo_workspace_manifests.py`.

Uses tomllib from the standard library, so this needs no third-party packages.
"""

import pathlib
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[2]

# [package] fields that must be inherited with `<field>.workspace = true`.
INHERITED_PACKAGE_FIELDS = ("version", "edition", "license", "rust-version", "repository")


def workspace_members() -> list[pathlib.Path]:
    root_manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
    members = root_manifest["workspace"]["members"]

    manifests = []
    for member in members:
        manifest = ROOT / member / "Cargo.toml"
        if not manifest.is_file():
            raise SystemExit(f"workspace member {member!r} has no Cargo.toml")
        manifests.append(manifest)
    return manifests


def check_manifest(path: pathlib.Path) -> list[str]:
    data = tomllib.loads(path.read_text())
    relative = path.relative_to(ROOT)
    problems = []

    package = data.get("package", {})
    for field in INHERITED_PACKAGE_FIELDS:
        value = package.get(field)
        if not isinstance(value, dict) or value.get("workspace") is not True:
            problems.append(f"{relative}: [package] {field} must be `{field}.workspace = true`")

    lints = data.get("lints", {})
    if lints.get("workspace") is not True:
        problems.append(f"{relative}: missing `[lints] workspace = true`")

    return problems


def main() -> int:
    problems: list[str] = []
    manifests = workspace_members()
    for manifest in manifests:
        problems.extend(check_manifest(manifest))

    if problems:
        print("Crate manifests drift from workspace settings:")
        for problem in problems:
            print(f"  - {problem}")
        return 1

    print(f"All {len(manifests)} crate manifests inherit workspace settings.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
