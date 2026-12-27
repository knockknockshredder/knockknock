#!/usr/bin/env bash
# What Ubuntu needs to build the app and to show it without a GPU or a screen.
set -euo pipefail

sudo apt-get update
# Build.
sudo apt-get install -y pkg-config libfontconfig-dev libfreetype-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev libx11-xcb-dev libvulkan-dev
# Run: Mesa's software Vulkan (lavapipe), a display server with its tools, and
# the portal that draws file dialogs.
sudo apt-get install -y mesa-vulkan-drivers libvulkan1 dbus xdg-desktop-portal xdg-desktop-portal-gtk
case "$1" in
  x11) sudo apt-get install -y xvfb openbox xdotool x11-utils imagemagick ;;
  wayland) sudo apt-get install -y sway grim wtype ;;
  *) echo "unknown system $1" >&2; exit 1 ;;
esac
