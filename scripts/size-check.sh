#!/bin/sh
# Fail the build when the slyyd release binary passes its gate (hub ADR 0013).
# Usage: scripts/size-check.sh <binary> [limit-bytes]
# Default limit 1000 kB = 1024000 B, the same binary convention slyy-haven uses.
set -eu
bin="${1:-target/release/slyyd}"
limit="${2:-1024000}"
if [ ! -f "$bin" ]; then
  echo "size-check: $bin not found" >&2
  exit 1
fi
size=$(wc -c < "$bin" | tr -d ' ')
pct=$((size * 100 / limit))
echo "size-check: $bin is $size B of $limit B ($pct%)"
if [ "$size" -gt "$limit" ]; then
  echo "size-check: over the gate by $((size - limit)) B" >&2
  exit 1
fi
