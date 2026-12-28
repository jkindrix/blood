#!/usr/bin/env bash
# Compare selfhost compiler feedback, not the runtime of the linked program.
set -euo pipefail
export LC_ALL=C
ulimit -c 0
fail() { printf '%s\n' "$*" >&2; exit 1; }
profile=bench rounds=12
if [[ $# == 5 && $5 == --smoke ]]; then
    profile=smoke rounds=2
elif [[ $# != 4 ]]; then
    fail "usage: $0 BASE CANDIDATE RUNTIME NEW_DIR [--smoke]"
fi
[[ $BASH_VERSINFO -ge 5 && -x /usr/bin/time ]] || fail 'Requires Bash 5+ and GNU time'
src=$(cd -- "$(dirname -- "$0")" && pwd -P)
base=$(realpath -e -- "$1")
candidate=$(realpath -e -- "$2")
runtime=$(realpath -e -- "$3")
out=$(realpath -m -- "$4")
[[ -f $base && -x $base && -f $candidate && -x $candidate ]] || fail 'Expected two executable compilers'
[[ -f $runtime && -s $runtime && -r $runtime ]] || fail 'Expected a readable runtime archive'
export BLOOD_RUST_RUNTIME=$runtime BLOOD_STDLIB_PATH="$src/../../stdlib"
LLC=$(type -P -- "${LLC:-llc-18}") || fail 'Cannot find llc-18; check PATH or LLC'
CLANG=$(type -P -- "${CLANG:-clang-18}") || fail 'Cannot find clang-18; check PATH or CLANG'
export LLC CLANG
# Older drivers interpolate backend paths into shell commands.
for path in "$out" "$runtime" "$BLOOD_STDLIB_PATH" "$LLC" "$CLANG"; do
    [[ $path =~ ^/[a-zA-Z0-9_./+-]+$ ]] || fail "Use simple absolute paths: $path"
done
mkdir -- "$4"  # Never reuse prior results or build state.
inputs=("$base" "$candidate" "$runtime" "$LLC" "$CLANG" "$src"/{run.sh,main.blood,packing.blood,settings.blood})
cksum -- "${inputs[@]}" >"$out/inputs.cksum"
{
    date -u
    uname -srm
    printf 'profile=%s rounds=%d warmups=1 bash=%s\n' "$profile" "$rounds" "$BASH_VERSION"
    "$LLC" --version
    "$CLANG" --version
} >"$out/tools.log"
printf '7\n15\n' >"$out/initial.expected"
printf '5\n11\n' >"$out/edited.expected"
printf 'round\tposition\tcompiler\tscenario\tstep\tstatus\tcompiler_exit\tprogram_exit\twall_us\tpeak_rss_kib\texe_bytes\n' >"$out/raw.tsv"

declare -A values invalid
cases=()
failed=0
sample() {
    local step=$1 rc=0 run=- status=ok wall=- rss=- bytes=- start end expected=initial
    local key=$scenario/$step
    if ((round == 0 && position == 1)) && [[ $step != reject ]]; then cases+=("$key"); fi
    if [[ ( $step == warm || $step == edit ) && $previous != ok ]]; then
        status=blocked rc=-
    else
        start=$EPOCHREALTIME
        timeout -k 1s 30s /usr/bin/time -q -o "$step.rss" -f '%M' "$compiler" "${args[@]}" \
            >"$step.stdout" 2>"$step.stderr" || rc=$?
        end=$EPOCHREALTIME
        if [[ $step == reject ]]; then
            # Accept the import-site and dependency-site parse diagnostics, not an arbitrary exit 1.
            if [[ $rc != 1 || -e build/app ]] || ! grep -Fq settings "$step.stderr" ||
                ! grep -Eq 'error\[E[0-9]+\]: (parse error|expected expression)' "$step.stderr"; then
                status=bad_rejection
            fi
        elif ((rc != 0)); then
            status=compiler_error
        elif [[ $step == check ]]; then
            if ! grep -Fxq 'success: Check passed' "$step.stdout"; then status=missing_check; fi
        elif [[ ! -f build/app || ! -x build/app ]]; then
            status=missing_exe
        else
            if [[ $step == edit ]]; then expected=edited; fi
            run=0
            timeout -k 1s 5s build/app >"$step.out" 2>"$step.err" || run=$?
            if [[ $run != 0 || -s $step.err ]]; then status=program_error
            elif ! cmp -s "$out/$expected.expected" "$step.out"; then status=wrong_stdout
            fi
        fi
    fi
    previous=$status
    if [[ $status != ok ]]; then
        printf '%s: %s (compiler=%s program=%s) in %s\n' "$key" "$status" "$rc" "$run" "$PWD" >&2
        invalid[$side,$scenario]=1
        # Older split drivers can fail the valid edit. Never compare that sequence.
        if [[ $side == base && $key == split/edit && ( $rc == 1 || $status == wrong_stdout ) ]]; then
            printf 'base_failed: excluding cached split results for both compilers\n' >&2
        else
            failed=1
        fi
    elif ((round > 0)) && [[ $step != reject ]]; then
        wall=$(( ${end/./} - ${start/./} ))
        read -r rss <"$step.rss"
        [[ $wall -gt 0 && $rss =~ ^[1-9][0-9]*$ ]] || fail "Invalid measurement in $PWD/$step"
        values[$side,$key,wall]+="$wall"$'\n'
        values[$side,$key,rss]+="$rss"$'\n'
        if [[ $step != check ]]; then
            bytes=$(stat -c %s build/app)
            values[$side,$key,bytes]+="$bytes"$'\n'
        fi
    fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$round" "$position" "$side" "$scenario" \
        "$step" "$status" "$rc" "$run" "$wall" "$rss" "$bytes" >>"$out/raw.tsv"
}

# Only the ordinary cold -> warm -> edit sequence shares a build and object cache.
project() {
    local scenario=$1 previous=ok
    local -a args=(build main.blood --no-parallel -o build/app.ll)
    mkdir -p -- "$out/$round/$side/$scenario"
    cd -- "$out/$round/$side/$scenario"
    mkdir home tmp build
    export HOME="$PWD/home" TMPDIR="$PWD/tmp" BLOOD_BUILD_DIR="$PWD/build" BLOOD_CACHE="$PWD/cache"
    cp -- "$src"/{main,packing,settings}.blood .
    if [[ $scenario == split* ]]; then args+=(--split-modules); fi
    if [[ $scenario == *-no-cache ]]; then
        args+=(--no-cache)
        sample build
        return
    elif [[ $scenario == check ]]; then
        args=(check main.blood)
        sample check
    else
        sample cold
        sample warm
        printf 'pub fn capacity() -> i32 { 9 }\n' >settings.blood
        sample edit
        # Keep the same output path and caches but make any newly linked stale result visible.
        if [[ -e build/app ]]; then mv build/app last-app; fi
    fi
    printf 'pub fn capacity() -> i32 { 9 + }\n' >settings.blood
    sample reject
}

for ((round=0; round<=rounds; round++)); do
    if ((round % 2)); then order=(base candidate); else order=(candidate base); fi
    position=0
    for side in "${order[@]}"; do
        position=$((position + 1))
        compiler=${!side}
        for group in check mono-no-cache mono split-no-cache split; do project "$group"; done
    done
done
cksum -- "${inputs[@]}" | cmp -s - "$out/inputs.cksum" || fail 'Inputs changed during run'

# Both profiles have even round counts. Preserve half units in the median.
statistics() {
    local -a sorted
    local sum median
    mapfile -t sorted < <(printf '%s' "${values[$side,$key,$1]}" | sort -n)
    ((${#sorted[@]} == rounds)) || fail "Incomplete measurements for $side/$key"
    sum=$((sorted[rounds/2 - 1] + sorted[rounds/2]))
    median=$((sum / 2))
    if ((sum % 2)); then median+=.5; fi
    printf '\t%s\t%s\t%s' "$median" "${sorted[0]}" "${sorted[-1]}"
}
{
    printf 'scenario\tstep\tcompiler\tpair_status\tpairs'
    for metric in wall_us peak_rss_kib exe_bytes; do printf '\t%s_median\t%s_min\t%s_max' "$metric" "$metric" "$metric"; done
    printf '\n'
    for key in "${cases[@]}"; do
        group=${key%/*}
        pair=ok
        if [[ ${invalid[base,$group]:-} && ${invalid[candidate,$group]:-} ]]; then pair=both_failed
        elif [[ ${invalid[base,$group]:-} ]]; then pair=base_failed
        elif [[ ${invalid[candidate,$group]:-} ]]; then pair=candidate_failed
        fi
        for side in base candidate; do
            printf '%s\t%s\t%s\t%s' "$group" "${key#*/}" "$side" "$pair"
            if [[ $pair == ok ]]; then
                printf '\t%d' "$rounds"
                statistics wall
                statistics rss
                if [[ $group == check ]]; then printf '\t-\t-\t-'; else statistics bytes; fi
            else
                printf '\t0\t-\t-\t-\t-\t-\t-\t-\t-\t-'
            fi
            printf '\n'
        done
    done
} >"$out/summary.part"
mv -- "$out/summary.part" "$out/summary.tsv"
printf '%s: %s/raw.tsv and %s/summary.tsv\n' "$profile" "$out" "$out"
exit "$failed"
