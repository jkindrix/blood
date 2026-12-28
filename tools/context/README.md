# Blood context query

Read one source file as an outline or look up an exact symbol. The executable
uses `src/selfhost/lexer.blood` and a delimiter-aware declaration walker, not a
regular expression or the full compiler. It never loads other modules, expands
macros, type-checks, builds or runs the file being queried.

## Build and use

Run from the repository root on Linux x86-64. Set `reference` to a built
**jkindrix/blood** selfhost compiler (for example
`reference="$PWD/src/selfhost/build/first_gen"`), with LLVM 18 on PATH. Use a
private, writable absolute `TMPDIR`. The build driver temporarily links the
lexer, token and common sources next to the tool for sibling `mod` resolution.
Only Bash and the compiler toolchain are needed to build; queries use the
resulting executable directly.

```sh
export BLOOD_RUST_RUNTIME="$PWD/bootstrap/libblood_runtime_blood.a"
export BLOOD_STDLIB_PATH="$PWD/stdlib"
bash tools/context/build.sh "$reference" "$TMPDIR/out.ll"
bash tools/context/tests/check.sh "$TMPDIR/out"

"$TMPDIR/out" src/selfhost/parser.blood
"$TMPDIR/out" src/selfhost/parser.blood parse_file
"$TMPDIR/out" src/selfhost/lexer.blood Lexer.next_token
"$TMPDIR/out" tests/golden/t05_effect_cross_module_lib.blood do_work
```

A bare name matches every declaration with that leaf name, including overloads.
A dotted name matches the exact file-local path through inline modules, traits,
implementation types or effects. Do not prefix it with the file's `module` name.
An `impl` keeps the target's written path, without type arguments. For example,
in `src/selfhost/codegen_emit.blood` use `codegen_ctx.CodegenCtx.emit_fn_header`
or `emit_fn_header`, not the partial path `CodegenCtx.emit_fn_header`.

## Result

One compact JSON object on stdout: `path`, `module` (null if absent) and
`items` in source order. Each item has `name`, `kind`, `line` and `column`
(1-based line and byte column of the identifier), plus:

- `signature`: original header text including qualifiers, internal whitespace,
  comments, type parameters and constraints, without attributes, body, trailing
  semicolon or constant/static initializer.
- `visibility` and `effects`: source spelling of explicit visibility and the
  outer slash annotation, or null. No inferred visibility, purity or effects.
- `docs` when present: leading `///` lines joined by newlines, without the
  markers and one optional space. `impl` gives the enclosing impl header for
  associated items.

Exit 0 means success, including an empty module. Exit 1 means no symbol matched
(`items: []`). Exit 2 means usage, input or outline error: diagnostic on stderr,
no partial JSON.

## Scope

- The working directory is the root. Supply a relative, printable ASCII path
  ending in `.blood`, with no empty or dot-prefixed components (omit `./`).
  Linux `openat` with `O_NOFOLLOW` on each component rejects symlinks. Input
  must be seekable UTF-8 without NUL, at most 1 MiB.
- Includes private declarations. Descends into inline modules, named-type
  impls, traits and effects (up to 64 scopes). Imports/re-exports, fields,
  variants, bridge members, handler bodies and local declarations are not
  indexed. `mod name;` is listed, not followed.
- This is not a syntax validator. It rejects lexer-reported errors, unbalanced
  delimiters and some malformed declarations (such as missing initializers).
  Parser-only errors, including invalid string escapes, expressions and types,
  can go undetected. It targets the selfhost lexer's identifiers,
  `/ pure`, braced rows and single row variables. Unusual impl targets, legacy
  effect syntax and ungrouped blocks inside contracts can be misidentified.

## Measured output

`wc -lc` on the checked-out sources and on stdout (including final newline).
These are line and byte counts, not token estimates. Dense declaration-only
files can produce more JSON than source; use the symbol argument when known.

| Source | Source lines / bytes | Outline lines / bytes | Query | Query lines / bytes |
|---|---:|---:|---|---:|
| `src/selfhost/lexer.blood` | 1066 / 43114 | 1 / 10150 | `Lexer.next_token` | 1 / 290 |
| `src/selfhost/parser.blood` | 293 / 10394 | 1 / 4153 | `parse_file` | 1 / 266 |
| `stdlib/string.blood` | 329 / 8451 | 1 / 3687 | `substring_str` | 1 / 297 |

```sh
wc -lc src/selfhost/lexer.blood
"$TMPDIR/out" src/selfhost/lexer.blood | wc -lc
"$TMPDIR/out" src/selfhost/lexer.blood Lexer.next_token | wc -lc
```
