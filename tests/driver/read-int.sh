#!/usr/bin/env bash
set -euo pipefail
compiler=$(realpath "${1:?compiler}")
source=$(realpath "$(dirname "$0")/read-int.blood")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp" BLOOD_BUILD_DIR="$tmp/build"
"$compiler" build "$source" --no-cache --no-parallel -o "$tmp/reader.ll"
{
    printf '\t+42 \r\n-2147483648\n2147483647\n-2147483649\n2147483648\n+\n123x\n1 2\n\n'
    printf '%05000d\n' 96
    printf '31'
} | timeout -k 1 10 "$tmp/reader" > "$tmp/actual"
printf '%s\n' 42 -2147483648 2147483647 0 0 0 0 0 0 96 31 0 > "$tmp/expected"
diff -u "$tmp/expected" "$tmp/actual"
printf 'PASS read_int: signed bounds, malformed input, line consumption, long line, EOF\n'
