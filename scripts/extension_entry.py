#!/usr/bin/env python3
"""Build extension.json release metadata from manifest.json and packaged tarballs."""
import hashlib, json, os, sys

tag, repo, *archives = sys.argv[1:]
version = tag.lstrip("v")
manifest = json.load(open("manifest.json", encoding="utf-8"))
packages = {}
for path in sorted(archives):
    name = os.path.basename(path)
    stem = name.removesuffix(".tar.gz")
    prefix = f"{manifest['executable']}-{version}-"
    platform = stem[len(prefix):] if stem.startswith(prefix) else stem.split("-")[-2] + "-" + stem.split("-")[-1]
    data = open(path, "rb").read()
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
