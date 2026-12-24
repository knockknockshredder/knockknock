#!/usr/bin/env bash
# Creates, formats, mounts and removes disposable raw-disk images for the
# raw-disk test. Run as root through sudo from the test; the test itself stays
# a normal user.
set -euo pipefail

usage() {
  echo "usage: $0 <prepare|remount|unmount|cleanup> --fs <ext4|xfs|btrfs|fat32|exfat> --image <path> --mount <path>" >&2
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
case "$fs" in
  ext4|xfs|btrfs|fat32|exfat) ;;
  *) die "unsupported filesystem: $fs" ;;
esac
[ -n "$image" ] || usage
[ -n "$mount" ] || usage

[ "$(id -u)" -eq 0 ] || die "must run as root (use sudo)"

# Safety guards: never touch block devices, system paths or Windows drives
# mounted under /mnt by WSL.
case "$image" in
  /*) ;;
  *) die "image path must be absolute: $image" ;;
esac
case "$mount" in
  /*) ;;
  *) die "mount path must be absolute: $mount" ;;
esac
case "$image" in
  /dev/*|/proc/*|/sys/*|/mnt/*) die "refusing image path: $image" ;;
esac
case "$mount" in
  /|/tmp|/var|/var/tmp|/home|/mnt|/mnt/*|/dev/*|/proc/*|/sys/*)
    die "refusing mount path: $mount"
    ;;
esac
case "$(basename -- "$image")" in
  raw-disk*) ;;
  *) die "image name must start with raw-disk: $image" ;;
esac
case "$(basename -- "$mount")" in
  raw-disk*) ;;
  *) die "mount name must start with raw-disk: $mount" ;;
esac
[ ! -b "$image" ] || die "refusing block device: $image"
[ ! -b "$mount" ] || die "refusing block device: $mount"

backing_file() {
  local loop=$1
  losetup -n -O BACK-FILE -- "$loop" 2>/dev/null | tr -d '\n' || true
}

same_file() {
  local left right
  left=$(realpath -e -- "$1" 2>/dev/null || true)
  right=$(realpath -e -- "$2" 2>/dev/null || true)
  [ -n "$left" ] && [ -n "$right" ] && [ "$left" = "$right" ]
}

loops_for_image() {
  local loop back
  while IFS= read -r loop; do
    [ -n "$loop" ] || continue
    back=$(backing_file "$loop")
    if [ -n "$back" ] && same_file "$back" "$image"; then
      printf '%s\n' "$loop"
    fi
  done < <(losetup -n -O NAME 2>/dev/null || true)
}

ensure_loop() {
  local loop back
  loop=$(loops_for_image | head -n 1)
  if [ -n "$loop" ]; then
    printf '%s\n' "$loop"
    return 0
  fi
  loop=$(losetup --find --show -- "$image")
  back=$(backing_file "$loop")
  if [ -z "$loop" ] || [ -z "$back" ] || ! same_file "$back" "$image"; then
    die "loop device $loop is not backed by $image"
  fi
  printf '%s\n' "$loop"
}

mount_source() {
  findmnt -n -o SOURCE --target "$mount" 2>/dev/null | head -n 1 || true
}

is_mounted_at_target() {
  mountpoint -q -- "$mount" 2>/dev/null
}

verify_our_mount() {
  local source
  source=$(mount_source)
  [ -n "$source" ] || die "nothing is mounted at $mount"
  case "$source" in
    /dev/loop*) ;;
    *) die "mount at $mount uses unexpected source $source" ;;
  esac
  same_file "$(backing_file "$source")" "$image" ||
    die "mount at $mount is not backed by $image"
}

unmount_ours() {
  if ! is_mounted_at_target; then
    return 0
  fi
  local source
  source=$(mount_source)
  case "$source" in
    /dev/loop*) ;;
    *) die "refusing to unmount $mount: source is not a loop device ($source)" ;;
  esac
  same_file "$(backing_file "$source")" "$image" ||
    die "refusing to unmount $mount: $source is not backed by $image"
  umount -- "$mount"
}

detach_ours() {
  local loop
  while IFS= read -r loop; do
    [ -n "$loop" ] || continue
    losetup -d -- "$loop"
  done < <(loops_for_image)
}

prepare_mount_dir() {
  if [ ! -d "$mount" ]; then
    mkdir -p -- "$mount"
    if [ -n "${SUDO_UID:-}" ] && [ -n "${SUDO_GID:-}" ]; then
      chown "$SUDO_UID:$SUDO_GID" -- "$mount"
    fi
  fi
  [ -d "$mount" ] || die "mount path is not a directory: $mount"
  if [ -n "$(ls -A -- "$mount" 2>/dev/null || true)" ]; then
    die "refusing to mount over a non-empty directory: $mount"
  fi
}

do_mkfs() {
  local loop=$1
  case "$fs" in
    ext4) mkfs.ext4 -q -F -- "$loop" >/dev/null ;;
    xfs) mkfs.xfs -q -f -m reflink=1 -- "$loop" >/dev/null ;;
    btrfs) mkfs.btrfs -q -f -- "$loop" >/dev/null ;;
    fat32) mkfs.vfat -F 32 -- "$loop" >/dev/null ;;
    exfat) mkfs.exfat -- "$loop" >/dev/null ;;
    *) die "unsupported filesystem: $fs" ;;
  esac
}

mount_ours() {
  local loop=$1
  local owner=$2
  local owner_uid=${2%:*}
  local owner_gid=${2#*:}
  local ktype opts actual
  case "$fs" in
    fat32)
      ktype=vfat
      opts="uid=$owner_uid,gid=$owner_gid,umask=022"
      ;;
    exfat)
      ktype=exfat
      opts="uid=$owner_uid,gid=$owner_gid,umask=022"
      ;;
    *)
      ktype=$fs
      opts=
      ;;
  esac
  if [ -n "$opts" ]; then
    mount -t "$ktype" -o "$opts" -- "$loop" "$mount"
  else
    mount -t "$ktype" -- "$loop" "$mount"
  fi
  verify_our_mount
  actual=$(findmnt -n -o FSTYPE --target "$mount" 2>/dev/null | head -n 1 || true)
  [ "$actual" = "$ktype" ] || die "mounted filesystem is $actual, expected $ktype"
  if [ "$fs" != fat32 ] && [ "$fs" != exfat ]; then
    chown "$owner" -- "$mount" || die "could not hand $mount to owner $owner"
  fi
  if [ "$fs" = xfs ]; then
    xfs_info "$mount" 2>/dev/null | grep -q 'reflink=1' ||
      die "XFS image was not formatted with reflink=1"
  fi
}

on_exit() {
  local rc=$?
  trap - EXIT
  if [ "$rc" -ne 0 ]; then
    echo "raw-disk: operation failed, cleaning up" >&2
    unmount_ours || true
    detach_ours || true
    if [ -f "$image" ] && [ ! -L "$image" ]; then
      rm -f -- "$image" || true
    fi
  fi
  exit "$rc"
}

prepare() {
  if [ -e "$image" ] || [ -L "$image" ]; then
    die "refusing to format existing path: $image"
  fi
  mkdir -p -- "$(dirname -- "$image")"
  prepare_mount_dir
  local owner
  owner=$(stat -c '%u:%g' -- "$mount")
  local size
  case "$fs" in
    xfs) size=400M ;;
    btrfs) size=128M ;;
    *) size=64M ;;
  esac
  trap on_exit EXIT
  truncate -s "$size" -- "$image"
  local loop
  loop=$(ensure_loop)
  do_mkfs "$loop"
  mount_ours "$loop" "$owner"
  trap - EXIT
  echo "RAW_MOUNT=$mount"
}

remount() {
  [ -f "$image" ] && [ ! -L "$image" ] || die "image is not a regular file: $image"
  [ ! -b "$image" ] || die "refusing block device: $image"
  prepare_mount_dir
  local owner
  owner=$(stat -c '%u:%g' -- "$mount")
  trap on_exit EXIT
  local loop
  loop=$(ensure_loop)
  mount_ours "$loop" "$owner"
  trap - EXIT
  echo "RAW_MOUNT=$mount"
}

unmount() {
  if is_mounted_at_target; then
    unmount_ours
  fi
  detach_ours
}

cleanup() {
  if is_mounted_at_target; then
    unmount_ours || true
  fi
  detach_ours || true
  if [ -e "$image" ] || [ -L "$image" ]; then
    [ -f "$image" ] && [ ! -L "$image" ] || die "refusing to remove non-regular image: $image"
    rm -f -- "$image"
  fi
  if [ -d "$mount" ]; then
    rmdir -- "$mount" 2>/dev/null || true
  fi
}

case "$command" in
  prepare) prepare ;;
  remount) remount ;;
  unmount) unmount ;;
  cleanup) cleanup ;;
esac
