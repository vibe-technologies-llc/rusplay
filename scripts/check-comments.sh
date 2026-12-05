#!/usr/bin/env sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

find "$root" \( -name target -o -name .git -o -path "$root/vendor" -o -path "$root/dist/arch/src" -o -path "$root/dist/arch/pkg" \) -prune -o -type f \
    \( -name '*.rs' -o -name '*.wgsl' -o -name '*.toml' \) -print0 \
    | xargs -0 perl "$root/scripts/check-comments.pl"
