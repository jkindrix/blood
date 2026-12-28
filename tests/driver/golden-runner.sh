#!/usr/bin/env bash
# Exercise the real Bash driver with a private suite, home, logs and caches.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
compiler=$(realpath "${1:-$root/src/selfhost/build/first_gen}")
[[ -x $compiler ]] || { printf 'missing compiler: %s\n' "$compiler" >&2; exit 2; }
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir -p "$scratch"/{src/selfhost,tests/golden,home,tmp}
cp "$root/src/selfhost/"{build_selfhost.sh,_llvm_tools.sh} "$scratch/src/selfhost/"
export HOME="$scratch/home" TMPDIR="$scratch/tmp" STDLIB_PATH="$root/stdlib"
export GOLDEN_TESTS="$scratch/tests/golden" RUNTIME_A="${RUNTIME_A:-$root/bootstrap/libblood_runtime_blood.a}"
cd "$scratch/src/selfhost"
failures=0
probe() {
    local label=$1 expected=$2 pattern=$3 actual=0
    shift 3
    "$@" >"$scratch/log" 2>&1 || actual=$?
    if [[ $expected != "$actual" ]] || ! grep -Fq -- "$pattern" "$scratch/log"; then
        printf 'FAIL %s: wanted status %s and %s, got %s\n' "$label" "$expected" "$pattern" "$actual" >&2
        cat "$scratch/log" >&2; failures=$((failures+1))
    else printf 'ok %s\n' "$label"; fi
}
run=(./build_selfhost.sh test golden "$compiler" -q)
export GOLDEN_JOBS=1
cp "$root/tests/golden/t00_arithmetic.blood" "$GOLDEN_TESTS/"
probe cold 0 '1 tests, 1 workers' "${run[@]}"
probe warm 0 '(cached: 1)' "${run[@]}"
probe force 0 'Passed: 1' "${run[@]}" --force
if grep -q 'cached:' "$scratch/log"; then printf 'FAIL --force reused results\n'; failures=$((failures+1)); fi
for jobs in 0 -1 01 1e2 2147483648 12345678901234567890 '4 ' '1+1'; do
    probe "reject $jobs" 1 'GOLDEN_JOBS' env GOLDEN_JOBS="$jobs" "${run[@]}"
done
probe clamp 0 "$(nproc) workers" env GOLDEN_JOBS=2147483647 "${run[@]}"
# The same source must not reuse PASS after an imported non-test file changes.
printf '%s\n' 'mod support;' '// EXPECT: 42' 'fn main() -> i32 { println_int(support.answer()); 0 }' > "$GOLDEN_TESTS/t00_import.blood"
printf '%s\n' 'pub fn answer() -> i32 { 42 }' > "$GOLDEN_TESTS/support.blood"
probe import 0 'Passed: 2' "${run[@]}"
printf '%s\n' 'pub fn answer() -> i32 { 41 }' > "$GOLDEN_TESTS/support.blood"
probe dependency 1 'Run fail: 1' "${run[@]}"
mkdir "$scratch/negative"
export GOLDEN_TESTS="$scratch/negative"
printf '%s\n' '// COMPILE_FAIL: intentional error' '// EXPECT: type mismatch' 'fn main() -> i32 { let x: i32 = false; x }' > "$GOLDEN_TESTS/t06_err_example.blood"
probe diagnostic 0 'Passed: 1' "${run[@]}"
printf '%s\n' '// COMPILE_FAIL: intentional error' '// EXPECT: impossible diagnostic text' 'fn main() -> i32 { let x: i32 = false; x }' > "$GOLDEN_TESTS/t06_err_example.blood"
probe mismatch 1 'Compile fail: 1' "${run[@]}"
printf '%s\n' '// COMPILE_FAIL: no message expectation' 'fn main() -> i32 { 0 }' > "$GOLDEN_TESTS/t06_err_example.blood"
probe nodiagnostic 1 'Compile fail: 1' ./build_selfhost.sh test golden /usr/bin/false -q --force
probe noncompiler 1 'Compile fail: 1' ./build_selfhost.sh test golden /usr/bin/true -q --force
# Bind hashing and invocation to the same executable even for a bare path.
cp -- "$compiler" local-driver
cp "$root/tests/golden/t00_arithmetic.blood" "$GOLDEN_TESTS/t06_err_example.blood"
probe local-name 0 'Passed: 1' ./build_selfhost.sh test golden local-driver -q
probe local-cache 0 '(cached: 1)' ./build_selfhost.sh test golden local-driver -q
chmod -x local-driver
probe not-executable 1 'not executable' ./build_selfhost.sh test golden local-driver -q
# A nonzero backend exit cannot stand in for a language diagnostic.
printf '%s\n' '// COMPILE_FAIL: no message expectation' 'fn main() -> i32 { 0 }' > "$GOLDEN_TESTS/t06_err_example.blood"
printf '%s\n' '#!/usr/bin/env bash' 'printf "clang: error: synthetic backend error\\n" >&2; exit 1' > bad-tool
chmod +x bad-tool
probe backend 1 'Compile fail: 1' ./build_selfhost.sh test golden "$PWD/bad-tool" -q --force
# A process exit with a signal status and no Blood panic message fails.
printf '%s\n' '// EXPECT_EXIT: nonzero' 'fn main() -> i32 { 136 }' > "$GOLDEN_TESTS/t06_err_example.blood"
probe signal-status 1 'Run fail: 1' "${run[@]}" --force
# A forced cold pass must not erase an unrelated home or repository cache.
mkdir -p "$HOME/.blood/cache" "$scratch/other/.blood-cache"
touch "$HOME/.blood/cache/keep" "$scratch/other/.blood-cache/keep"
probe clean 0 'Caches removed' ./build_selfhost.sh clean-cache
[[ -f $HOME/.blood/cache/keep && -f $scratch/other/.blood-cache/keep ]] || { printf 'FAIL cache scope\n'; failures=$((failures+1)); }
mkdir "$scratch/empty"
probe empty 1 'No golden tests' env GOLDEN_TESTS="$scratch/empty" "${run[@]}"
(( failures == 0 ))
