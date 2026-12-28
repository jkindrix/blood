#!/usr/bin/env bash
# Check actual IR promotion, byte-for-byte behavior, backend failures, and flag validation.
set -euo pipefail
compiler=$(realpath "${1:?pass compiler}")
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export HOME="$work" BLOOD_BUILD_DIR="$work/build" BLOOD_RUST_RUNTIME="${BLOOD_RUST_RUNTIME:-$root/bootstrap/libblood_runtime_blood.a}" BLOOD_STDLIB_PATH="$root/stdlib"
cd "$work"
cp "$root/tests/golden/"{t00_arithmetic,t05_external_module,t05_external_module_helper}.blood .
fail=0
bad() { printf 'FAIL %s\n' "$1" >&2; fail=$((fail+1)); }
reject() {
    local rc=0
    "$compiler" "$@" >out 2>err || rc=$?
    if [[ $rc == 0 || ! -s err || -f no ]]; then bad "$*"; else printf 'PASS reject %s\n' "$*"; fi
}
base=(build t00_arithmetic.blood --no-cache --no-parallel)
"$compiler" "${base[@]}" -o before.ll >before.log 2>&1
"$compiler" "${base[@]}" --opt -o after.ll >after.log 2>&1
./before >expected; ./after >actual
cmp expected actual
[[ $(<actual) == $'42\n10\n56\n7\n3\n-5' ]] || bad arithmetic
"${OPT:-opt-18}" -passes=verify -disable-output after.ll
(( $(grep -c 'alloca ' after.ll) < $(grep -c 'alloca ' before.ll) )) || bad 'no observed promotion'
"$compiler" "${base[@]}" --opt --emit=llvm-ir -o 'only ir.ll' >emit.log 2>&1
[[ -s 'only ir.ll' && ! -e 'only ir.o' && ! -e 'only ir' ]] || bad 'emit stop'
"$compiler" build t05_external_module.blood --split-modules --opt -o split.ll >split.log 2>&1
[[ $(./split) == 42 ]] || bad split
"$compiler" run t00_arithmetic.blood --opt >run.out 2>run.err
cmp expected run.out
for arg in --lto --pgo --pgo=missing --opt=nope -O4 --no-cach --emit=wut; do
    reject "${base[@]}" "$arg" -o no.ll
done
reject check t00_arithmetic.blood --opt
reject "${base[@]}" -o
reject "${base[@]}" --build-dir
reject "${base[@]}" --emit malformed
OPT=/usr/bin/false reject "${base[@]}" --opt -o no.ll
OPT=/usr/bin/true reject "${base[@]}" --opt -o no.ll
if ((fail)); then exit 1; fi
printf 'PASS optimized IR, execution, split units, emit, and negative controls\n'
