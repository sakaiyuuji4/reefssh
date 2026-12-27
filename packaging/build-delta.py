"""Build an optional update in a read-only Actions job, never in the publisher."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def version(tag):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        raise ValueError("Expected a stable release tag")
    return tuple(int(s) for s in tag[1:].split("."))


def extract(old, base):
    if sys.platform == "win32":
        subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-File",
                        "packaging/windows/extract-base.ps1", "-Installer", old,
                        "-Output", base], check=True)
    else:
        mount = base.parent / "image"
        mount.mkdir()
        subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint",
                        mount, old], check=True)
        try:
            binary = mount / "安装 ReefSSH.app/Contents/Helpers/ReefSSH.app/Contents/MacOS/ReefSSH"
            if binary.is_symlink() or not binary.resolve().is_relative_to(mount.resolve()):
                raise ValueError("Unexpected application location")
            shutil.copyfile(binary, base)
        finally:
            subprocess.run(["hdiutil", "detach", mount], check=True)


def build(filename, previous, work):
    if previous["draft"] or previous["prerelease"]:
        return
    mac = sys.platform == "darwin"
    platform = "macOS-universal" if mac else "Windows-x64"
    suffix = platform + (".dmg" if mac else "-Setup.exe")
    new = filename.removeprefix("ReefSSH-").removesuffix("-" + suffix)
    old = previous["tag_name"]
    if version(old) >= version(new):
        return
    old_name = f"ReefSSH-{old}-{suffix}"
    assets = [a for a in previous["assets"] if a["name"] == old_name]
    if not assets:
        print("No compatible baseline. Publishing the full installer only.")
        return
    asset, = assets
    if asset["state"] != "uploaded" or not 0 < asset["size"] <= 256 * 1024 * 1024:
        raise ValueError("Invalid baseline metadata")
    subprocess.run(["gh", "release", "download", old, "--repo", os.environ["GITHUB_REPOSITORY"],
                    "--pattern", old_name, "--dir", work], check=True)
    package = work / old_name
    if (package.stat().st_size != asset["size"] or
            "sha256:" + sha256(package) != asset["digest"]):
        raise ValueError("Baseline digest mismatch")
    base = work / "client"
    extract(package, base)
    full = Path("dist", filename).resolve(strict=True)
    target = Path(".build/patch-target.dmg").resolve(strict=True) if mac else full
    patch = work / f"ReefSSH-{old}-to-{new}-{platform}.delta"
    args = ["--release", "--locked", "--features", "delta-builder", "--bin", "reefssh-delta"]
    if mac:
        host = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
        args.extend(["--target", host])
    subprocess.run(["cargo", "test", *args], check=True)
    # The generator replays every patch and verifies the exact target digest.
    subprocess.run(["cargo", "run", *args, "--", base, target, patch], check=True)
    if patch.stat().st_size >= full.stat().st_size:
        print("The full package is smaller or equal. Skipping delta.")
        return
    digest = sha256(patch)
    shutil.move(patch, full.parent / patch.name)
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        print(f"file={patch.name}\nsha256={digest}", file=out)


if __name__ == "__main__":
    repo = os.environ["GITHUB_REPOSITORY"]
    release = json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/releases/latest"]))
    with tempfile.TemporaryDirectory(dir=".build") as folder:
        build(sys.argv[1], release, Path(folder).resolve())
