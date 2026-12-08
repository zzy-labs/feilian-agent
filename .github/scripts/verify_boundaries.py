#!/usr/bin/env python3

"""Enforce the crate dependency direction documented in AGENTS.md.

Every workspace crate is assigned a layer. A crate may only depend on crates in
the same layer or below it. Catching a reversed edge here costs a few seconds;
catching it after the fact usually means a refactor or an `#[allow]` that hides
the real problem.
"""

import json
import subprocess
import sys

# Lower layers must never depend on higher ones.
LAYERS = {
    # Foundations: no internal dependencies at all.
    "feilian-protocol": 0,
    "feilian-config": 0,
    "feilian-store": 0,
    "feilian-provider": 0,
    # Wire client: depends only on the protocol crate.
    "feilian-client": 0,
    # Deterministic approval rules: no internal dependencies.
    "feilian-approval": 0,
    # Prompt templates: files plus substitution, no internal dependencies.
    "feilian-prompts": 0,
    # Skill discovery: reads the filesystem and indexes into the store.
    "feilian-skills": 1,
    "feilian-exec": 0,
    # Egress policy and the local proxy: token, serde and the policy types only.
    "feilian-network": 0,
    # User-space TCP stack for the Linux relay: syscalls, smoltcp and the SOCKS5
    # client; no dependency on the crates that decide policy for it.
    "feilian-netstack": 0,
    # Capability layer built on the foundations.
    "feilian-skills": 1,
    "feilian-memory": 1,
    "feilian-tools": 1,
    # Orchestration.
    "feilian-core": 2,
    # Daemon-side authorities.
    "feilian-gateway": 3,
    "feilian-im": 3,
    # Front ends.
    "feilian-web": 4,
    "feilian-tui": 4,
    "feilian-cli": 4,
}


def load_packages() -> dict:
    output = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        text=True,
    )
    return {pkg["name"]: pkg for pkg in json.loads(output)["packages"]}


def main() -> int:
    packages = load_packages()
    problems: list[str] = []

    for name, package in sorted(packages.items()):
        layer = LAYERS.get(name)
        if layer is None:
            problems.append(f"{name}: not registered in LAYERS (add it to {__file__})")
            continue

        for dependency in package["dependencies"]:
            dependency_name = dependency["name"]
            if dependency_name not in packages:
                continue  # external crate
            dependency_layer = LAYERS.get(dependency_name)
            if dependency_layer is None:
                problems.append(
                    f"{name} depends on {dependency_name}, which is not registered in LAYERS"
                )
                continue
            if dependency_layer > layer:
                problems.append(
                    f"{name} (layer {layer}) depends on {dependency_name} "
                    f"(layer {dependency_layer}); dependencies must point down"
                )

    if problems:
        print("Crate dependency direction is invalid:")
        for problem in problems:
            print(f"  - {problem}")
        return 1

    print(f"Dependency direction OK across {len(packages)} crates.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
