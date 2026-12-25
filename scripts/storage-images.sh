#!/usr/bin/env bash
# Mounts the disk images that the engine's `on_prepared_images` tests write to.
# Every device it touches is a loop device over an image it created in the
# given directory, or built on top of those.
#
# Disposable machines only: a CI runner or a throwaway VM. Needs sudo.
#
#   storage-images.sh <new directory on ext4>             # set up
#   storage-images.sh --teardown <that directory>
set -euo pipefail

if [ "${KNOCKKNOCK_DISPOSABLE:-}" != 1 ]; then
  echo "refusing to run: KNOCKKNOCK_DISPOSABLE=1 marks a disposable machine" >&2
  exit 1
fi

# udev may be absent (containers, WSL); `dmsetup mknodes` creates the nodes.
lvm_config='activation{udev_sync=0 udev_rules=0}'
vg=kkimages
lvm() { sudo lvm "$@" --config "$lvm_config"; }

if [ "${1:-}" = --teardown ]; then
  work=$(realpath "${2:?directory}")
  # Loop-on-XFS goes before the XFS mount that holds its image.
  for name in on-xfs xfs xfs-rt ext4 deleted-image data-journal \
    data-journal-mount plus-j-image lv-linear \
    lv-cache lv-thin lv-origin lv-raid1 md-raid1 md-raid5 xfs-host; do
    if mountpoint -q "$work/mnt/$name"; then sudo umount "$work/mnt/$name"; fi
  done
  if sudo vgs "$vg" >/dev/null 2>&1; then lvm vgremove -q -y -f "$vg"; fi
  for array in /dev/md90 /dev/md91; do
    if [ -e "$array" ]; then sudo mdadm --stop "$array"; fi
  done
  for image in "$work"/*.img; do
    for device in $(sudo losetup -n -O NAME -j "$image"); do sudo losetup -d "$device"; done
  done
  exit 0
fi

for tool in mkfs.xfs mdadm lvm thin_check cache_check; do
  command -v "$tool" >/dev/null || command -v "/usr/sbin/$tool" >/dev/null || missing=1
done
if [ -n "${missing:-}" ]; then
  sudo apt-get update -q
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -q \
    xfsprogs mdadm lvm2 thin-provisioning-tools
fi

mkdir -p "${1:?directory}"
work=$(realpath "$1")
if [ -n "$(ls -A "$work")" ]; then
  echo "refusing to run: $work is not empty" >&2
  exit 1
fi
mnt=$work/mnt
mkdir "$mnt"

# The images are created without sudo, so the tests can read them back.
image() { # name size
  truncate -s "$2" "$work/$1.img"
}
mounted() { # name source [mount options]
  mkdir -p "$mnt/$1"
  sudo mount ${3:+-o "$3"} "$2" "$mnt/$1"
  sudo chown "$(id -u):$(id -g)" "$mnt/$1"
}
ext4_on() { # name device
  sudo mkfs.ext4 -q -F "$2"
  mounted "$1" "$2"
}
attach() { # name
  sudo losetup -f --show "$work/$1.img"
}

image ext4 64M
mkfs.ext4 -q -F "$work/ext4.img"
mounted ext4 "$work/ext4.img" loop

# 512M: mkfs.xfs refuses filesystems under 300 MB.
for name in xfs xfs-host; do
  image "$name" 512M
  mkfs.xfs -q -m reflink=1 "$work/$name.img"
  mounted "$name" "$work/$name.img" loop
done

# Realtime data lives on another device; the mount names it as rtdev=.
image xfs-rt 512M
image xfs-rtdev 128M
xfs_rt_data=$(attach xfs-rt)
xfs_rt_dev=$(attach xfs-rtdev)
sudo mkfs.xfs -q -f -r "rtdev=$xfs_rt_dev,extsize=64k" "$xfs_rt_data"
mounted xfs-rt "$xfs_rt_data" "rtdev=$xfs_rt_dev"

truncate -s 64M "$mnt/xfs-host/on-xfs.img"
mkfs.ext4 -q -F "$mnt/xfs-host/on-xfs.img"
mounted on-xfs "$mnt/xfs-host/on-xfs.img" loop

image deleted 64M
mkfs.ext4 -q -F "$work/deleted.img"
mounted deleted-image "$work/deleted.img" loop
# Teardown cannot find a deleted image, so detach with the last unmount.
rm "$work/deleted.img"

image journal 64M
mkfs.ext4 -q -F "$work/journal.img"
tune2fs -o journal_data "$work/journal.img" >/dev/null
mounted data-journal "$work/journal.img" loop

image journal-mount 64M
mkfs.ext4 -q -F "$work/journal-mount.img"
mounted data-journal-mount "$work/journal-mount.img" loop,data=journal

# The `+j` flag journals one file's data: on a target itself, and on the image
# behind a volume.
head -c 1048577 /dev/urandom > "$mnt/ext4/plus-j"
sudo chattr +j "$mnt/ext4/plus-j"
image plus-j 64M
mkfs.ext4 -q -F "$work/plus-j.img"
sudo chattr +j "$work/plus-j.img"
mounted plus-j-image "$work/plus-j.img" loop

image pv 2G
image pv2 512M
pv=$(attach pv)
pv2=$(attach pv2)
lvm pvcreate -q "$pv" "$pv2"
sudo lvm vgcreate -q "$vg" "$pv" "$pv2" --config "$lvm_config"
new_lv() { lvm lvcreate -q -y "$@"; sudo dmsetup mknodes; }

new_lv -L 64M -n linear "$vg"
ext4_on lv-linear "/dev/mapper/$vg-linear"

# LVM raid keeps image and metadata sub-volumes of the same group underneath.
new_lv -L 64M --type raid1 -m 1 -n raid "$vg"
ext4_on lv-raid1 "/dev/mapper/$vg-raid"

new_lv -L 128M --thinpool pool "$vg"
new_lv -V 64M --thinpool pool -n thin "$vg"
ext4_on lv-thin "/dev/mapper/$vg-thin"

new_lv -L 64M -n origin "$vg"
ext4_on lv-origin "/dev/mapper/$vg-origin"
new_lv -s -L 32M -n snap "$vg/origin"

# KNOCKKNOCK_NO_DM_CACHE: kernels without dm-cache (WSL). The test then fails
# on the missing mount.
if [ -z "${KNOCKKNOCK_NO_DM_CACHE:-}" ]; then
  sudo modprobe -a dm_cache dm_cache_smq
  new_lv -L 64M -n cached "$vg"
  new_lv -L 64M --type cache-pool -n cachepool "$vg"
  lvm lvconvert -q -y --type cache --cachepool "$vg/cachepool" "$vg/cached"
  sudo dmsetup mknodes
  ext4_on lv-cache "/dev/mapper/$vg-cached"
fi

for member in r1a r1b r5a r5b r5c; do image "$member" 64M; done
sudo mdadm --create /dev/md90 --run --level=1 --raid-devices=2 "$(attach r1a)" "$(attach r1b)"
ext4_on md-raid1 /dev/md90
sudo mdadm --create /dev/md91 --run --level=5 --raid-devices=3 \
  "$(attach r5a)" "$(attach r5b)" "$(attach r5c)"
ext4_on md-raid5 /dev/md91

# What the engine will see, for the log.
for device in /sys/block/loop* /sys/block/dm-* /sys/block/md*; do
  if [ -e "$device/dm" ]; then
    echo "$(basename "$device") $(cat "$device/dm/name") uuid=$(cat "$device/dm/uuid") slaves=$(ls "$device/slaves" | tr '\n' ' ')"
  elif [ -e "$device/md" ]; then
    echo "$(basename "$device") level=$(cat "$device/md/level") degraded=$(cat "$device/md/degraded") slaves=$(ls "$device/slaves" | tr '\n' ' ')"
  elif [ -e "$device/loop" ]; then
    echo "$(basename "$device") backing=$(cat "$device/loop/backing_file")"
  fi
done
findmnt -rn -o TARGET,SOURCE,FSTYPE,OPTIONS | grep -F "$mnt" || true
echo "KNOCKKNOCK_IMAGES=$mnt"
