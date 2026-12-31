#!/usr/bin/env bash
# Builds the KnockKnock desktop app (crates/knockknock) and packages it as a
# macOS arm64 DMG.
#
# Run on macOS (arm64): ./scripts/package-macos.sh
#
# Output: dist/KnockKnock-Shredder-macos-arm64.dmg
set -euo pipefail

for arg in "$@"; do
  case "$arg" in
    *driver*)
      echo "refusing: the 'driver' feature must not be enabled for a packaged build" >&2
      exit 1
      ;;
  esac
done

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "${script_dir}/.." && pwd)
cd "$repo_root"

if [ "$(uname -s)" != "Darwin" ]; then
  echo "refusing: this script must run on macOS (Darwin)" >&2
  exit 1
fi
if [ "$(uname -m)" != "arm64" ]; then
  echo "refusing: this script targets macOS arm64" >&2
  exit 1
fi

app_name="KnockKnock Shredder"
bundle_name="${app_name}.app"
dmg_name="KnockKnock-Shredder-macos-arm64.dmg"

dist_dir="${repo_root}/dist"
target_dir="${CARGO_TARGET_DIR:-${repo_root}/target}"
binary="${target_dir}/release/knockknock"
helper="${target_dir}/release/knockknock-helper"
app_dir="${dist_dir}/${bundle_name}"
dmg_path="${dist_dir}/${dmg_name}"

version=$(cargo metadata --no-deps --format-version 1 --manifest-path "${repo_root}/crates/knockknock/Cargo.toml" --locked \
  | python3 -c 'import json,sys; meta=json.load(sys.stdin); print(next(p["version"] for p in meta["packages"] if p["name"] == "knockknock"))')
if [ -z "$version" ]; then
  echo "refusing: could not read version from Cargo metadata" >&2
  exit 1
fi

echo "==> building knockknock ${version} (release, locked, no driver feature)"
cargo build --release --locked -p knockknock -p knockknock-helper

if [ ! -x "$binary" ]; then
  echo "refusing: expected binary not found at ${binary}" >&2
  exit 1
fi

# Guard against an accidentally feature-enabled binary. The driver string
# exists in lib.rs only behind #[cfg(feature = "driver")].
if grep -Fqa -- "--self-check needs --demo" "$binary"; then
  echo "refusing: built binary contains driver-only strings; rebuild without the 'driver' feature" >&2
  exit 1
fi

echo "==> assembling ${bundle_name}"
rm -rf "$app_dir"
mkdir -p "$app_dir/Contents/MacOS" "$app_dir/Contents/Resources"

cp "$binary" "$app_dir/Contents/MacOS/knockknock"
# The administrator helper; the app looks for it beside itself.
cp "$helper" "$app_dir/Contents/MacOS/knockknock-helper"
chmod +x "$app_dir/Contents/MacOS/knockknock" "$app_dir/Contents/MacOS/knockknock-helper"
cp "${repo_root}/crates/knockknock/icons/icon.icns" "$app_dir/Contents/Resources/icon.icns"

sed "s/__VERSION__/${version}/g" \
  "${repo_root}/crates/knockknock/macos/Info.plist.template" \
  > "$app_dir/Contents/Info.plist"

echo "==> signing (ad-hoc, no hardened runtime)"
# What is inside goes first: the signature of the app covers it.
codesign --force --identifier org.knockknockapp.shredder.helper --sign - \
  "$app_dir/Contents/MacOS/knockknock-helper"
codesign --force --sign - "$app_dir"
codesign --verify --deep --strict --verbose=2 "$app_dir"

echo "==> packaging DMG"
mkdir -p "$dist_dir"
rm -f "$dmg_path"

dmg_stage="${dist_dir}/.dmg-stage"
rm -rf "$dmg_stage"
mkdir -p "$dmg_stage"
cp -R "$app_dir" "$dmg_stage/"
ln -s /Applications "$dmg_stage/Applications"

hdiutil create \
  -volname "$app_name" \
  -srcfolder "$dmg_stage" \
  -ov \
  -format UDZO \
  "$dmg_path"
rm -rf "$dmg_stage"

echo "==> verifying DMG"
mount_point=$(mktemp -d "${TMPDIR:-/tmp}/knockknock-dmg.XXXXXX")
attached_dev=$(hdiutil attach -nobrowse -readonly -mountpoint "$mount_point" "$dmg_path" | awk '/\/dev\// { print $1; exit }')
(
  trap 'hdiutil detach "$attached_dev" >/dev/null 2>&1 || hdiutil detach "$mount_point" >/dev/null 2>&1 || true; rmdir "$mount_point" 2>/dev/null || true' EXIT
  codesign --verify --deep --strict --verbose=2 "$mount_point/${bundle_name}"
  test -L "$mount_point/Applications"
  # Without a request the helper only says how it is called.
  usage=$("$mount_point/${bundle_name}/Contents/MacOS/knockknock-helper" 2>&1 || true)
  if [[ "$usage" != "usage: knockknock-helper"* ]]; then
    echo "refusing: the administrator helper does not start: ${usage}" >&2
    exit 1
  fi
)
echo "==> done"
ls -lh "$dmg_path"
shasum -a 256 "$dmg_path"
