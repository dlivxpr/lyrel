"""Enforce the repository's Cargo dependency sources without resolving or fetching crates."""

import sys
import tomllib
from pathlib import Path


CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
DEPENDENCY_TABLES = ("dependencies", "build-dependencies", "dev-dependencies", "build_dependencies", "dev_dependencies")


def read_toml(path):
    with path.open("rb") as file:
        try:
            return tomllib.load(file)
        except tomllib.TOMLDecodeError as error:
            raise ValueError(f"{path}: {error}") from error


def workspace_manifests(root, workspace):
    # Cargo can implicitly enroll a new path dependency as a workspace member.
    # Only paths selected by the root manifest can authorize a local source.
    excluded = {path.resolve() for pattern in workspace.get("exclude", []) for path in root.glob(pattern)}
    manifests = set()
    for pattern in workspace.get("members", []):
        for path in root.glob(f"{pattern}/Cargo.toml"):
            manifest = path.resolve()
            if not manifest.is_relative_to(root):
                raise ValueError(f"Workspace manifest {path} points outside the repository")
            if manifest.parent not in excluded:
                manifests.add(manifest)
    return manifests


def dependency_tables(manifest):
    yield "workspace.dependencies", manifest.get("workspace", {}).get("dependencies", {})
    for key in DEPENDENCY_TABLES:
        yield key, manifest.get(key, {})
        for target, table in manifest.get("target", {}).items():
            yield f"target.{target}.{key}", table.get(key, {})


def cargo_configs(root):
    pending = [path for path in (root / ".cargo/config.toml", root / ".cargo/config") if path.exists()]
    seen = set()
    while pending:
        path = pending.pop().resolve()
        if path in seen:
            continue
        if not path.is_relative_to(root):
            raise ValueError(f"Cargo config {path} points outside the repository")
        seen.add(path)
        config = read_toml(path)
        yield path, config
        for include in config.get("include", []):
            if isinstance(include, str):
                pending.append(path.parent / include)
            else:
                included = path.parent / include["path"]
                if included.exists() or not include.get("optional", False):
                    pending.append(included)


def source_violations(root):
    root = root.resolve()
    manifest_path = root / "Cargo.toml"
    manifest = read_toml(manifest_path)
    members = workspace_manifests(root, manifest["workspace"])
    if "package" in manifest:
        members.add(manifest_path)
    member_names = set()
    for path in sorted(members | {manifest_path}):
        data = manifest if path == manifest_path else read_toml(path)
        if path in members:
            member_names.add(data["package"]["name"])
        for override in ("patch", "replace"):
            if override in data:
                yield f"{path.relative_to(root)}: [{override}] overrides are not allowed"
        for section, dependencies in dependency_tables(data):
            for name, dependency in dependencies.items():
                if not isinstance(dependency, dict):
                    continue
                label = f"{path.relative_to(root)} [{section}] {name}"
                if "git" in dependency:
                    yield f"{label}: Git dependency is not allowed"
                if dependency.get("registry", "crates-io") != "crates-io":
                    yield f"{label}: dependency must use crates.io"
                if "path" in dependency:
                    target = (path.parent / dependency["path"] / "Cargo.toml").resolve()
                    if target not in members:
                        yield f"{label}: path dependency must point to a workspace member"

    for path, config in cargo_configs(root):
        for override in ("patch", "paths", "source"):
            if override in config:
                yield f"{path.relative_to(root)}: Cargo source override '{override}' is not allowed"
        if "index" in config.get("registries", {}).get("crates-io", {}):
            yield f"{path.relative_to(root)}: crates.io index overrides are not allowed"

    lock = read_toml(root / "Cargo.lock")
    if "patch" in lock:
        yield "Cargo.lock: patch entries are not allowed"
    for package in lock["package"]:
        if "source" not in package and package["name"] in member_names:
            continue
        if package.get("source") != CRATES_IO:
            yield f"Cargo.lock: {package['name']} {package['version']} must be a workspace member or come from crates.io"


def main():
    try:
        violations = list(source_violations(Path(__file__).resolve().parents[2]))
    except (OSError, ValueError, KeyError, TypeError) as error:
        sys.exit(f"Cannot check Cargo dependency sources: {error}")
    if violations:
        sys.exit("\n".join(violations))
    print("Cargo dependency sources pass")


if __name__ == "__main__":
    main()
