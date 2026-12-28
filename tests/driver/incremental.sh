#!/usr/bin/env bash
# A source hash cannot describe all outputs of lowering. A warm build must
# still check every module, preserve diagnostics, and emit fresh complete IR.
set -euo pipefail
compiler=$(realpath "${1:?pass path to selfhost compiler}")
root=$(cd "$(dirname "$0")/../.." && pwd)
export BLOOD_RUST_RUNTIME="${BLOOD_RUST_RUNTIME:-$root/bootstrap/libblood_runtime_blood.a}"
export BLOOD_STDLIB_PATH="$root/stdlib"
export REAL_LLC=$(command -v "${LLC:-llc-18}")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
export HOME=$tmp BLOOD_CACHE=$tmp/cache TRACE=$tmp/trace LLC=$tmp/observer
printf '%s\n' '#!/bin/sh' 'printf "%s\\n" "$*" >> "$TRACE"' 'exec "$REAL_LLC" "$@"' > "$LLC"
chmod +x "$LLC"
printf '%s\n' 'mod helper;' 'fn main() -> i32 { println_int(helper.answer()); 0 }' > main.blood
helper() { printf 'pub fn answer() -> i32 { %s }\n' "$1" > helper.blood; }
mode=(--split-modules --no-parallel)
failures=0
check() {
    local label=$1 want=$2 min=$3 max=$4 rc=0 actual='none' calls
    shift 4
    : > "$TRACE"
    "$compiler" build main.blood --build-dir build -o build/program.ll "${mode[@]}" "$@" >stdout 2>stderr || rc=$?
    if ((rc == 0)); then actual=$(./build/program) || rc=$?; fi
    calls=$(wc -l < "$TRACE")
    if [[ $rc == 0 && $actual == "$want" ]] && (( calls >= min && calls <= max )); then
        printf 'PASS %s (%s backend calls)\n' "$label" "$calls"
    else
        printf 'FAIL %s (rc %s, want %s, got %s, calls %s outside contract or invalid output)\n' "$label" "$rc" "$want" "$actual" "$calls" >&2
        failures=$((failures+1))
    fi
}
helper 42
check fresh 42 2 2
check unchanged 42 0 0
check force 42 2 2 --no-cache
check optimize 42 2 2 -O2
check opt_hit 42 0 0 -O2
printf '%s\n' '# second backend revision' >> "$LLC"
check backend_changed 42 2 2 -O2
printf 'truncated\n' >build/obj/helper.o
check corrupted 42 1 2 -O2
helper 43
check edited_import 43 1 2 -O2
check edited_hit 43 0 0 -O2
helper 'missing_name'
if "$compiler" build main.blood --build-dir build -o build/new.ll "${mode[@]}" >stdout 2>stderr || [[ -f build/new ]] || ! grep -qF 'helper.blood:' stderr; then
    printf 'FAIL expected diagnostic after bad edit\n' >&2; failures=$((failures+1))
else printf 'PASS bad edit\n'; fi
helper 44
check repaired 44 1 2 -O2
mode=(--no-parallel)
check monolithic 44 1 1
check monolithic_hit 44 0 0
helper 47
check monolithic_edit 47 1 1
check monolithic_forced 47 1 1 --no-cache
# Never mark an IR-only build successful when the destination is a directory.
mkdir build/not-a-file.ll
if "$compiler" build main.blood --no-cache --emit=llvm-ir -o build/not-a-file.ll >stdout 2>stderr || ! grep -qi 'error' stderr; then
    printf 'FAIL expected write error\n' >&2; failures=$((failures+1))
else printf 'PASS write error\n'; fi
((failures == 0))
