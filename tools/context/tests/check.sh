#!/usr/bin/env bash
# Run from the repository root. The query binary is the only required argument.
set -euo pipefail
bin=${1:?usage: bash tools/context/tests/check.sh path/to/context}
[[ $bin = /* ]] || bin=$PWD/$bin
api=tools/context/tests/api.blood
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
expect() {
    local expected=$1 actual
    shift
    actual=$("$bin" "$@") || fail "query $*"
    [[ $actual == "$expected" ]] || fail "$*: got $actual"
}
reject() {
    local rc=0
    "$bin" "$@" >"$work/out" 2>"$work/err" || rc=$?
    [[ $rc == 2 && ! -s $work/out && -s $work/err ]] || fail "expected error: $* (exit $rc)"
}

# Byte-exact contract: name position, source spelling and JSON escaping.
expect '{"path":"src/selfhost/parser.blood","module":"blood.parser","items":[{"name":"parse_file","kind":"fn","line":35,"column":8,"signature":"pub fn parse_file(source: &str) -> ParseResult","visibility":"pub","effects":null,"docs":"Parse a complete Blood source file."}]}' src/selfhost/parser.blood parse_file
expect '{"path":"tests/golden/t05_effect_cross_module_lib.blood","module":null,"items":[{"name":"do_work","kind":"fn","line":10,"column":8,"signature":"pub fn do_work() / {Log}","visibility":"pub","effects":"/ {Log}","docs":"A function that performs the cross-module effect."}]}' tests/golden/t05_effect_cross_module_lib.blood do_work
expect '{"path":"tools/context/tests/api.blood","module":"demo.api","items":[{"name":"nested.map","kind":"fn","line":8,"column":19,"signature":"pub(crate) fn map<T, E, const N: usize>(\n        xs: [T; N], f: fn(T) -> Vec<Vec<T>> / {Read}\n    ) -> Result<Vec<T>, E> / {IO, State<Vec<T>> | e}\n    where T: Clone","visibility":"pub(crate)","effects":"/ {IO, State<Vec<T>> | e}","docs":"Map \"items\" with a callback (λ).\nOne \\ two."}]}' "$api" nested.map
expect '{"path":"tools/context/tests/api.blood","module":"demo.api","items":[{"name":"Buffer.read","kind":"fn","line":27,"column":8,"signature":"fn read(&self) -> T / pure","visibility":null,"effects":"/ pure","impl":"impl<T> Reader<T> for Buffer<T>"}]}' "$api" Buffer.read
outline=$("$bin" "$api")
[[ $outline == "$("$bin" "$api")" ]] || fail 'non-deterministic output'
[[ $outline != *ghost* && $outline != *panic* && $outline != *resume* ]] || fail 'leaked bodies'
[[ $outline == *'"name":"Reader.read"'*'"name":"Buffer.read"'*'"name":"Log.write"'*'"name":"Sink"'*'"effects":"/ {IO}"'*'"name":"external"'* ]] || fail 'members/order'
[[ $("$bin" "$api" map) == *'"name":"nested.map"'*'"name":"map"'* ]] || fail 'overloads'
rc=0
missing=$("$bin" "$api" ghost) || rc=$?
[[ $rc == 1 && $missing == '{"path":"tools/context/tests/api.blood","module":"demo.api","items":[]}' ]] || fail 'exact miss'
reject
reject "$api" ''
reject "$api" x y
reject "$PWD/$api"
reject tools/../tools/context/tests/api.blood
reject CLAUDE.md
reject absent.blood

# Cross-file impls retain the written target, not just its last segment.
method=$("$bin" src/selfhost/codegen_emit.blood codegen_ctx.CodegenCtx.emit_fn_header) || fail 'missing cross-file method'
[[ $method == *'"name":"codegen_ctx.CodegenCtx.emit_fn_header"'*'"impl":"impl codegen_ctx.CodegenCtx"'* && $method == "$("$bin" src/selfhost/codegen_emit.blood emit_fn_header)" ]] || fail 'qualified impl lookup'

# Generate transient input, including invalid UTF-8 and symlinks to known local files.
cd "$work"
mkdir src
printf '/// a\tb\r\npub fn f() / {} {}\r\n' >src/test.blood
expect '{"path":"src/test.blood","module":null,"items":[{"name":"f","kind":"fn","line":2,"column":8,"signature":"pub fn f() / {}","visibility":"pub","effects":"/ {}","docs":"a\tb"}]}' src/test.blood
ln -s src/test.blood link.blood
ln -s src linked
reject link.blood
reject linked/test.blood
for broken in 'fn bad(]' 'fn () {}' 'fn bad()' 'pub fn bad<T() {}' 'fn bad() { "oops' 'fn broken() { /* ooops' 'fn broken() { r#"oops" }' 'not an item' '}' $'/// \xff'; do
    printf 'fn valid() {}\n%s\n' "$broken" >bad.blood
    reject bad.blood
done
printf 'fn f() {}\0fn g() {}' >bad.blood
reject bad.blood
printf '// \xff\nfn valid() {}\n' >bad.blood
reject bad.blood
printf 'fn factory() -> fn(i32) -> i32 / {IO} { compute }\n' >returns.blood
expect '{"path":"returns.blood","module":null,"items":[{"name":"factory","kind":"fn","line":1,"column":4,"signature":"fn factory() -> fn(i32) -> i32 / {IO}","visibility":null,"effects":null}]}' returns.blood
printf '%s\n' 'pub type Callback = fn(i32) -> i32 / {Log};' 'const N: usize = 42;' 'fn half(x: i32) -> i32 / pure requires x / 2 > 0 { x / 2 }' >contracts.blood
outline=$("$bin" contracts.blood)
[[ $outline == *'"signature":"pub type Callback = fn(i32) -> i32 / {Log}"'*'"signature":"const N: usize"'*'"signature":"fn half(x: i32) -> i32 / pure requires x / 2 > 0"'*'"effects":"/ pure"'* ]] || fail 'aliases, initializers, contract division'
for broken in 'fn bad(x:) {}' 'fn bad(x) {}' 'fn bad() fn swallowed() {}' 'fn bad() / pure / pure {}' 'fn bad() -> ;' 'pub fn bad() nonsense {}'; do
    printf '%s\n' "$broken" >bad.blood
    reject bad.blood
done
# Missing semicolons must not turn a later declaration/body into signature text.
printf '%s\n' 'type Bad = i32' 'pub fn not_a_type() { 42 }' 'mod next;' >bad.blood
reject bad.blood
printf '%s\n' 'use std.io' 'fn lost() { 42 }' 'mod next;' >bad.blood
reject bad.blood
printf '%s\n' '/// 🩸' 'pub @unsafe fn ptr<T>(x: *const T) -> *const T / pure { x }' >qualifiers.blood
expect '{"path":"qualifiers.blood","module":null,"items":[{"name":"ptr","kind":"fn","line":2,"column":16,"signature":"pub @unsafe fn ptr<T>(x: *const T) -> *const T / pure","visibility":"pub","effects":"/ pure","docs":"🩸"}]}' qualifiers.blood

printf '%s\n' '/// Library.' 'module demo;' 'fn f() {}' >module.blood
expect '{"path":"module.blood","module":"demo","items":[{"name":"f","kind":"fn","line":3,"column":4,"signature":"fn f()","visibility":null,"effects":null}]}' module.blood
printf '%s\n' 'fn id(x: &{ n: i32 }) -> &{ n: i32 } { x }' >record.blood
expect '{"path":"record.blood","module":null,"items":[{"name":"id","kind":"fn","line":1,"column":4,"signature":"fn id(x: &{ n: i32 }) -> &{ n: i32 }","visibility":null,"effects":null}]}' record.blood
printf '%s\n' 'trait Accepts<F> {}' 'fn f<T>() where T: Accepts<fn() -> i32 / {}> {}' >where.blood
expect '{"path":"where.blood","module":null,"items":[{"name":"f","kind":"fn","line":2,"column":4,"signature":"fn f<T>() where T: Accepts<fn() -> i32 / {}>","visibility":null,"effects":null}]}' where.blood f
printf '%s\n' 'trait Accepts<F> {}' 'fn g<T>(x: i32, y: &mut { n: i32 }) -> &mut { n: i32 } / pure requires x < 3 where T: Accepts<fn() -> i32 / {}> { y }' >clauses.blood
outline=$("$bin" clauses.blood)
[[ $outline == *'-> &mut { n: i32 } / pure requires x < 3 where T: Accepts<fn() -> i32 / {}>"'*'"effects":"/ pure"'* ]] || fail 'contract comparison and nested effects'

printf '%s\n' 'impl a.T { fn read() {} }' 'impl<U> traits.Read<U> for b /* target */ . T<U> where U: Copy { fn read() {} }' >paths.blood
outline=$("$bin" paths.blood read)
[[ $outline == *'"name":"a.T.read"'*'"name":"b.T.read"'* ]] || fail 'impl leaf matches'
method=$("$bin" paths.blood b.T.read)
[[ $method == *'"name":"b.T.read"'*'"impl":"impl<U> traits.Read<U> for b /* target */ . T<U> where U: Copy"'* && $method != *'a.T.read'* ]] || fail 'trait impl target'
rc=0
missing=$("$bin" paths.blood T.read) || rc=$?
[[ $rc == 1 && $missing == '{"path":"paths.blood","module":null,"items":[]}' ]] || fail 'partial path matched'
printf '%s\n' 'mod nested { impl Show for &pkg.Item { fn show(&self) {} } }' >borrowed.blood
method=$("$bin" borrowed.blood nested.pkg.Item.show) || fail 'borrowed impl target'
[[ $method == *'"name":"nested.pkg.Item.show"'*'"impl":"impl Show for &pkg.Item"'* ]] || fail 'nested impl path'

printf '%s\n' 'type Ptr = *const i32;' 'const N: i32 = 7;' 'static mut M: i32 = 9;' \
    'fn ptr(x: *const { n: i32 }) -> *const { n: i32 } { x }' >bindings.blood
outline=$("$bin" bindings.blood)
[[ $outline == *'"signature":"type Ptr = *const i32"'*'"signature":"const N: i32"'*'"signature":"static mut M: i32"'*'-> *const { n: i32 }"'* ]] || fail 'binding boundaries'
for broken in $'type A = i32\nconst B: i32 = 7;' $'type A = i32\nstatic B: i32 = 7;' \
    $'const A: i32 = 1\nconst B: i32 = 7;' $'use std.io\nstatic B: i32 = 7;' $'use std.io.*\nconst B: i32 = 7;' \
    'const N: i32;' 'static mut N: i32;' 'const N: i32 = ;' 'const N: = 7;' \
    'handler H {}' 'handler H for {}' 'handler H for / {IO} {}' \
    'effect E { op read(); }' 'effect E { op read() -> ; }' 'effect E { op read() -> / pure; }' \
    'effect E { op read() -> i32 op lost() -> (); }' 'effect E { op read() -> i32 {} }' \
    $'/// Library.\nmodule ;'; do
    printf '%s\n' "$broken" >bad.blood
    reject bad.blood
done
printf '%s\n' 'mod rules { pub mod invariant { pub struct Id; } } fn f(x: rules.invariant.Id) -> rules.invariant.Id / pure { x }' >qualified.blood
[[ $("$bin" qualified.blood f) == *'"effects":"/ pure"'* ]] || fail 'contextual keywords in return paths'
printf '%s\n' 'trait Marker {} fn f<T>(x: T) where fn(T) -> T / {}: Marker {}' >predicate.blood
[[ $("$bin" predicate.blood f) == *'"signature":"fn f<T>(x: T) where fn(T) -> T / {}: Marker"'*'"effects":null'* ]] || fail 'callback effect in where predicate'
printf 'context checks passed\n'
