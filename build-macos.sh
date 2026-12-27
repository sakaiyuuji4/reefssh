#!/usr/bin/env bash
# Run on macOS with Xcode Command Line Tools and both Apple Rust targets.
set -euo pipefail
cd "$(dirname "$0")"

if [[ "$(uname -s)" != Darwin ]]; then
  echo "The macOS SDK and Apple packaging tools are required." >&2
  exit 1
fi

export MACOSX_DEPLOYMENT_TARGET=13.0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/.build/target}"
mkdir -p .build dist
stage="$(mktemp -d "$PWD/.build/macos.XXXXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
app="$stage/ReefSSH.app"
binary="$app/Contents/MacOS/ReefSSH"
resources="$app/Contents/Resources"
archive=ReefSSH-macOS-universal.zip
mkdir -p "$app/Contents/MacOS" "$resources"

cargo build --release --locked --bin ReefSSH \
  --target aarch64-apple-darwin --target x86_64-apple-darwin
xcrun lipo -create \
  "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/ReefSSH" \
  "$CARGO_TARGET_DIR/x86_64-apple-darwin/release/ReefSSH" \
  -output "$binary"
chmod 755 "$binary"
cp LICENSE THIRD-PARTY-NOTICES.txt "$resources/"

# Convert the same application icon used by the Windows executable.
icons="$stage/ReefSSH.iconset"
mkdir "$icons"
sips -s format png ui/app.ico --out "$stage/icon.png" >/dev/null
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$stage/icon.png" --out "$icons/icon_${size}x${size}.png" >/dev/null
  sips -z "$((2*size))" "$((2*size))" "$stage/icon.png" --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$resources/ReefSSH.icns"

# Keep the bundle version synchronized with the crate, including on local builds.
cargo metadata --no-deps --locked --format-version 1 > "$stage/metadata.json"
python3 - "$stage/metadata.json" "$app/Contents/Info.plist" <<'PY'
import json, os, plistlib, sys

with open(sys.argv[1], encoding="utf-8") as manifest:
    packages = json.load(manifest)["packages"]
version = next(p["version"] for p in packages if p["name"] == "reefssh")
version = version.split("+")[0].split("-")[0]
with open(sys.argv[2], "wb") as out:
    plistlib.dump({
        "CFBundleDevelopmentRegion": "zh_CN",
        "CFBundleDisplayName": "ReefSSH",
        "CFBundleExecutable": "ReefSSH",
        "CFBundleIconFile": "ReefSSH.icns",
        "CFBundleIdentifier": "io.github.sakaiyuuji4.reefssh",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": "ReefSSH",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSApplicationCategoryType": "public.app-category.developer-tools",
        "LSMinimumSystemVersion": os.environ["MACOSX_DEPLOYMENT_TARGET"],
        "NSHighResolutionCapable": True,
        "NSPrincipalClass": "NSApplication",
    }, out)
PY
plutil -lint "$app/Contents/Info.plist"

# Ad-hoc signing needs no Apple credentials. Developer ID / notarization is separate.
codesign --force --sign - --timestamp=none "$app"
ditto -c -k --sequesterRsrc --keepParent "$app" "$stage/$archive"

# Verify the extracted archive so bad modes or missing resources fail the job.
ditto -x -k "$stage/$archive" "$stage/check"
check="$stage/check/ReefSSH.app"
test -x "$check/Contents/MacOS/ReefSSH"
xcrun lipo "$check/Contents/MacOS/ReefSSH" -verify_arch arm64 x86_64
codesign --verify --strict --all-architectures --verbose=2 "$check"
mv "$stage/$archive" "dist/$archive"
echo "Built $PWD/dist/$archive"
