#!/usr/bin/env bash
# Creates, APFS-formats, mounts and removes a disposable disk image for the
# raw-disk test on macOS. Run as root through sudo from the test; the test
# itself stays a normal user.
set -euo pipefail

usage() {
  echo "usage: $0 <prepare|remount|unmount|cleanup> --fs <apfs> --image <path> --mount <path>" >&2
  exit 2
}

die() {
  echo "raw-disk: $*" >&2
  exit 1
}

[ "$#" -ge 1 ] || usage
command=$1
shift
fs=
image=
mount=
while [ "$#" -gt 0 ]; do
  case "$1" in
    --fs)
      [ "$#" -ge 2 ] || usage
      fs=$2
      shift 2
      ;;
    --image)
      [ "$#" -ge 2 ] || usage
      image=$2
      shift 2
      ;;
    --mount)
      [ "$#" -ge 2 ] || usage
      mount=$2
      shift 2
      ;;
    *)
      usage
      ;;
  esac
done

case "$command" in
  prepare|remount|unmount|cleanup) ;;
  *) usage ;;
esac
[ "$fs" = apfs ] || die "unsupported filesystem: $fs"
[ -n "$image" ] || usage
[ -n "$mount" ] || usage

[ "$(id -u)" -eq 0 ] || die "must run as root (use sudo)"

case "$image" in
  /*) ;;
  *) die "image path must be absolute: $image" ;;
esac
case "$mount" in
  /*) ;;
  *) die "mount path must be absolute: $mount" ;;
esac
case "$image" in
  /dev/*|/proc/*|/sys/*) die "refusing image path: $image" ;;
esac
case "$mount" in
  /|/dev/*|/proc/*|/sys/*|/Volumes) die "refusing mount path: $mount" ;;
esac
case "$(basename "$image")" in
  raw-disk*.dmg) ;;
  *) die "image name must match raw-disk*.dmg: $image" ;;
esac
case "$(basename "$mount")" in
  raw-disk*) ;;
  *) die "mount name must start with raw-disk: $mount" ;;
esac
[ ! -b "$image" ] || die "refusing block device: $image"
[ ! -b "$mount" ] || die "refusing block device: $mount"

image_attached() {
  hdiutil info 2>/dev/null | awk -v img="$image" '
    $1 == "image-path" && index($0, img) > 0 { found = 1 }
    END { exit(found ? 0 : 1) }
  '
}

attached_device() {
  hdiutil info 2>/dev/null | awk -v img="$image" '
    $1 == "image-path" { in_image = index($0, img) > 0; next }
    in_image && match($0, /\/dev\/disk[0-9]+/) {
      print substr($0, RSTART, RLENGTH)
      exit
    }
  '
}

is_mounted_at_target() {
  mount | grep -F " on $mount (" >/dev/null
}

prepare_mount_dir() {
  if [ ! -d "$mount" ]; then
    mkdir -p "$mount"
    if [ -n "${SUDO_UID:-}" ] && [ -n "${SUDO_GID:-}" ]; then
      chown "$SUDO_UID:$SUDO_GID" "$mount"
    fi
  fi
  [ -d "$mount" ] || die "mount path is not a directory: $mount"
  if [ -n "$(ls -A "$mount" 2>/dev/null || true)" ]; then
    die "refusing to mount over a non-empty directory: $mount"
  fi
}

verify_our_mount() {
  image_attached || die "image is not attached: $image"
  is_mounted_at_target || die "nothing is mounted at $mount"
  if ! diskutil info "$mount" 2>/dev/null |
    grep -Eiq 'File System Personality:.*APFS|Type \(Bundle\):.*apfs'; then
    die "filesystem at $mount is not APFS"
  fi
}

attach_ours() {
  local owner=$1
  hdiutil attach -nobrowse -owners on -mountpoint "$mount" "$image" >/dev/null
  verify_our_mount
  chown "$owner" "$mount" || die "could not hand $mount to owner $owner"
  # Spotlight indexing opens files as soon as a volume mounts and can hold it
  # busy when hdiutil detach runs.
  mdutil -i off "$mount" >/dev/null 2>&1 || true
}

detach_ours() {
  if ! image_attached; then
    return 0
  fi
  sync
  # GitHub macOS runners hit transient EBUSY on detach; retry three times
  # (create-dmg#118) before falling back to hdiutil's documented -force.
  local attempt=0
  while [ "$attempt" -lt 3 ]; do
    if is_mounted_at_target; then
      if hdiutil detach "$mount" >/dev/null 2>&1; then
        return 0
      fi
    else
      local device
      device=$(attached_device || true)
      if [ -n "$device" ] && hdiutil detach "$device" >/dev/null 2>&1; then
        return 0
      fi
      if hdiutil detach "$image" >/dev/null 2>&1; then
        return 0
      fi
    fi
    attempt=$((attempt + 1))
    if [ "$attempt" -lt 3 ]; then
      sleep 2
    fi
  done
  if is_mounted_at_target; then
    hdiutil detach -force "$mount" >/dev/null 2>&1 || hdiutil detach -force "$image" >/dev/null
  else
    local device
    device=$(attached_device || true)
    if [ -n "$device" ]; then
      hdiutil detach -force "$device" >/dev/null 2>&1 || true
    fi
  fi
  if image_attached; then
    die "image is still attached after forced detach: $image"
  fi
  return 0
}

detach_for_cleanup() {
  if is_mounted_at_target; then
    hdiutil detach "$mount" >/dev/null 2>&1 || hdiutil detach -force "$mount" >/dev/null 2>&1 || true
    return 0
  fi
  local device
  device=$(attached_device || true)
  if [ -n "$device" ]; then
    hdiutil detach "$device" >/dev/null 2>&1 || hdiutil detach -force "$device" >/dev/null 2>&1 || true
  elif image_attached; then
    hdiutil detach -force "$image" >/dev/null 2>&1 || true
  fi
}

on_exit() {
  local rc=$?
  trap - EXIT
  if [ "$rc" -ne 0 ]; then
    echo "raw-disk: operation failed, cleaning up" >&2
    detach_for_cleanup
    if [ -f "$image" ] && [ ! -L "$image" ]; then
      rm -f "$image" || true
    fi
  fi
  exit "$rc"
}

prepare() {
  if [ -e "$image" ] || [ -L "$image" ]; then
    die "refusing to format existing path: $image"
  fi
  mkdir -p "$(dirname "$image")"
  prepare_mount_dir
  local owner
  owner=$(stat -f '%u:%g' "$mount")
  trap on_exit EXIT
  hdiutil create -size 128m -type UDIF -fs APFS -volname KnockKnockRaw "$image" >/dev/null
  [ -f "$image" ] && [ ! -L "$image" ] || die "hdiutil did not create $image"
  attach_ours "$owner"
  trap - EXIT
  echo "RAW_MOUNT=$mount"
}

remount() {
  [ -f "$image" ] && [ ! -L "$image" ] || die "image is not a regular file: $image"
  prepare_mount_dir
  local owner
  owner=$(stat -f '%u:%g' "$mount")
  trap on_exit EXIT
  attach_ours "$owner"
  trap - EXIT
  echo "RAW_MOUNT=$mount"
}

unmount() {
  detach_ours
}

cleanup() {
  if image_attached; then
    detach_for_cleanup
  fi
  if [ -e "$image" ] || [ -L "$image" ]; then
    [ -f "$image" ] && [ ! -L "$image" ] || die "refusing to remove non-regular image: $image"
    rm -f "$image"
  fi
  if [ -d "$mount" ]; then
    rmdir "$mount" 2>/dev/null || true
  fi
}

case "$command" in
  prepare) prepare ;;
  remount) remount ;;
  unmount) unmount ;;
  cleanup) cleanup ;;
esac
