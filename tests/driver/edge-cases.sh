#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
compiler=$(realpath "${1:?compiler path}")
tmp=$(mktemp -d); trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp" BLOOD_STDLIB_PATH="$root/stdlib" BLOOD_BUILD_DIR="$tmp/build"
export BLOOD_RUST_RUNTIME="${BLOOD_RUST_RUNTIME:-$root/bootstrap/libblood_runtime_blood.a}"
cd "$tmp"
cp "$BLOOD_RUST_RUNTIME" "sœur's runtime.a"
printf '%s\n' 'mod helper;' 'fn main() -> i32 { println_int(helper.answer()); 0 }' >main.blood
printf '%s\n' 'pub fn answer() -> i32 { let f: fn(i32) -> i32 = |x| x * 2; f(21) }' >helper.blood
for ((i=1; i<=205; ++i)); do printf 'fn case%d() -> i32 { let f: fn(i32) -> i32 = twice; f(21) }\n' "$i"; done >many.blood
printf '%s\n' 'fn twice(x: i32) -> i32 { x * 2 }' 'fn main() -> i32 { println_int(case1()); 0 }' >>many.blood
fail=0
probe() {
    local label=$1 expected=$2 rc=0 value=''
    shift 2
    "$compiler" build "$@" -o "$label.ll" >out 2>err || rc=$?
    if (( !rc )); then value=$("./$label") || rc=$?; fi
    if [[ $value == "$expected" && $rc == 0 ]]; then printf 'PASS %s\n' "$label"; else
        printf 'FAIL %s rc=%s\n' "$label" "$rc" >&2; cat err >&2; fail=$((fail+1))
    fi
}
BLOOD_RUST_RUNTIME="$tmp/sœur's runtime.a" probe "résultat's 1" 42 main.blood
probe external 42 main.blood --split-modules
probe parallel 42 many.blood
probe nested $'7\n42\n1\n0' "$root/tests/golden/t07_stdlib_import.blood" --split-modules
rc=0; value=$("$compiler" run main.blood --split-modules 2>err) || rc=$?
if [[ $rc == 0 && $value == 42 ]]; then printf 'PASS run\n'; else printf 'FAIL run\n'; fail=$((fail+1)); fi
for input in '--json main.blood --build-dir' '--emit --json main.blood' '--json main.blood missing.blood' '--json main.blood --stdlib-path --no-cache' '--json main.blood --unknown'; do
    read -ra args <<<"$input"; rc=0
    "$compiler" check "${args[@]}" >out 2>err || rc=$?
    if [[ $rc == 1 && ! -s err ]] && jq -es 'length == 1 and (.[0] | .success == false and (.diagnostics|length) == 1 and .diagnostics[0].code == "E_INPUT")' out >/dev/null; then
        printf 'PASS check %s\n' "$input"
    else printf 'FAIL check %s\n' "$input"; fail=$((fail+1)); fi
done
(( fail == 0 ))
