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
mounted=0
mount="$stage/mounted"
cleanup() {
  if [[ "$mounted" = 1 ]]; then
    hdiutil detach "$mount" || return 1
  fi
  rm -rf -- "$stage"
}
trap cleanup EXIT
image="$stage/image"
installer="$image/安装 ReefSSH.app"
uninstaller="$image/卸载 ReefSSH.app"
app="$installer/Contents/Helpers/ReefSSH.app"
binary="$app/Contents/MacOS/ReefSSH"
resources="$app/Contents/Resources"
archive=ReefSSH-macOS-universal.dmg
mkdir -p "$app/Contents/MacOS" "$resources" "$mount"
for bundle in "$installer" "$uninstaller"; do
  mkdir -p "$bundle/Contents/"{MacOS,Helpers,Resources}
done

cargo build --release --locked --bin ReefSSH \
  --target aarch64-apple-darwin --target x86_64-apple-darwin
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo tree --offline --locked --target "$target" --edges normal --prefix none --format '{p}' > "$stage/dependencies"
  if grep -Eq '^(wry|objc2-web-kit) ' "$stage/dependencies" ||
     ! grep -q '^iced ' "$stage/dependencies" ||
     ! grep -q '^alacritty_terminal ' "$stage/dependencies"; then
    echo "Expected the native Iced and Alacritty client without a browser runtime ($target)." >&2
    exit 1
  fi
done
xcrun lipo -create \
  "$CARGO_TARGET_DIR/aarch64-apple-darwin/release/ReefSSH" \
  "$CARGO_TARGET_DIR/x86_64-apple-darwin/release/ReefSSH" \
  -output "$binary"
chmod 755 "$binary"
cp LICENSE THIRD-PARTY-NOTICES.txt "$resources/"
printf '%s\n' 'io.github.sakaiyuuji4.reefssh/installation-v1' > "$resources/ReefSSH.install"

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
python3 - "$stage/metadata.json" "$app" "$installer" "$uninstaller" <<'PY'
import json, os, plistlib, sys

with open(sys.argv[1], encoding="utf-8") as manifest:
    packages = json.load(manifest)["packages"]
version = next(p["version"] for p in packages if p["name"] == "reefssh")
version = version.split("+")[0].split("-")[0]
for bundle, title, suffix in zip(sys.argv[2:], ("ReefSSH", "安装 ReefSSH", "卸载 ReefSSH"),
                                 ("", ".install", ".uninstall")):
    info = {
        "CFBundleDevelopmentRegion": "zh_CN",
        "CFBundleDisplayName": title,
        "CFBundleExecutable": "ReefWizard" if suffix else "ReefSSH",
        "CFBundleIconFile": "ReefSSH.icns",
        "CFBundleIdentifier": "io.github.sakaiyuuji4.reefssh" + suffix,
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleName": title,
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSApplicationCategoryType": "public.app-category.developer-tools",
        "LSMinimumSystemVersion": os.environ["MACOSX_DEPLOYMENT_TARGET"],
        "NSHighResolutionCapable": True,
        "NSPrincipalClass": "NSApplication",
    }
    with open(os.path.join(bundle, "Contents", "Info.plist"), "wb") as out:
        plistlib.dump(info, out)
PY
plutil -lint "$app/Contents/Info.plist"

# Ad-hoc signing needs no Apple credentials. Developer ID / notarization is separate.
codesign --force --sign - --timestamp=none "$app"
# The helper accepts only this signed payload, never a directory supplied as code.
python3 - "$app" > "$stage/Manifest.h" <<'PY'
import hashlib, json, sys
from pathlib import Path

root = Path(sys.argv[1])
files = {"Contents/Info.plist", "Contents/MacOS/ReefSSH", "Contents/_CodeSignature/CodeResources"}
files.update("Contents/Resources/" + file for file in (
    "LICENSE", "THIRD-PARTY-NOTICES.txt", "ReefSSH.icns", "ReefSSH.install"))
dirs = {"Contents", "Contents/MacOS", "Contents/_CodeSignature", "Contents/Resources"}
items = list(root.rglob("*"))
if any(item.is_symlink() for item in items) or {p.relative_to(root).as_posix() for p in items} != files | dirs:
    raise SystemExit("Unexpected file in ReefSSH.app")
print("static const char *const directories[] = {" + ",".join(map(json.dumps, sorted(dirs))) + "};")
print("static const size_t directoryCount =", len(dirs), ";")
print("static const Asset assets[] = {")
for name in sorted(files):
    data = (root / name).read_bytes()
    digest = ",".join(map(str, hashlib.sha256(data).digest()))
    print("  {%s, %d, {%s}}," % (json.dumps(name), len(data), digest))
print("  {NULL, 0, {0}} };")
PY
flags=(-arch arm64 -arch x86_64 -mmacosx-version-min=13.0 -O2 -Wall)
tool="$stage/ReefInstallTool"
xcrun clang "${flags[@]}" -I"$stage" packaging/macos/InstallTool.c -o "$tool"
codesign --force --sign - --timestamp=none "$tool"
digest="$(shasum -a 256 "$tool" | cut -d' ' -f1)"
xcrun clang "${flags[@]}" -fobjc-arc -framework Cocoa "-DTOOL_SHA256=\"$digest\"" \
  packaging/macos/Wizard.m -o "$stage/ReefWizard"
for bundle in "$installer" "$uninstaller"; do
  cp "$resources/ReefSSH.icns" "$bundle/Contents/Resources/"
  cp "$tool" "$bundle/Contents/Helpers/"
  cp "$stage/ReefWizard" "$bundle/Contents/MacOS/"
  plutil -lint "$bundle/Contents/Info.plist"
  codesign --force --sign - --timestamp=none "$bundle"
done

hdiutil create -quiet -fs HFS+ -format UDZO -volname ReefSSH -srcfolder "$image" "$stage/$archive"
hdiutil verify "$stage/$archive"
if [[ "${REEFSSH_BUILD_DELTA:-}" = true ]]; then
  # Retain matching machine code for delta copies. Only the compressed
  # installer and a patch smaller than it are published.
  hdiutil create -quiet -fs HFS+ -format UDRO -volname ReefSSH -srcfolder "$image" "$stage/patch-target.dmg"
  hdiutil verify "$stage/patch-target.dmg"
  mv "$stage/patch-target.dmg" .build/patch-target.dmg
fi
hdiutil attach -readonly -nobrowse -mountpoint "$mount" "$stage/$archive"
mounted=1
for name in "安装 ReefSSH.app" "卸载 ReefSSH.app"; do
  bundle="$mount/$name"
  codesign --verify --strict --deep --all-architectures --verbose=2 "$bundle"
  xcrun lipo "$bundle/Contents/MacOS/ReefWizard" -verify_arch arm64 x86_64
  xcrun lipo "$bundle/Contents/Helpers/ReefInstallTool" -verify_arch arm64 x86_64
  cmp "$tool" "$bundle/Contents/Helpers/ReefInstallTool"
done
check="$mount/安装 ReefSSH.app/Contents/Helpers/ReefSSH.app"
test -x "$check/Contents/MacOS/ReefSSH"
xcrun lipo "$check/Contents/MacOS/ReefSSH" -verify_arch arm64 x86_64
codesign --verify --strict --all-architectures --verbose=2 "$check"

# Exercise the actual install and removal helper without elevation or user data.
if [[ "$(id -u)" != 0 && "$stage" == "$HOME/"* ]]; then
  app_id=io.github.sakaiyuuji4.reefssh
  test "$(plutil -extract CFBundleIdentifier raw -o - "$check/Contents/Info.plist")" = "$app_id"
  test "$(plutil -extract CFBundleIdentifier raw -o - "$mount/安装 ReefSSH.app/Contents/Info.plist")" = "$app_id.install"
  test "$(plutil -extract CFBundleIdentifier raw -o - "$mount/卸载 ReefSSH.app/Contents/Info.plist")" = "$app_id.uninstall"
  testdir="$stage/测试 ' 用户"
  mkdir "$testdir"
  "$tool" install "$testdir" "$check"
  codesign --verify --strict --all-architectures "$testdir/ReefSSH.app"
  if "$tool" install "$testdir" "$check"; then exit 1; fi
  installed="$testdir/ReefSSH.app"
  identity="$(stat -f '%d:%i' "$installed")"
  "$tool" probe-user "$testdir" "$identity"
  if "$tool" probe-all "$testdir" "$identity"; then exit 1; fi
  if "$tool" upgrade "$testdir" "$check" '0:0'; then exit 1; fi
  mkdir "$testdir/plugins"
  printf 'keep' > "$testdir/plugins/personal.txt"
  ln -s "$testdir" "$stage/linked-parent"
  if "$tool" upgrade "$stage/linked-parent" "$check" "$identity"; then exit 1; fi
  ln -s "$stage" "$testdir/ReefSSH.app/unexpected"
  if "$tool" upgrade "$testdir" "$check" "$identity"; then exit 1; fi
  if "$tool" uninstall "$testdir"; then exit 1; fi
  unlink "$testdir/ReefSSH.app/unexpected"
  marker="$installed/Contents/Resources/ReefSSH.install"
  printf 'unrelated' > "$marker"
  if "$tool" upgrade "$testdir" "$check" "$identity"; then exit 1; fi
  test "$(cat "$marker")" = unrelated
  cp "$check/Contents/Resources/ReefSSH.install" "$marker"

  # Only this separate helper simulates a verification failure after the swap.
  rollback_test="$stage/CheckReefRollback"
  xcrun clang -DREEF_ROLLBACK_TEST -I"$stage" packaging/macos/InstallTool.c -o "$rollback_test"
  if "$rollback_test" upgrade "$testdir" "$check" "$identity" 2>"$stage/rollback.log"; then exit 1; fi
  grep -q '已恢复原版' "$stage/rollback.log"
  "$tool" probe-user "$testdir" "$identity"
  codesign --verify --strict --all-architectures "$installed"
  "$tool" upgrade "$testdir" "$check" "$identity"
  new_identity="$(stat -f '%d:%i' "$installed")"
  test "$new_identity" != "$identity"
  "$tool" probe-user "$testdir" "$new_identity"
  if "$tool" probe-user "$testdir" "$identity"; then exit 1; fi
  codesign --verify --strict --all-architectures "$installed"
  test "$(cat "$testdir/plugins/personal.txt")" = keep
  test -z "$(find "$testdir" -name '.ReefSSH-*' -print)"

  # A read-only directory prevents removal of the old files after commit.
  # The new app must remain usable and the wizard must receive a warning.
  chmod 0555 "$installed/Contents/Resources"
  if "$tool" upgrade "$testdir" "$check" "$new_identity" 2>"$stage/cleanup-warning.log"; then exit 1; fi
  chmod 0755 "$testdir"/.ReefSSH-*/Contents/Resources
  grep -q '应用已更新，未能清理旧版目录 .ReefSSH-' "$stage/cleanup-warning.log"
  committed="$(stat -f '%d:%i' "$installed")"
  test "$committed" != "$new_identity"
  "$tool" probe-user "$testdir" "$committed"
  codesign --verify --strict --all-architectures "$installed"
  "$tool" uninstall "$testdir"
  test ! -e "$testdir/ReefSSH.app"

  # Build a separate test-only entry point; the bundled helper accepts no
  # cleanup path. Use only synthetic files inside the temporary build tree.
  cleanup_test="$stage/CheckReefCleanup"
  xcrun clang -DREEF_CLEAN_TEST -I"$stage" packaging/macos/InstallTool.c -o "$cleanup_test"
  data="$testdir/ReefSSH"
  account="$data/transfers/$(printf '%064d' 1)"
  key="$(printf '%032d' 2)"
  mkdir -p "$account" "$data/WebView"
  touch "$data/connections.lock" "$account/$key.lock"
  printf '{}' > "$data/connections.json"
  printf '{"key":"%s","label":"transfer"}' "$key" > "$account/$key.json"
  printf '{"pending":[]}' > "$account/$key.q0"
  for personal in "$data/WebView/download.log" "$account/personal.txt" "$account/$(printf '%032d' 3).json"; do
    printf 'keep' > "$personal"
    if "$cleanup_test" "$testdir"; then exit 1; fi
    test "$(cat "$personal")" = keep
    test -f "$account/$key.json"
    test -f "$data/connections.json"
    unlink "$personal"
  done
  "$cleanup_test" "$testdir"
  test ! -e "$data"
else
  echo "Installer smoke test requires a non-root build in the user's home directory." >&2
  if [[ "${CI:-}" = true ]]; then exit 1; fi
fi
hdiutil detach "$mount"
mounted=0
mv "$stage/$archive" "dist/$archive"
echo "Built $PWD/dist/$archive"
