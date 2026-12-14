#!/usr/bin/env python3
"""Retain the latest three published stable desktop versions (both platforms).
Only delete GitHub Release records; never delete Git tags.
"""
import json
import os
import re
import subprocess
import sys
from collections import defaultdict

KEEP = 3
TAG = re.compile(r"^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-(macos-arm64|windows-x64)$")
PLATFORMS = {"macos-arm64", "windows-x64"}

def plan(inventory, current):
    versions = defaultdict(dict)
    for item in inventory:
        match = TAG.fullmatch(item.get("tag_name", ""))
        if not match or item.get("draft") or item.get("prerelease"):
            continue
        version = tuple(map(int, match.groups()[:3]))
        platform = match[4]
        if platform in versions[version]:
            raise ValueError("duplicate release platform")
        versions[version][platform] = item
    if current not in versions or set(versions[current]) != PLATFORMS:
        raise ValueError("current version has not been published on both platforms")
    if any(v > current for v in versions):
        raise ValueError("newer release exists; refuse stale cleanup")
    newest = sorted(versions, reverse=True)[:KEEP]
    return newest, [item["tag_name"] for version in sorted(versions) if version not in newest
                    for item in versions[version].values()]

def verify_current(inventory, version, mac_source):
    for platform, installer in (
        ("macos-arm64", f"lingmiao_{version}_aarch64_{mac_source[:12]}.dmg"),
        ("windows-x64", f"lingmiao_{version}_x64-setup.exe"),
    ):
        tag = f"v{version}-{platform}"
        rows = [r for r in inventory if r.get("tag_name") == tag]
        if len(rows) != 1 or rows[0].get("draft") or rows[0].get("prerelease"):
            raise ValueError(f"unpublished release: {tag}")
        assets = rows[0].get("assets", [])
        expected = sorted([installer, "SHA256SUMS.txt", "INSTALL-zh-CN.txt", "build-info.txt"])
        if sorted(a["name"] for a in assets) != expected or not all(a["size"] > 0 and a["state"] == "uploaded" for a in assets):
            raise ValueError(f"invalid release assets: {tag}")

def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)

def inventory(repo):
    return json.loads(gh("api", "--paginate", "--slurp", f"repos/{repo}/releases?per_page=100"))

def flatten(pages):
    return [row for page in pages for row in page]

def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    version = os.environ["VERSION"]
    if "-" in version:
        print("Preview release: stable retention unchanged.")
        return
    if not TAG.fullmatch(f"v{version}-macos-arm64"):
        raise ValueError("invalid stable version")
    current = tuple(map(int, version.split(".")))
    rows = flatten(inventory(repo))
    verify_current(rows, version, os.environ["MAC_SOURCE"])
    kept, obsolete = plan(rows, current)
    print("Keep versions:", ", ".join(".".join(map(str, v)) for v in kept), flush=True)
    for tag in obsolete:
        if not TAG.fullmatch(tag):
            raise ValueError("unexpected deletion target")
        print("Delete old Release (retain tag):", tag, flush=True)
        subprocess.run(["gh", "release", "delete", tag, "--repo", repo, "--yes"], check=True)
    rows = flatten(inventory(repo))
    verify_current(rows, version, os.environ["MAC_SOURCE"])
    _, remaining = plan(rows, current)
    if remaining:
        raise RuntimeError("Release retention verification failed")
    print("Verified stable Release retention: at most three versions.")

if __name__ == "__main__":
    main()
