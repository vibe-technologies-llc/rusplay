#!/usr/bin/env sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
out="$root/crates/rusplay-client/assets/fonts"
inter=${INTER_VARIABLE:-/usr/share/fonts/inter/InterVariable.ttf}
mono=${JETBRAINS_MONO:-/usr/share/fonts/TTF/JetBrainsMono-Medium.ttf}
unicodes="U+0020-007E,U+00A0-00FF,U+2010-2027,U+2030-203A,U+2190-2193,U+2212,U+2264,U+2265"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir -p "$out"

fonttools varLib.instancer "$inter" wght=600 opsz=14 -o "$work/inter.ttf"

fonttools subset "$work/inter.ttf" --unicodes="$unicodes" --layout-features=kern \
    --no-hinting --desubroutinize --name-IDs='*' --output-file="$out/Inter-SemiBold.ttf"
fonttools subset "$mono" --unicodes="$unicodes" --layout-features='' \
    --name-IDs='*' --output-file="$out/JetBrainsMono-Medium.ttf"

cp "${INTER_LICENSE:-/usr/share/licenses/inter-font/LICENSE.txt}" "$out/Inter-OFL.txt"
cp "${JETBRAINS_MONO_LICENSE:-/usr/share/licenses/ttf-jetbrains-mono/LICENSE}" "$out/JetBrainsMono-OFL.txt"
