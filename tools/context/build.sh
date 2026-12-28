#!/usr/bin/env bash
# The selfhost resolves `mod` next to the input file. Stage just the lexer
# dependencies there, without copying sources into the compiler or the tool.
set -euo pipefail
if [[ $# != 2 || $2 != *.ll ]]; then
    printf 'usage: bash tools/context/build.sh COMPILER OUTPUT.ll\n' >&2
    exit 2
fi
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
ln -s "$PWD"/src/selfhost/{common,token,lexer}.blood "$stage/"
ln -s "$PWD"/tools/context/{input,context}.blood "$stage/"
"$1" build "$stage/context.blood" --no-cache --no-parallel -o "$2"
