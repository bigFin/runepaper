#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
bin=${1:-./result/bin/runepaper-pipes}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for w in 640 360; do
    h=$((1000-w))
    for n in 0 1 2 3 4; do
        "$bin" --seed 42 --freeze-at "$n" --export-still-png "$w" "$h" > "$tmp/frame.png"
        # Ignore opaque alpha. Reject even the one-pixel sliver of the old portrait projection.
        read -r size pixels < <(magick "$tmp/frame.png" -alpha off -colorspace Gray -threshold 0 \
            -format '%wx%h %[fx:round(mean*w*h)]\n' info:)
        printf 'seed=42 segments=%d size=%s lit=%s\n' "$n" "$size" "$pixels"
        [[ "$size" == "${w}x${h}" && "$pixels" -gt 20 ]]
    done
done
"$bin" --no-msaa --seed 42 --freeze-at 0 --export-still-png 640 360 > "$tmp/plain.png" 2>"$tmp/log"
grep 'samples=0$' "$tmp/log"
magick identify "$tmp/plain.png"
