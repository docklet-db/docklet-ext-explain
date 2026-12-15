#!/usr/bin/env python3
"""Build extension.json release metadata from manifest.json and packaged tarballs."""
import hashlib
import json
import os
import re
import sys

try:
    import tomllib
except ModuleNotFoundError:
    tomllib = None


def read_cargo_version(path="Cargo.toml"):
    if tomllib is not None:
        with open(path, "rb") as f:
            return tomllib.load(f)["package"]["version"]
    in_package = False
    with open(path, encoding="utf-8") as f:
        for line in f:
            stripped = line.strip()
            if stripped.startswith("["):
                in_package = stripped == "[package]"
                continue
            if in_package:
                m = re.match(r'^version\s*=\s*"([^"]+)"', stripped)
                if m:
                    return m.group(1)
    sys.exit(f"could not find [package] version in {path}")


if len(sys.argv) < 3:
    sys.exit("usage: extension_entry.py <tag> <owner/repo> <package.tar.gz>...")

tag, repo, *archives = sys.argv[1:]
if not archives:
    sys.exit("at least one package archive is required")

with open("manifest.json", encoding="utf-8") as f:
    manifest = json.load(f)

version = manifest["version"]
if tag != "v" + version:
    sys.exit(f"tag {tag} does not match manifest version {version}")

cargo_version = read_cargo_version()
if cargo_version != version:
    sys.exit(f"Cargo.toml version {cargo_version} does not match manifest version {version}")

packages = {}
prefix = f"{manifest['executable']}-{version}-"
for path in sorted(archives):
    name = os.path.basename(path)
    if not (name.startswith(prefix) and name.endswith(".tar.gz")):
        sys.exit(f"unexpected package name {name}")
    platform = name[len(prefix):-len(".tar.gz")]
    if platform in packages:
        sys.exit(f"duplicate package for platform {platform}")
    with open(path, "rb") as f:
        data = f.read()
    packages[platform] = {
        "url": f"https://github.com/{repo}/releases/download/{tag}/{name}",
        "sha256": hashlib.sha256(data).hexdigest(),
        "size": len(data),
    }

out = {
    "id": manifest["id"],
    "name": manifest["name"],
    "description": manifest.get("description", ""),
    "version": version,
    "apiVersion": manifest["apiVersion"],
    "repository": repo,
    "packages": packages,
}
print(json.dumps(out, ensure_ascii=False, indent=2))
