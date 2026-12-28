#!/usr/bin/env bash
# Check file-local import diagnostics on both driver paths, including the build AST region.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
compiler=$(realpath "${1:-$root/src/selfhost/build/first_gen}")
[[ -x $compiler ]] || { printf 'missing compiler: %s\n' "$compiler" >&2; exit 2; }
command -v jq >/dev/null
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export BLOOD_STDLIB_PATH="$root/stdlib" BLOOD_CACHE="$work/cache"
export BLOOD_RUST_RUNTIME="${BLOOD_RUST_RUNTIME:-$root/bootstrap/libblood_runtime_blood.a}"
failed=0

run() {
    status=0
    "$compiler" "$@" >"$work/out" 2>"$work/err" || status=$?
}

fail() {
    printf 'FAIL %s (exit %s)\n%s\n%s\n' "$1" "$status" "$(<"$work/out")" "$(<"$work/err")" >&2
    failed=1
}

# One expected single-line primary span, in diagnostic order. Also check the
# actual source excerpt and caret range, including the zero-width EOF case.
expect() {
    local file=$1 code=$2 phase=$3 start=$4 end=$5 line=$6 col=$7 stop=$8 msg=$9 note=${10:-} i
    local -a lines
    mapfile -t lines <"$file"
    jq -nc --arg file "$file" --arg code "$code" --arg phase "$phase" --arg msg "$msg" \
        --argjson span "[$start,$end,$line,$col,$line,$stop]" --arg note "$note" \
        '[$file,$code,$phase,$msg,$span,[$note | select(length > 0)]]' >>"$work/want"
    {
        if [[ -s $work/text ]]; then printf '\n'; fi
        printf 'error[%s]: %s\n  --> %s:%s:%s\n   |\n%2d | %s\n' "$code" "$msg" "$file" "$line" "$col" "$line" "${lines[line-1]}"
        printf '   | %*s^' "$((col-1))" ''
        for ((i=col+1; i<stop; i++)); do printf '^'; done
        printf '\n'
        if [[ -n $note ]]; then printf '  = note: %s\n' "$note"; fi
        printf '  = phase: %s\n' "$phase"
    } >>"$work/text"
}

reject() {
    local name=$1 file=$2 cmd actual
    run check --json "$file"
    if [[ $status != 1 || -s $work/err ]] || ! jq -es --slurpfile want "$work/want" '
        length == 1 and (.[0] | .success == false and
          all(.diagnostics[]; .level == "error" and .rendered == ("error[" + .code + "]: " + .message) and
            (.spans | length == 1) and .spans[0].is_primary == true and .file == .spans[0].file and
            any(.children[]; .level == "help" and (.message | length > 0))) and
          [.diagnostics[] | [.file,.code,.phase,.message,
            (.spans[0] | [.byte_start,.byte_end,.line_start,.column_start,.line_end,.column_end]),
            [.children[] | select(.level == "note").message]]] == $want)' "$work/out" >/dev/null; then
        fail "$name json"
    else printf 'PASS %s json\n' "$name"; fi
    for cmd in check build; do
        if [[ $cmd == check ]]; then
            run check --no-color "$file"
        else
            run build "$file" --no-color --no-cache --no-parallel --build-dir "$work/build" -o "$work/$name.ll"
        fi
        # Discard progress lines only, not any preceding errors.
        actual=$(<"$work/err")
        if [[ $status == 1 && ! -s $work/out && ! -e $work/$name && $actual == *$'\nerror['* &&
              "error[${actual#*error\[}" == "$(<"$work/text")" ]]; then
            printf 'PASS %s %s\n' "$name" "$cmd"
        else fail "$name $cmd"; fi
    done
    rm -f "$work/want" "$work/text"
}

printf 'mod helper;\nfn main() -> i32 { 0 }\n' >"$work/main.blood"
printf '// helper\n\nmod missing;\n' >"$work/helper.blood"
for src in helper main; do
    expect "$work/helper.blood" E0229 lower 11 23 3 1 13 "failed to load module 'missing': File not found: $work/missing.blood"
    reject "missing-$src" "$work/$src.blood"
done
printf '// helper\npub fn broken() -> i32 {\n    let n: i32 = ;\n    0\n}\n' >"$work/helper.blood"
for src in helper main; do
    expect "$work/helper.blood" E0110 parse 52 53 3 18 19 'expected expression, found `;`'
    reject "syntax-$src" "$work/$src.blood"
done

# A child, a failed parse, its parent and finally the root. Do not give the
# parent the child's postorder index or leave the root in an imported file.
mkdir "$work/pkg"
printf 'mod pkg;\nmod absent;\nfn main() -> i32 { 0 }\n' >"$work/main.blood"
printf 'mod leaf;\nmod broken;\nmod missing;\n' >"$work/pkg/mod.blood"
printf '// leaf\nmod gone;\n' >"$work/pkg/leaf.blood"
printf 'pub fn incomplete() -> i32 {\n    let y: i32 =' >"$work/pkg/broken.blood"
expect "$work/pkg/broken.blood" E0101 parse 45 45 2 17 17 'expected expression, found end of file' 'unexpected end of file'
reject eof "$work/pkg/broken.blood"
expect "$work/pkg/leaf.blood" E0229 lower 8 17 2 1 10 "failed to load module 'gone': File not found: $work/pkg/gone.blood"
expect "$work/pkg/broken.blood" E0101 parse 45 45 2 17 17 'expected expression, found end of file' 'unexpected end of file'
expect "$work/pkg/mod.blood" E0229 lower 22 34 3 1 13 "failed to load module 'missing': File not found: $work/pkg/missing.blood"
expect "$work/main.blood" E0229 lower 9 20 2 1 12 "failed to load module 'absent': File not found: $work/absent.blood"
reject mixed "$work/main.blood"

# Later phases already know the loaded module index (issue #7).
golden="$root/tests/golden/t06_err_module_diag_file"
expect "${golden}_lower_lib.blood" E0229 lower 348 367 9 18 37 'undefined name'
reject lower "${golden}_lower.blood"
expect "${golden}_arity_lib.blood" E0211 typecheck 387 393 11 5 11 'wrong number of arguments' 'expected 2 argument(s), found 1'
reject arity "${golden}_arity.blood"

printf 'mod pkg;\nfn main() -> i32 { println_int(pkg.answer()); 0 }\n' >"$work/main.blood"
printf 'mod leaf;\npub fn answer() -> i32 { leaf.value() + 2 }\n' >"$work/pkg/mod.blood"
printf 'pub fn value() -> i32 { 40 }\n' >"$work/pkg/leaf.blood"
run check --json "$work/main.blood"
[[ $status == 0 && ! -s $work/err ]] && jq -es '. == [{success:true,diagnostics:[]}]' "$work/out" >/dev/null || fail 'valid json'
run check --no-color "$work/main.blood"
[[ $status == 0 && $(<"$work/out") == 'success: Check passed' ]] || fail 'valid check'
run build "$work/main.blood" --no-cache --no-parallel --build-dir "$work/build" -o "$work/valid.ll"
if [[ $status == 0 ]] && result=$("$work/valid") && [[ $result == 42 ]]; then
    printf 'PASS valid build and run\n'
else fail 'valid build and run'; fi
exit "$failed"
