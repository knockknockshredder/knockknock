#!/usr/bin/env bash
# Builds the KnockKnock desktop app (crates/knockknock) and packages it as a
# Linux x86_64 AppImage.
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
# $ORIGIN is resolved by the dynamic linker at runtime (not by the shell).
# DT_RPATH (not RUNPATH) is used so the bundled lib dir also applies to
# transitive dependencies between bundled libraries.
# shellcheck disable=SC2016
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,\$ORIGIN/../lib" \
  cargo build --release --locked -p knockknock

target_dir="${CARGO_TARGET_DIR:-${repo_root}/target}"
binary="${target_dir}/release/knockknock"
if [ ! -x "$binary" ]; then
  echo "refusing: expected binary not found at ${binary}" >&2
  exit 1
fi

echo "==> building the administrator helper"
# Apart from the app: a program that runs as root gets no library search path
# of its own and needs nothing but the C library.
cargo build --release --locked -p knockknock-helper
helper="${target_dir}/release/knockknock-helper"

check_helper() {
  local program=$1 dynamic="" libraries="" usage=""
  dynamic=$(readelf -d "$program")
  if grep -Eq 'RPATH|RUNPATH' <<< "$dynamic"; then
    echo "refusing: the administrator helper has a library search path" >&2
    exit 1
  fi
  libraries=$(sed -n 's/.*(NEEDED).*\[\(.*\)\].*/\1/p' <<< "$dynamic")
  if grep -Evq '^(libc|libm|libdl|libpthread|libgcc_s|ld-linux-x86-64)\.so\.[0-9]+$' <<< "$libraries"; then
    printf 'refusing: unexpected libraries of the administrator helper:\n%s\n' "$libraries" >&2
    exit 1
  fi
  # Without a request it only says how it is called.
  usage=$("$program" 2>&1 || true)
  if [[ "$usage" != "usage: knockknock-helper"* ]]; then
    echo "refusing: the administrator helper does not start: ${usage}" >&2
    exit 1
  fi
  echo "administrator helper: ok"
}
check_helper "$helper"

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
mkdir -p \
  "$appdir/usr/bin" \
  "$appdir/usr/lib" \
  "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons/hicolor/256x256/apps" \
  "$appdir/usr/share/licenses"

cp "$binary" "$appdir/usr/bin/knockknock"
# The app looks for it beside itself.
cp "$helper" "$appdir/usr/bin/knockknock-helper"
cp "${repo_root}/crates/knockknock/icons/icon-256.png" "$appdir/knockknock.png"
cp "${repo_root}/crates/knockknock/icons/icon-256.png" "$appdir/usr/share/icons/hicolor/256x256/apps/knockknock.png"
cp "${repo_root}/crates/knockknock/linux/org.knockknockapp.shredder.desktop" "$appdir/org.knockknockapp.shredder.desktop"
cp "${repo_root}/crates/knockknock/linux/org.knockknockapp.shredder.desktop" "$appdir/usr/share/applications/org.knockknockapp.shredder.desktop"

bundle_lib() {
  local soname=$1
  local path=""
  path=$(ldd "$binary" | awk -v lib="$soname" '$1 == lib { print $3; exit }')
  if [ -z "$path" ] || [ ! -f "$path" ]; then
    echo "refusing: required library ${soname} not found in ldd output" >&2
    exit 1
  fi
  cp -L "$path" "$appdir/usr/lib/$soname"
  echo "bundled: $soname <- $path"

  # Licence text from the owning system package (Debian/Ubuntu layout).
  local pkg="" copyright="" real_path=""
  real_path=$(readlink -f "$path")
  if command -v dpkg-query >/dev/null 2>&1; then
    pkg=$(dpkg-query -S "$path" 2>/dev/null | head -n1 | cut -d: -f1 || true)
    if [ -z "$pkg" ]; then
      pkg=$(dpkg-query -S "$real_path" 2>/dev/null | head -n1 | cut -d: -f1 || true)
    fi
  fi
  if [ -n "$pkg" ] && [ -f "/usr/share/doc/${pkg}/copyright" ]; then
    copyright="/usr/share/doc/${pkg}/copyright"
  fi
  # Fallback: common package-name patterns, then extracted .deb layouts.
  if [ -z "$copyright" ]; then
    local base="" candidate=""
    base=${soname%%.so.*}
    for candidate in "$base" "${base}0" "${base}1" "${base}-0"; do
      if [ -f "/usr/share/doc/${candidate}/copyright" ]; then
        copyright="/usr/share/doc/${candidate}/copyright"
        break
      fi
      # Extracted .deb layout (test/build environments).
      local doc_dir=""
      doc_dir=$(printf '%s\n' "$path" | sed 's|/usr/lib/.*|/usr/share/doc|')
      if [ -f "${doc_dir}/${candidate}/copyright" ]; then
        copyright="${doc_dir}/${candidate}/copyright"
        break
      fi
    done
  fi
  if [ -n "$copyright" ]; then
    mkdir -p "$appdir/usr/share/licenses/$soname"
    cp "$copyright" "$appdir/usr/share/licenses/$soname/copyright"
    echo "licence:  $soname <- ${copyright}"
  else
    if [ -n "${CI:-}" ]; then
      echo "refusing: licence text not found for ${soname} (${path})" >&2
      exit 1
    fi
    echo "warning: licence text not found for ${soname} (${path})" >&2
  fi
}

# Not present on every desktop; bundling avoids a missing-lib startup failure.
# Everything else stays with the system (glibc, graphics drivers, Wayland/X11 base).
bundle_lib "libxkbcommon.so.0"
bundle_lib "libxkbcommon-x11.so.0"
bundle_lib "libxcb-xkb.so.1"

cat > "$appdir/AppRun" << 'APPRUN'
#!/bin/sh
# APPIMAGE is set by the AppImage runtime and is used by KnockKnock to locate
# the portable KnockKnock-data folder next to the .AppImage file. Keep it and
# the caller's working directory intact.
self=$(readlink -f "$0")
here=${self%/*}
exec "${here}/usr/bin/knockknock" "$@"
APPRUN
chmod +x "$appdir/AppRun" "$appdir/usr/bin/knockknock" "$appdir/usr/bin/knockknock-helper"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$appdir/org.knockknockapp.shredder.desktop"
  echo "desktop-file-validate: ok"
elif [ -n "${CI:-}" ]; then
  echo "refusing: desktop-file-validate not available in CI" >&2
  exit 1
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

echo "==> verifying extracted AppImage"
extract_dir=$(mktemp -d "${TMPDIR:-/tmp}/knockknock-appimage-extract.XXXXXX")
(
  cd "$extract_dir"
  "$output" --appimage-extract >/dev/null
  # Prove resolution via $ORIGIN rpath, not via an ambient LD_LIBRARY_PATH.
  unset LD_LIBRARY_PATH
  check_helper squashfs-root/usr/bin/knockknock-helper
  ldd squashfs-root/usr/bin/knockknock
  for lib in libxkbcommon.so.0 libxkbcommon-x11.so.0 libxcb-xkb.so.1; do
    resolved=$(ldd squashfs-root/usr/bin/knockknock | awk -v lib="$lib" '$1 == lib { print $3; exit }')
    case "$(readlink -f -- "$resolved")" in
      "$(readlink -f -- "squashfs-root/usr/lib")"/*) echo "ok: $lib resolved from bundled usr/lib ($resolved)" ;;
      *) echo "refusing: $lib is not resolved from bundled usr/lib ($resolved)" >&2; exit 1 ;;
    esac
  done
)
rm -rf "$extract_dir"

echo "==> done"
ls -lh "$output"
sha256sum "$output"
