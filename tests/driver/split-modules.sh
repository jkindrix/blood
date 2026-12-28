#!/usr/bin/env bash
# Verify the driver with the real frontend, LLVM and linker, not a mocked exit code.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
compiler=$(realpath "${1:-$root/src/selfhost/build/first_gen}")
[[ -x $compiler ]] || { printf 'missing compiler: %s\n' "$compiler" >&2; exit 2; }
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp" BLOOD_CACHE="$tmp/cache" BLOOD_STDLIB_PATH="$root/stdlib"
export BLOOD_RUST_RUNTIME="${BLOOD_RUST_RUNTIME:-$root/bootstrap/libblood_runtime_blood.a}"
export REAL_LLC=$(command -v "${LLC:-llc-18}")
export TRACE="$tmp/log" LOCK="$tmp/lock"
cd "$tmp"
cp "$root/tests/golden/"{t00_arithmetic,t05_external_module,t05_external_module_helper}.blood .
# A test-only wrapper proves serialization, counts inputs and delegates to the real tool.
cat > llc-observe <<'SH'
#!/usr/bin/env bash
set -eu
exec 9>"$LOCK"
if ! flock -n 9; then printf 'OVERLAP\n' >> "$TRACE"; exit 71; fi
printf '%s\n' "$1" >> "$TRACE"
exec "$REAL_LLC" "$@"
SH
chmod +x llc-observe
export LLC="$tmp/llc-observe"
failed=0
check() {
    local label=$1 want=$2 dir=$3 src=$4 actual
    shift 4
    : > "$TRACE"
    if "$compiler" build "$src.blood" --split-modules --no-parallel --build-dir "$dir" -o "$dir/output.ll" "$@" >"$tmp/stdout" 2>"$tmp/stderr" &&
       actual=$("$dir/output") && [[ $actual == "$want" ]] && ! grep -q OVERLAP "$TRACE"; then
        printf 'ok %s (llc calls: %s)\n' "$label" "$(wc -l < "$TRACE")"
    else
        printf 'FAIL %s\n' "$label" >&2; cat "$tmp/stderr" "$TRACE" >&2; failed=$((failed+1))
    fi
}
expected=$'42\n10\n56\n7\n3\n-5'
check one "$expected" single t00_arithmetic --no-cache
check two 42 multi t05_external_module --no-cache
check reuse "$expected" multi t00_arithmetic --no-cache
check quoted 42 "agent's work" t05_external_module --no-cache
check cold 42 cached t05_external_module
check warm 42 cached t05_external_module
check other_dir 42 elsewhere t05_external_module
# A rejected backend must never lead to a successful build or a linked output.
if LLC=/usr/bin/false "$compiler" build t05_external_module.blood --no-cache --no-parallel --split-modules --build-dir failed -o failed/out.ll >"$tmp/stdout" 2>"$tmp/stderr" || [[ -e failed/out ]]; then
    printf 'FAIL backend rejection\n' >&2; failed=$((failed+1))
else printf 'ok backend rejection\n'; fi
(( failed == 0 ))
