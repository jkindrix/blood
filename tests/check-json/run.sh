#!/usr/bin/env bash
# Run from the repository root: bash tests/check-json/run.sh path/to/blood
set -eu
compiler=${1:?pass the selfhost compiler executable}
[[ -x $compiler ]] || { printf 'Not executable: %s\n' "$compiler" >&2; exit 2; }
command -v jq >/dev/null
work=$(mktemp -d)
trap 'rm -f "$work/out" "$work/err"; rmdir "$work"' EXIT
failed=0

run() {
    status=0
    "$compiler" "$@" >"$work/out" 2>"$work/err" || status=$?
}

fail() {
    printf 'FAIL %s (exit %s)\n' "$1" "$status" >&2
    failed=1
}

# Slurp to reject extra JSON values, not just non-JSON banners. Validate the
# common schema as well as each case's exact compiler facts.
json() {
    local name=$1 expected=$2 assertion=$3
    shift 3
    run check "$@"
    if ! jq -es --arg path "${!#}" --argjson exit "$expected" '
        def location: .spans[0] | [.byte_start,.byte_end,.line_start,.column_start,.line_end,.column_end];
        def notes: [.children[] | select(.level == "note").message];
        def help: any(.children[]; .level == "help" and (.message | length > 0));
        length == 1 and (.[0] |
          .success == ($exit == 0) and (.diagnostics | type == "array") and
          (.success == (all(.diagnostics[]; .level != "error"))) and
          all(.diagnostics[];
            (.level == "error" or .level == "warning") and
            (.code | type == "string" and length > 0) and
            (.message | type == "string" and length > 0) and
            (.rendered | type == "string" and length > 0) and
            (.children | type == "array") and (.spans | type == "array") and
            all(.children[]; (.level == "note" or .level == "help") and .spans == []) and
            (.file as $file | all(.spans[]; .file == $file and .is_primary == true and
              has("suggested_replacement") and .suggested_replacement == null))) and
          ('"$assertion"'))' "$work/out" >/dev/null || [[ $status != "$expected" || -s $work/err ]]; then
        fail "$name"
    else
        printf 'PASS %s\n' "$name"
    fi
}

good=tests/golden/t00_arithmetic.blood
bad=tests/golden/t06_err_type_mismatch.blood
no_main=tests/golden/t06_err_no_main.blood
run check "$good"
[[ $status == 0 && $(<"$work/out") == 'success: Check passed' && $(<"$work/err") == '  Checking... done' ]] || fail text-success
run check "$bad"
[[ $status == 1 && ! -s $work/out && $(<"$work/err") == *'error[E0201]: type mismatch'*'5:18'*'found `bool`'* ]] || fail text-error
run check "$no_main"
[[ $status == 1 && ! -s $work/out && $(<"$work/err") == *'error: E0221: main function not found'* ]] || fail text-no-main
run help
[[ $status == 0 && $(<"$work/out") == *'--json'* ]] || fail help
for command in version build run test; do
    run "$command" --json
    [[ $status == 1 && ! -s $work/out && $(<"$work/err") == *'--json'*'check'* ]] || fail "reject $command --json"
done
run --json check "$good"
[[ $status == 1 && ! -s $work/out && $(<"$work/err") == *'--json'*'check'* ]] || fail misplaced-option

json valid 0 '.diagnostics == []' --json "$good"
json timings 0 '.diagnostics == []' "$good" --timings --json
json parse 1 '.diagnostics | length == 1 and (.[0] | .code == "E0109" and .phase == "parse" and
    .file == $path and location == [174,175,5,12,5,13] and help)' --json tests/golden/t06_err_expected_type.blood
json eof 1 '.diagnostics[0] | .code == "E0101" and location == [186,186,5,17,5,17] and
    notes == ["unexpected end of file"]' --json tests/golden/t06_err_unexpected_eof.blood
json type 1 '.diagnostics | length == 1 and (.[0] | .code == "E0201" and .phase == "typecheck" and
    .message == "type mismatch" and .file == $path and location == [163,167,5,18,5,22] and
    notes == ["expected `i32`","found `bool`"] and help)' --json "$bad"
json no-main 1 '.diagnostics[0] | .code == "E0221" and .file == $path and .spans == []' --json "$no_main"
json imported 1 '.diagnostics[0] | .code == "E0201" and .level == "error" and
    .file == "tests/golden/t06_err_module_diag_file_typeck_lib.blood" and location == [577,578,19,29,19,30]' \
    --json tests/golden/t06_err_module_diag_file_typeck.blood
# Imported function bodies currently warn. Follow the checker's classification
# (not the E prefix) if the same diagnostic becomes a hard error.
run check tests/check-json/import.blood
level=warning
if [[ $status == 1 ]]; then level=error; fi
[[ $(<"$work/err") == *"$level[E0201]"*'helper.blood:2:18'* ]] || fail imported-text
json imported-body "$status" '.diagnostics[0] | .level == "'"$level"'" and .code == "E0201" and
    .file == "tests/check-json/helper.blood" and location == [41,46,2,18,2,23]' --json tests/check-json/import.blood
json multiple 1 '.diagnostics | map(.code) == ["E0201","E0211"] and
    map(location) == [[103,107,4,43,4,47],[113,134,5,5,7,6]] and (.[1] | help)' --json tests/check-json/multiple.blood
json missing 1 '.diagnostics[0] | .code == "E_INPUT" and .file == $path and .spans == [] and
    .message == ("File not found: " + $path)' --json $'tests/check-json/é雪🌟"\\\t\r\n\b\f\001\037.blood'
json no-argument 1 '.diagnostics[0] | .code == "E_INPUT" and .file == null and .spans == [] and
    .message == "No source file specified"' --json
exit "$failed"
