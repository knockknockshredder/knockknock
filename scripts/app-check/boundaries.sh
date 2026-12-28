#!/usr/bin/env bash
# The release app carries no driver code, and the interface never reaches the
# deletion engine directly.
set -euo pipefail

# Inverted on gpui-kit: only this view lists the features that are enabled on it.
tree() { cargo tree -p knockknock -e no-dev,features --target all -i gpui-kit "$@"; }
# `driver` brings in test-support and, here, the frame profiler.
pattern='feature "(driver|driver-in-release|test-support|profiler)"'

default="$(tree)"
if grep -E "$pattern" <<<"$default"; then
  echo "::error::the default build enables driver code"
  exit 1
fi
# The pattern has to be able to match, or the check above proves nothing.
if ! grep -qE 'gpui-kit feature "driver"' <<<"$(tree --features driver)"; then
  echo "::error::cargo tree no longer shows the driver feature"
  exit 1
fi

if grep -rn knockknock_engine crates/knockknock/src/ui; then
  echo "::error::crates/knockknock/src/ui names knockknock_engine"
  exit 1
fi
# Its own variable, so that a failing cargo stops the script.
engine="$(cargo tree -p knockknock-engine --target all --prefix none)"
if grep -E '^(gpui|knockknock )' <<<"$engine"; then
  echo "::error::knockknock-engine depends on the interface"
  exit 1
fi
echo "boundaries hold"
