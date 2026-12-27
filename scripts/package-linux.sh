#!/usr/bin/env bash
# Builds the KnockKnock desktop app (crates/knockknock) and packages it as a
# Linux x86_64 AppImage. No Tauri, no Node.
#
# Run from anywhere: ./scripts/package-linux.sh
#
# Output: dist/KnockKnock-Shredder-linux-x64.AppImage
set -euo pipefail

APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage"
# Source: GitHub Releases API asset digest for appimagetool 1.9.1 (x86_64),
# https://api.github.com/repos/AppImage/appimagetool/releases/tags/1.9.1
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"

RUNTIME_VERSION="20251108"
RUNTIME_URL="https://github.com/AppImage/type2-runtime/releases/download/${RUNTIME_VERSION}/runtime-x86_64"
# Source: GitHub Releases API asset digest for type2-runtime 20251108 (x86_64),
# https://api.github.com/repos/AppImage/type2-runtime/releases/tags/20251108
RUNTIME_SHA256="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"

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

if [ ! -f "crates/knockknock/Cargo.toml" ]; then
  echo "refusing: crates/knockknock/Cargo.toml not found (run from the KnockKnock repo)" >&2
  exit 1
fi

dist_dir="${repo_root}/dist"
cache_dir="${dist_dir}/.cache"
appdir="${dist_dir}/AppDir"
output="${dist_dir}/KnockKnock-Shredder-linux-x64.AppImage"

mkdir -p "$cache_dir"

fetch_verified() {
  local url=$1 expected=$2 dest=$3 name=$4
  if [ -f "$dest" ]; then
    echo "${name}: cached"
  else
    echo "${name}: downloading ${url}"
    curl -fsSL --retry 3 -o "${dest}.tmp" "$url"
    mv "${dest}.tmp" "$dest"
  fi
  printf '%s  %s\n' "$expected" "$dest" | sha256sum -c -
  chmod +x "$dest"
}

appimagetool="${cache_dir}/appimagetool-${APPIMAGETOOL_VERSION}-x86_64.AppImage"
runtime="${cache_dir}/runtime-${RUNTIME_VERSION}-x86_64"

fetch_verified "$APPIMAGETOOL_URL" "$APPIMAGETOOL_SHA256" "$appimagetool" "appimagetool ${APPIMAGETOOL_VERSION}"
fetch_verified "$RUNTIME_URL" "$RUNTIME_SHA256" "$runtime" "type2-runtime ${RUNTIME_VERSION}"

echo "==> building knockknock (release, locked, no driver feature)"
cargo build --release --locked -p knockknock

binary="${repo_root}/target/release/knockknock"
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

echo "==> ldd (runtime libraries)"
ldd "$binary" || true

echo "==> assembling AppDir"
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" "$appdir/usr/share/icons/hicolor/256x256/apps"

cp "$binary" "$appdir/usr/bin/knockknock"
cp "${repo_root}/crates/knockknock/icons/icon-256.png" "$appdir/knockknock.png"
cp "${repo_root}/crates/knockknock/icons/icon-256.png" "$appdir/usr/share/icons/hicolor/256x256/apps/knockknock.png"
cp "${repo_root}/crates/knockknock/linux/knockknock.desktop" "$appdir/knockknock.desktop"
cp "${repo_root}/crates/knockknock/linux/knockknock.desktop" "$appdir/usr/share/applications/knockknock.desktop"

cat > "$appdir/AppRun" << 'APPRUN'
#!/bin/sh
# APPIMAGE is set by the AppImage runtime and is used by KnockKnock to locate
# the portable KnockKnock-data folder next to the .AppImage file. Keep it and
# the caller's working directory intact.
self=$(readlink -f "$0")
here=${self%/*}
exec "${here}/usr/bin/knockknock" "$@"
APPRUN
chmod +x "$appdir/AppRun" "$appdir/usr/bin/knockknock"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$appdir/knockknock.desktop"
  echo "desktop-file-validate: ok"
else
  echo "desktop-file-validate: not available, skipped"
fi

echo "==> packaging AppImage"
rm -f "$output"
# appimagetool reads SOURCE_DATE_EPOCH for reproducible metadata when set.
# --appimage-extract-and-run avoids a FUSE dependency (common in containers/WSL).
if "$appimagetool" --appimage-help >/dev/null 2>&1; then
  ARCH=x86_64 "$appimagetool" --runtime-file "$runtime" "$appdir" "$output"
else
  ARCH=x86_64 "$appimagetool" --appimage-extract-and-run --runtime-file "$runtime" "$appdir" "$output"
fi

echo "==> done"
ls -lh "$output"
sha256sum "$output"
