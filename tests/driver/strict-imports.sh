#!/usr/bin/env bash
set -euo pipefail
compiler=$(realpath "${1:?compiler path}")
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp" BLOOD_BUILD_DIR="$tmp/build"
cd "$tmp"
printf 'mod shifts;\nfn main() -> i32 { println_int(shifts.test() as i32); 0 }\n' >main.blood
printf 'pub fn test() -> u64 { 84u64 >> 1u32 }\n' >shifts.blood
"$compiler" check --json main.blood >warn.json 2>err
test ! -s err
jq -e '.success and (.diagnostics|length)==1 and (.diagnostics[0] | .level=="warning" and .code=="E0201" and (.file|endswith("shifts.blood")))' warn.json >/dev/null
rc=0
"$compiler" check main.blood --json --strict-imports >strict.json 2>err || rc=$?
[[ $rc == 1 && ! -s err ]]
jq -e '.success==false and (.diagnostics|length)==1 and (.diagnostics[0] | .level=="error" and .code=="E0201" and (.file|endswith("shifts.blood")))' strict.json >/dev/null
for verb in build run; do
    rc=0
    "$compiler" "$verb" main.blood --strict-imports >out 2>err || rc=$?
    [[ $rc == 1 && ! -e build/debug/main && ! -e build/debug/main.ll ]]
    grep -qF 'error[E0201]' err
done
printf 'pub fn test() -> u64 { 84u64 >> 1u64 }\n' >shifts.blood
"$compiler" build main.blood --strict-imports >out 2>err
[[ $(build/debug/main) == 42 ]]
printf 'PASS strict and default imports; corrected source executed\n'
