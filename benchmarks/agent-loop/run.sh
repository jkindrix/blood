#!/usr/bin/env bash
# Usage: run.sh BASE CANDIDATE RUNTIME.a NEW_OUTPUT_DIR [--smoke]
set -euo pipefail
export LC_ALL=C GOTOOLCHAIN=local GOPROXY=off GOMAXPROCS=2 GOENV=off GOWORK=off GOFLAGS=

fail() { printf '%s\n' "$*" >&2; exit 1; }
bounded() { timeout --kill-after=1s 120s "$@"; }
profile=bench trials=12
if [[ $# == 5 && $5 == --smoke ]]; then
    profile=smoke trials=6
elif [[ $# != 4 ]]; then
    fail "usage: $0 BASE CANDIDATE RUNTIME.a NEW_OUTPUT_DIR [--smoke]"
fi
src=$(cd -- "$(dirname -- "$0")" && pwd -P)
base=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
runtime=$(realpath -e -- "$3")
out=$(realpath -m -- "$4")
[[ -x $base && -f $base && -x $candidate && -f $candidate ]] || fail 'Expected two executable Blood compilers'
[[ -f $runtime && -s $runtime && -r $runtime ]] || fail 'Expected a readable Blood runtime archive'
CC=${CC:-clang-18} CXX=${CXX:-clang++-18} RUSTC=${RUSTC:-rustc} GO=${GO:-go}
export CLANG=${CLANG:-clang-18} LLC=${LLC:-llc-18}
export BLOOD_RUST_RUNTIME=$runtime BLOOD_STDLIB_PATH=${BLOOD_STDLIB_PATH:-$src/../../stdlib}
export BLOOD_BUILD_DIR=${BLOOD_BUILD_DIR:-$out/build} GOCACHE=${GOCACHE:-$out/go-cache}
# The selfhost driver interpolates these paths into its backend shell commands.
for path in "$out" "$runtime" "$BLOOD_BUILD_DIR" "$BLOOD_STDLIB_PATH" "$CLANG" "$LLC"; do
    [[ $path =~ ^[a-zA-Z0-9_./+-]+$ ]] || fail "Use simple paths without shell metacharacters: $path"
done
# The selfhost creates this directory even with --no-cache.
export BLOOD_CACHE="$out/blood-cache"
mkdir -- "$out"  # Never reuse binaries or publish stale samples.
printf 'Building %s profile; commands, versions and diagnostics: %s/build.log\n' "$profile" "$out"
(
    set -x
    date -u
    uname -srm
    [[ $(uname -sm) == 'Linux x86_64' && $(getconf LONG_BIT) == 64 && $(getconf GNU_LIBC_VERSION) == glibc\ * ]] ||
        fail 'Requires x86-64 Linux with glibc'
    printf 'profile=%s trials=%s warmups=1 GOMAXPROCS=%s\n' "$profile" "$trials" "$GOMAXPROCS"
    printf 'runtime=%s stdlib=%s build_dir=%s cache=%s\n' "$runtime" "$BLOOD_STDLIB_PATH" "$BLOOD_BUILD_DIR" "$BLOOD_CACHE"
    sha256sum -- "$base" "$candidate" "$runtime" "$src"/workload.{blood,c,cpp,rs,go} \
        "$src"/{cases.txt,oracle.cpp,measure.c,run.sh} | tee "$out/inputs.sha256"
    "$base" version
    "$candidate" version
    "$LLC" --version | tee "$out/llc.version"
    "$CLANG" --version
    "$CC" --version
    "$CXX" --version
    "$RUSTC" -Vv | tee "$out/rustc.version"
    "$GO" version

    # Blood emits x86_64-unknown-linux-gnu regardless of the host.
    gnu='x86_64(-[[:alnum:]_]+)?-linux-gnu'
    grep -Eq "^[[:space:]]*Default target: $gnu$" "$out/llc.version" || fail 'Expected x86-64 Linux GNU llc'
    for driver in "$CLANG" "$CC" "$CXX"; do
        target=$("$driver" -dumpmachine)
        [[ $target =~ ^$gnu$ ]] || fail "Expected x86-64 Linux GNU target for $driver, got $target"
    done
    grep -Fx 'host: x86_64-unknown-linux-gnu' "$out/rustc.version" || fail 'Expected x86-64 Linux GNU rustc'
    [[ $("$GO" env GOOS GOARCH GOAMD64) == $'linux\namd64\nv1' ]] || fail 'Expected Go linux/amd64 v1'

    flags=(build "$src/workload.blood" --no-cache --no-parallel --release -O3)
    "$base" "${flags[@]}" -o "$out/base.ll"
    "$candidate" "${flags[@]}" -o "$out/candidate.ll"
    for ir in "$out/base.ll" "$out/candidate.ll"; do
        grep -Fx 'target triple = "x86_64-unknown-linux-gnu"' "$ir" || fail "Unexpected target in $ir"
    done
    "$CC" -std=c17 -O3 -s -Wall -Wextra "$src/workload.c" -o "$out/c"
    "$CXX" -std=c++17 -O3 -s -Wall -Wextra "$src/workload.cpp" -o "$out/cpp"
    "$RUSTC" --edition=2021 -C opt-level=3 -C strip=symbols "$src/workload.rs" -o "$out/rust"
    "$GO" build -buildvcs=false -trimpath -ldflags='-s -w' -o "$out/go" "$src/workload.go"
    "$GO" version -m "$out/go"
    "$CC" -std=c17 -O2 -Wall -Wextra "$src/measure.c" -o "$out/measure"
    "$CXX" -std=c++17 -O2 -Wall -Wextra "$src/oracle.cpp" -o "$out/oracle"
) >"$out/build.log" 2>&1

# Generate from the required inputs, not from the file under test: missing
# edge cases, duplicate rows and stale answers must all fail, even in smoke.
{
    printf 'check sort %s\n' '1 1' '9 1' '9 999999999' '20 17' '21 17' '1024 17' '1025 17'
    printf 'check queue %s\n' '1 1' '9 1' '9 999999999' '43 17' '48 17' '1024 17' '1025 17'
    printf '%s\n' 'smoke sort 32771 314159' 'smoke queue 262147 271828' \
        'bench sort 4194341 314159' 'bench queue 50331648 271828'
} | bounded "$out/oracle" >"$out/oracle.txt" 2>"$out/oracle.stderr" ||
    fail "Oracle failed (exit $?); see $out/oracle.stderr"
[[ ! -s $out/oracle.stderr ]] || fail "Unexpected oracle diagnostics: $out/oracle.stderr"
diff -u "$src/cases.txt" "$out/oracle.txt" | tee "$out/oracle.diff" || fail "Fixture mismatch: $out/oracle.diff"

# Compare bytes (including final LF), stderr and status, even on measured runs.
verified=0
verify() {
    local status=$1 stdout=$2 stderr=$3 rc=0
    shift 3
    bounded "$@" >"$out/stdout" 2>"$out/stderr" || rc=$?
    if ((rc != status)) || ! diff -u "$out/$stdout" "$out/stdout" || ! diff -u "$out/$stderr" "$out/stderr"; then
        {
            printf 'Mismatch: '
            printf '%q ' "$@"
            printf '(exit %d, expected %d)\n' "$rc" "$status"
            printf 'In %s: compare stdout with %s and stderr with %s\n' "$out" "$stdout" "$stderr"
        } | tee "$out/failure.log" >&2
        exit 1
    fi
    verified=$((verified + 1))
}

impls=(base candidate c cpp rust go)
declare -A sizes counts seeds
: >"$out/empty"
printf 'usage: workload {sort|queue} count seed\n' >"$out/usage"
reject() { verify 2 empty usage "$out/$impl" "$@"; }
for impl in "${impls[@]}"; do
    sizes[$impl]=$(stat -c %s "$out/$impl")
    reject
    reject other 1 1
    reject sort 1
    reject queue 1 2 3
    for bad in '' 0 01 -1 +2 '3 ' 4x 1000000000 $'\xff'; do
        reject sort "$bad" 1
        reject queue 1 "$bad"
    done
done
while read -r group task n seed a b c extra; do
    [[ $group =~ ^(check|smoke|bench)$ && $task =~ ^(sort|queue)$ && $c && ! $extra ]] || fail 'Invalid fixture'
    if [[ $group == bench && $profile == smoke ]]; then continue; fi
    printf '%s\n' "$a" "$b" "$c" >"$out/$group-$task.expected"
    for impl in "${impls[@]}"; do
        verify 0 "$group-$task.expected" empty "$out/$impl" "$task" "$n" "$seed"
    done
    if [[ $group == "$profile" ]]; then
        [[ ! ${counts[$task]+set} ]] || fail "Duplicate $profile $task fixture"
        counts[$task]=$n seeds[$task]=$seed
    fi
done <"$out/oracle.txt"
[[ ${counts[sort]:-} && ${counts[queue]:-} ]] || fail 'Missing timed fixture'
printf '%d preflight checks passed. One warmup, then %d interleaved %s trials.\n' "$verified" "$trials" "$profile"

printf 'task\tcount\tseed\ttrial\timpl\tbytes\twall_ns\tuser_us\tsys_us\tpeak_rss_kib\n' >"$out/samples.part"
# Williams design: successive differences modulo six are 1,4,3,2,5.
# Shifting this row balances both positions and ordered neighbours per task.
order=(0 1 5 2 4 3)
(( ${#impls[@]} == ${#order[@]} && trials % ${#order[@]} == 0 )) || fail 'Incomplete trial block'
for ((trial = 0; trial <= trials; trial++)); do
    for task in sort queue; do
        for offset in "${order[@]}"; do
            impl=${impls[(trial + offset) % ${#impls[@]}]}
            args=("$out/$impl" "$task" "${counts[$task]}" "${seeds[$task]}")
            if ((trial == 0)); then
                verify 0 "$profile-$task.expected" empty "${args[@]}"
            else
                verify 0 "$profile-$task.expected" empty "$out/measure" "${args[@]}" 3>"$out/metrics"
                IFS= read -r sample <"$out/metrics"
                printf '%s\t%s\t%s\t%d\t%s\t%s\t%s\n' "$task" "${counts[$task]}" "${seeds[$task]}" \
                    "$trial" "$impl" "${sizes[$impl]}" "$sample" >>"$out/samples.part"
            fi
        done
    done
done
sha256sum --quiet --check "$out/inputs.sha256"
mv -- "$out/samples.part" "$out/samples.tsv"
printf 'Raw samples: %s/samples.tsv\n' "$out"
