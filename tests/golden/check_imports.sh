#!/usr/bin/env bash
# Usage: tests/golden/check_imports.sh src/selfhost/build/first_gen
# Unlike the general golden runner, require both paths to fail in typeck,
# with the imported file's diagnostics, not a warning or a later build error.
set -euo pipefail
compiler=${1:?pass a selfhost compiler path}
golden=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export BLOOD_BUILD_DIR="$tmp/build"
failed=0

reject() {
    local mode=$1 name=$2 rc=0 log line
    local out="$tmp/$name"
    local flags=()
    if [[ $mode == build ]]; then
        flags=(--no-cache --no-parallel -o "$out.ll")
    fi
    log=$("$compiler" "$mode" "$golden/$name.blood" "${flags[@]}" 2>&1) || rc=$?
    if [[ $rc != 1 || $log != *'error[E'* || $log == *'warning[E'* || $log != *'phase: typecheck'* || -e $out || -e $out.ll ]]; then
        printf 'FAIL %s %s (exit %s)\n%s\n' "$mode" "$name" "$rc" "$log" >&2
        failed=1
        return
    fi
    while IFS= read -r line; do
        if [[ $line == '// EXPECT: '* && $log != *"${line#// EXPECT: }"* ]]; then
            printf 'FAIL %s %s: %s\n%s\n' "$mode" "$name" "$line" "$log" >&2
            failed=1
            return
        fi
    done < "$golden/$name.blood"
    printf 'PASS %s %s\n' "$mode" "$name"
}

for mode in check build; do
    reject "$mode" t06_err_import_assignment
    reject "$mode" t06_err_import_let
    reject "$mode" t06_err_import_indirect
    reject "$mode" t06_err_module_diag_file_arity
    reject "$mode" t06_err_module_diag_file_typeck
done

src="$golden/t05_import_checked.blood"
"$compiler" check "$src"
"$compiler" build "$src" --no-cache --no-parallel -o "$tmp/out.ll"
actual=$("$tmp/out")
if [[ $actual != 42 ]]; then
    printf 'FAIL t05_import_checked: expected 42, got %s\n' "$actual" >&2
    exit 1
fi
printf 'PASS t05_import_checked\n'
# Cover the one backward-compatibility warning independently of error notes.
printf 'mod shift;\nfn main() -> i32 { 0 }\n' > "$tmp/main.blood"
shift_test() {
    local name=$1 want=$2 text=$3 mode rc log
    printf '%s\n' "$text" > "$tmp/shift.blood"
    for mode in check build; do
        rc=0
        log=$("$compiler" "$mode" "$tmp/main.blood" --no-cache --no-parallel 2>&1) || rc=$?
        if [[ $rc != "$want" || $log != *'shift.blood:1:'* ]] ||
           { [[ $want == 1 ]] && [[ $log != *'error[E0201]'* || $log == *'warning[E0201]'* ]]; } ||
           { [[ $want == 0 ]] && [[ $log != *'warning[E0201]'* ]]; }; then
            printf 'FAIL %s %s (exit %s)\n%s\n' "$name" "$mode" "$rc" "$log" >&2; failed=1
        else printf 'PASS %s %s\n' "$name" "$mode"; fi
    done
}
shift_test narrow 0 'pub fn f(a: u64, b: u32) -> u64 { a >> b }'
shift_test usize 1 'pub fn f(a: u64, b: usize) -> u64 { a >> b }'
shift_test wider 1 'pub fn f(a: u32, b: u64) -> u32 { a << b }'
shift_test signed 1 'pub fn f(a: u64, b: i32) -> u64 { a >> b }'
shift_test add 1 'pub fn f(a: u64, b: u32) -> u64 { a + b }'
shift_test method 1 'pub struct C { x: u64 } impl C { pub fn f(self: &C, b: u32) -> u64 { self.x >> b } }'
shift_test compound 1 'pub fn f(b: u32) -> u64 { let mut a = 16u64; a >>= b; a }'
exit "$failed"
