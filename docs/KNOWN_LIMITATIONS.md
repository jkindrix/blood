# Blood — Known Limitations

**Last updated:** 2026-12-12
**Scope:** honest enumeration of gaps between the spec and the current compiler artifact. This document exists because the older `docs/planning/IMPLEMENTATION_STATUS.md` is retired (its body was January 2026 vintage and predates the self-hosted compiler and the 2026-04-10 deep audit); a comprehensive working audit lives at `.tmp/DEEP_AUDIT_2026-04-10.md` (not committed — it's a live session document).

The goal of this file is to answer honestly: *if you write a Blood program today, what won't work?*

## At a glance

- **Self-hosting:** verified. 103K lines of Blood compile themselves through a three-generation byte-identical bootstrap. See "Self-hosting feature coverage" below for which features are exercised.
- **Golden tests:** 736 pass, 0 fail (`./tools/health.sh` verifies this count). Golden tests cover program-level correctness, not systematic spec conformance. Traceability matrix at `.tmp/SPEC_TRACEABILITY.md`.
- **Spec coverage:** 7 of 16 spec files fully implemented and tested. 3 partially implemented (Concurrency, Diagnostics, Stdlib). 1 has no tests (WCET/Real-time). See `.tmp/SPEC_TRACEABILITY.md` for details.
- **Rust bootstrap:** builds and runs simple programs. Used as an escape hatch; not the primary development target. Diverged from selfhost on type unification in April before being corrected.
- **Formal proofs:** 22 Coq theory files, 234 completed proofs (`Qed`/`Defined`), 0 `Admitted`, 0 `Axiom` (counted 2026-12-12; an earlier "14 admitted" counted `Status: 0 Admitted.` comments). Three-tier structure (core soundness → feature interaction → composition). The proofs cover a core calculus formalization, not the compiler artifact directly. See `proofs/PROOF_ROADMAP.md`.
- **CI:** `.github/workflows/health.yml` runs on every push and weekly (static parity checks, cold golden tests, corpus). `ci.yml` (bootstrap and selfhost gate) is manual-only. Fuzz testing at `fuzz.yml`.
- **Ecosystem:** No package manager, formatter, or documentation generator. Stdlib has 81 .blood files across 26 directories.

## Known soundness gaps (compile-time or runtime correctness)

### ~~GAP-1: `&str` stale detection disabled for `String`/`Vec` data buffers~~ RESOLVED (session 51, 2026-04-22)

**Resolution:** `emit_string_as_str_call` (codegen_builtins.blood) now calls `@blood_lazy_register_gen` on the data buffer pointer and packs the returned generation into the upper 32 bits of the `{ ptr, i64 }` &str. When `ensure_cap` reallocates the underlying String buffer, `blood_free_simple` increments the gen for the old address, so a stale `&str` derived from `as_str()` fails validation on deref. Three-generation byte-identical bootstrap verified at seed `f71ef58c`. Tests: `t03_genref_stale_str_realloc.blood` (no spurious panic when stale ref is unread) and `t03_genref_stale_str_deref.blood` (TRUE positive — deref → panic).

**Why the earlier attempts failed:** S23 (2026-04-14) tried registration via `rt_blood_alloc_simple` (every allocation registers). That produced thousands of false-positive stale ref panics from snapshot validation checking dead `&str` temporaries at every `perform` site. S27 (2026-04-14) added backward liveness analysis (`mir_liveness.blood`) and wired it into `codegen_term.blood`'s three snapshot loops, eliminating the false-positive class — but `string_as_str` codegen was kept at gen=0 pending audit. A3 reintroduces lazy registration solely at the codegen call site (one entry per distinct buffer regardless of how many `as_str()` calls), which is sufficient because `blood_free_simple` handles source=2 buffers correctly via gen-increment-on-free.

**Note (previously out of scope, now closed in session 62):** ~~`string_as_bytes` codegen still uses `blood_get_generation` (lookup-only, returns 0 for unregistered) — &[u8] from `as_bytes()` remains untracked.~~ `emit_string_as_bytes_call` now calls `@blood_lazy_register_gen` mirroring the S51 treatment in `emit_string_as_str_call`; &[u8] from `as_bytes()` tracks its data buffer's generation through `blood_free_simple`. Stale-ref detection via deref is now symmetric for both &str and &[u8]. `blood_realloc`'s registration asymmetry (new buffer via sys_calloc bypasses registration) is unchanged; rt_string/rt_vec growth uses `alloc_simple + free_simple` directly, not `blood_realloc`, so the asymmetry doesn't affect String/Vec stale detection.

### GAP-2: `Frozen<T>` deep traversal — partially resolved (A1 Phase 1+2+3a+3b+3d in place; Phase 3c / 3b-followup pending)

`blood_freeze()` marks only the root allocation as frozen (gen set to `0x7FFFFFFE`). The A1 arc wires deep-freeze traversal so inner heap pointers (String data, Vec data, Box pointees, nested-struct subfields) also get frozen.

**Cycle guard in place:** `blood_freeze` checks whether an allocation is already frozen before re-marking it; `blood_freeze_fields` mirrors the check on its kind=3 recursion path. Together these prevent infinite recursion on cyclic Box-graph heap structures.

**A1 Phase 1 (session 57):** codegen plumbs per-inner-type layout-descriptor globals (`@blood_layout.N`) and a `call i1 @blood_freeze_fields(ptr %persisted, ptr @blood_layout.N)` alongside `blood_freeze`, end-to-end through the batch + streaming + parallel-worker merge paths. Phase 1 descriptors carried `num_entries == 0` — the runtime handler validated the header and returned success; no fields were walked.

**A1 Phase 2 (session 58):** descriptors are now populated with real field entries. Entry layout: `{ i32 offset, i32 kind, ptr inner_layout, i64 element_size }` (24 bytes). Kinds: 1 = String field (follows `data` ptr, lazy-registers the buffer, calls `blood_freeze`); 2 = Vec<T> field (freezes the element buffer, then walks elements at `element_size` stride via recursive `blood_freeze_fields(elem_ptr, inner_layout)`); 3 = Box<T> field (dereferences, freezes pointee, recurses); 4 = inline nested struct (recurse in place). Classification walks ADT fields via `adt_registry`; inner_layout emits as `null` when the inner type has no heap-owning subparts. Inline-vs-indirect dispatch at Frozen aggregate site: if `sizeof(Frozen<T>) < sizeof(T)`, emit a "kind=3 wrapper" descriptor that dereferences the pointer; else walk T's fields at offset 0. Also: the Frozen codegen path now routes through user-defined `struct Frozen<T>` (previously an orphan builtin DefId) via `register_or_use_existing_builtin` in hir_lower_builtin.blood. Runtime walker lazy-registers String/Vec data buffers before freezing (they come from `blood_alloc_simple` which doesn't gen-track by default). Observable golden: `t05_frozen_deep_string.blood` — wraps a `struct Wrapper { s: String }` in `Frozen<T>`, reads the inner String's data-buffer pointer via `@unsafe`, calls `blood_is_frozen` via FFI bridge, and asserts 1.

**A1 Phase 3a (session 60, 2026-04-23):** SHIPPED via MIR intrinsic. HIR lowering's `lower_assoc_fn` captures the DefId of every `Frozen.new` impl method (matched by `impl_type_def_id == ctx.builtin_frozen_def && fn_name_sym == intern("new")`) into `ctx.frozen_new_def_ids: Vec<u32>`. The Vec is propagated to `LowerResult` and threaded into `MirLowerCtx` at every top-level lowering site (driver Phase 4b/4c, main.blood codegen workers + sequential pass, mono-request specialization paths). At `mir_lower_expr.lower_call_expr`, before the regular `terminate_call`, the new `if ctx.is_frozen_new(path.def_id.index) && args.len() == 1` branch emits `Rvalue.Aggregate(AggregateKind.Adt { def_id: extract_adt_def_id(ty), variant_idx: 0, type_args: extract_type_args(resolved_ty) }, [arg_operand])` inline — using the call's return type's `type_args[0]` as the concrete T — and returns early. Codegen's existing ADT aggregate path then handles persist + freeze + freeze_fields with the concrete T from the call site (the same Phase 2 path used by inline `Frozen { value: w }`). The closure-context propagation copies the table from parent ctx so nested closures intercept correctly too. Scope: 7 source files, ~70 added lines. Bounded to Frozen — other `impl<T>` methods retain their current behavior (including the latent multi-caller bug described next). Three-gen byte-identical bootstrap at seed `4ea16b34` (14,370,376 bytes, +20,528 vs. S59 `5eb60ecd`). Runtime archive unchanged at `4d9bb4be`. 582/582 goldens under first_gen and second_gen — t05_frozen_new_heap_shallow.blood now outputs `1` (was the regression guard `EXPECT: 0`; rewritten to assert the fix).

**A1 Phase 3b (session 61, 2026-04-23):** SHIPPED. Kind=5 enum-dispatch entries are now emitted for `Frozen<Option<T>>` and `Frozen<Result<T, E>>` when any variant carries a heap-owning payload. The walker (`rt_blood_freeze_fields` in `runtime/blood-runtime/alloc.blood`) reads the i32 discriminant at `enum_addr+0`, looks up the matching variant in a 24-byte-stride variant table (reuses the standard `{ i32, i32, ptr, i64 }` entry shape with `offset` repurposed as the variant tag and `inner_label` as a sublayout pointer), and recurses with the variant's sublayout rooted at the enum's address — sublayout entries carry payload-relative offsets (payload starts at byte 8: i32 disc + 4 bytes pad for the `[N x i64]` payload slot's 8-byte alignment). Variant table entries for unit variants (`Option.None`, any unit variant) or non-heap-payload variants (`Result<String, i32>`'s Err path) emit a NULL sublayout pointer and the walker no-ops on that discriminant value. Codegen: `src/selfhost/codegen_ctx.blood` adds `option_def_id` / `result_def_id` fields (wired in `main.blood` from `LowerResult.builtin_{option,result}_def`) plus two methods — `add_variant_table(enum_ty_id_idx, entries)` (dedup key `ty_id_idx | 0x4000000000000000` to avoid colliding with regular descriptors or indirect wrappers) and `add_anonymous_sublayout(entries)` for per-variant sublayouts; `src/selfhost/codegen.blood`'s `compute_layout_entries`, `classify_field_to_entry`, and `ty_has_heap_owning_parts_depth` each gain an Option/Result branch plus a shared `build_builtin_enum_variant_table` / `build_variant_payload_sublayout` helper pair that delegates back to `classify_field_to_entry` for the payload type (handles String / Vec / Box / nested inline struct / nested Option / nested Result uniformly). Scope: 8 source files + 2 goldens, ~190 lines. User-defined enum variants remain deferred to a future Phase 3b follow-up — those require type-arg substitution through `VariantLayout.fields.hir_type` which is not threaded through the current codegen path. Observable goldens: `t05_frozen_option_string.blood` (Frozen<Option<String>> — Some's inner String is frozen via kind=5 → variant sublayout kind=1 at offset 8) and `t05_frozen_result_ok_string.blood` (Frozen<Result<String, i32>> — Ok's String is frozen; Err would no-op via NULL sublayout).

**A1 Phase 3d minimum (session 62, 2026-04-23):** SHIPPED. Impl-level trait bounds are now enforced at path-call sites — `register_fn_sig_with_impl_generics` in `src/selfhost/typeck.blood` merges `impl<T: Freeze> Frozen<T>`'s `T: Freeze` predicate into the method's `FnSigInfo.where_predicates` so that `infer_call → check_where_clause_bounds` sees and enforces it against the resolved arg type. Before the fix, the impl-level bound was silently dropped at the method registration boundary and `Frozen.new(&mut i32)` typeck'd successfully despite the marker-trait violation. `type_implements_trait` was additionally reordered to consult user-declared manual impls first (e.g., `impl Freeze for Wrapper {}`) before the structural auto-derive in `type_is_freeze` — the old order let auto-derive override intentional user impls for types whose fields include builtin ADTs (like String) whose struct info is `None`. Negative golden: `tests/golden/t06_err_frozen_new_mut_ref.blood` — `Frozen.new(&mut i32)` now rejects at typeck with E0206. 585/585 goldens pass first_gen + second_gen; gate --quick byte-identical third_gen at seed `4a3ed1dd` (14,395,184 bytes).

**A1 Phase 3d full (session 63, 2026-04-23):** SHIPPED (verification-only — no compiler change required). S62's Phase 3d minimum combined with the pre-existing structural walk in `type_is_freeze` (typeck.blood:2249-2292) already covers auto-derive for user structs with all-Freeze fields: (1) impl-level `T: Freeze` is merged into the method's `FnSigInfo.where_predicates`; (2) `check_where_clause_bounds` calls `type_implements_trait(arg_type, Freeze)`; (3) `type_implements_trait` consults manual impls first (none matches); (4) the auto-derive branch calls `type_is_freeze`, whose Adt arm walks the struct's fields recursively. For `struct Point { x: i32, y: i32 }` both fields are primitive (Freeze-by-construction), so auto-derive returns true without any `impl Freeze for Point {}` boilerplate. Positive golden: `tests/golden/t05_frozen_auto_derive_struct.blood` — `Frozen.new(Point { x: 42, y: 99 })` compiles and runs, asserting field access via `get()`. The complementary negative path is already covered by `t06_err_freeze_non_freeze_field.blood` (struct with `&mut i32` field fails via generic-fn bound) and `t06_err_frozen_new_mut_ref.blood` (bare `&mut i32` fails via impl-method bound). 586/586 goldens pass first_gen + second_gen; gate --quick byte-identical third_gen at seed `4a3ed1dd` (size unchanged — golden-only change).

**A1 Phase 3 remaining (c / b-followup):** (c) Full stdlib Frozen wire-up once the `use std.core.frozen` import path exists (removes the "every Frozen golden declares its own struct" friction; requires relocating the builtin Frozen DefId assignment from Phase 1b to after Phase 3a stdlib-module loading, plus re-running S60's `lower_assoc_fn` capture against the rebound DefId). (b-followup) User-defined enum variants with generic payloads — requires threading `TypeArgs` through `VariantLayout.fields.hir_type` so that `Frozen<MyResult<String, i32>>` is walked correctly.

**Latent related issue (NOT addressed by Phase 3a):** The MIR-intrinsic approach is targeted; it does not fix the underlying impl-level type-param monomorphization gap for general `impl<T>` methods. `Holder<i32>` and `Holder<String>` instantiated in the same scope still race on `body_tv` (the impl's TypeParam.def.var_id is shared across all callers, last-set wins) and produce a typeck error when the second caller's `unwrap()` is dispatched against the first caller's bound T. Zero existing goldens exercise this. A proper "impl-level generic monomorphization" fix would handle body-side TyVarId consistency in `compile_monomorphized_bodies` and is multi-session work — tracked under `.tmp/BUGS_OPEN.md` A1-P3a "Latent related issue".

### ~~GAP-3: Aggregate operand escape analysis~~ RESOLVED (session 53, 2026-04-22)

**Resolution:** The `Rvalue.Aggregate` arms in `mark_rvalue_escape_heap` and `mark_rvalue_escape_global` (src/selfhost/mir_escape.blood) no longer walk `Copy`/`Move` operands. Aggregates copy operand values, not storage, so operand locals are not aliased by the resulting struct/tuple — any reference embedded in an aggregate is already marked by the `Ref` / `AddressOf` arms of the same functions, which target the actual pointee. S32 (`aecf12c`) noted this first-principles problem but punted behind a runtime flag; A4 removes the walks entirely and deletes the flag machinery (no net semantic change vs. the prior flag=off default). The earlier phrasing claiming this was a "proof assumption in Coq" conflated two different uses of the word "escape": Coq's `escape_analysis_sound` theorem (proofs/theories/Regions.v:259) is about **region-allocated generations incrementing on `region_destroy`**, not about compiler-side aggregate-operand escape marking. No proof obligation exists for the walks.

**What the latent runtime bug is:** Flipping the S32 flag reproduced the `corrupted size vs. prev_size` glibc abort end-to-end on `t06_match_ref_nested_enum`. Backtrace: `blood_free_simple` ← `vec_ensure_cap` ← `def1439_new_block` inside codegen of the first function. With the GlobalEscape walk enabled, self-host compiles emit ~3220 additional `blood_persistent_alloc` sites (3247 total vs. 27 baseline); the resulting pressure on the `alloc.blood` gen-registry hash-table + adjacent heap chunks trips libc's unlink-chunk invariant in a downstream `vec_ensure_cap`'s old-buffer free. Disabling only the GlobalEscape walk drops the count to 27 and the abort no longer reproduces, isolating the Persistent path as the trigger. The bug is now unreachable at the A4 baseline; if some legitimate workload ever legitimately stresses `blood_persistent_alloc` past the corruption threshold, the runtime / gen-registry path (`runtime/blood-runtime/alloc.blood:737+`) will need to be audited.

**Three-gen byte-identical bootstrap at seed `88067dce` (14,225,752 bytes, -8,352 vs. pre-A4 `f71ef58c`). Runtime archive unchanged at `7b52fe34`. 579/579 goldens under first_gen and second_gen.**

### ~~GAP-10: Dangling `&str` in compiler's `pop_string`~~ RESOLVED (S23)

**Resolved in session 23 (2026-04-14).** The original bug report (S22) identified `build_cache.blood:pop_string` as the source of a dangling `&str`. Investigation in S23 revealed the issue was much broader:

1. **`pop_string` fixed** to use `v.pop()` directly instead of `v[last_idx].clone()` (eliminates intermediate reference + memory leak).
2. **Root cause was not `pop_string`** — it was the `string_as_str` codegen calling `blood_lazy_register_gen`, which caused thousands of false-positive stale ref panics from snapshot validation of dead `&str` temporaries.
3. **Codegen fixed:** removed `blood_lazy_register_gen` and `blood_get_generation` from `emit_string_as_str_call`. `&str` from `String.as_str()` now uses gen=0 (untracked).
4. **`alloc_simple` registration disabled:** caused `blood_realloc` asymmetry (new buffer unregistered, old buffer tracked) breaking for-in loops.

**No longer blocked:** runtime archive rebuilds from source now succeed. Blood-compiled runtime (575/576 golden tests with bootstrap first_gen) has one remaining failure from a pre-existing region gen tracking codegen bug in the runtime compilation path.

**Also fixed in S22 (2027326):** i32 array stride codegen bug — prerequisite for this investigation.

### ~~GAP-9: Handler return clause reads zero state when body returns unit (BUG-8)~~ FIXED

**Fixed.** Root cause: `infer_with_handle` returned `body_ty` which was `Never` (from `infer_stmt` treating perform as diverging). `Never` unifies with anything (bottom type), so `let sum: i32 = with handler handle { perform ...; }` compiled without error — but the MIR local got type `!` → `alloca {}` (0 bytes) in LLVM. The return clause's i64 result was dropped because the narrowing saw the 0-byte destination as unit. Fix: `infer_with_handle` now returns a fresh inference variable when body_ty is Never, letting the binding context determine the type. Codegen narrowing also switched from body result type to destination type. Test: `t03_effect_handler_return_state.blood` (workaround removed).

### ~~GAP-4: Closure codegen regression — nested closures inside other closures~~ FIXED

**Fixed in commit 2b6d72e (2026-04-08).** `mir_lower_expr.blood` now uses `finish_nested(parent)` instead of `finish()` for nested `MirLowerCtx`, which propagates discovered closures to the parent context instead of silently dropping them. Transitive propagation verified through 3 nesting levels. Tests: `t04_nested_closure.blood`, `t04_doubly_nested_closure.blood`.

### ~~GAP-5: Function-call arity not checked~~ FIXED

**Fixed in commit f6285a5 (2026-04-08).** The arity check at `typeck_expr.blood:1252` always worked for main-file bodies. The actual bug was in `typeck_driver.blood:790-793`: Phase 2b discarded *all* errors from external module bodies, including arity mismatches. Fix: selectively keep `ArityMismatch` errors from Phase 2b while discarding other cross-module false positives. Test: `t06_err_wrong_arity.blood`.

### ~~GAP-6: Effect snapshot validation is a stub~~ FALSE POSITIVE

Investigation found the snapshot mechanism is fully implemented. Codegen adds entries for all gen-tracked locals (region, persistent, unsized refs) at every Perform site (`codegen_term.blood:136-258`). The runtime validates each entry against the generation hash table after perform returns (`rt_effect.blood:197-218`). Golden tests: `t03_genref_snapshot_effect.blood`, `t10_nested_effect_snapshot.blood`. The stale comment in `rt_effect.blood:33` claiming "selfhost creates snapshots but never adds entries" has been corrected.

### ~~GAP-7: Generation counter overflow panics instead of Tier 3 promotion~~ FIXED

**Fixed in commit 4dfe8d0 (2026-04-10).** Generation overflow (g >= 0x7FFFFFFE) now sets gen to -1 (permanently valid sentinel) instead of panicking. `blood_validate_generation` treats gen=-1 as always valid, equivalent to Tier 3 promotion. Applies to both heap allocations (alloc.blood) and region allocations (rt_region.blood).

### ~~GAP-8: Region virtual address space leak~~ FIXED

**Fixed in commit ebdac42 (2026-04-10).** Region destroy now calls `munmap` instead of `madvise(MADV_DONTNEED)`, releasing virtual address space back to the kernel. The validation array retains the region's (base, end, gen) entry so stale references are still detected. Region gen overflow also uses the -1 sentinel instead of panicking.

### GAP-11: Content hashes of referencing definitions are not stable (Pillar 2)

**Found 2026-09-16 by the corpus `identity` program, which passed locally only against a
codebase store left over from March and failed on a fresh CI runner.**

`CONTENT_ADDRESSED.md` specifies that a definition is identified by the hash of its
canonicalized AST, and that "same code always produces same hash." That holds for a
definition with no references. It does not hold for one that calls another definition —
including a recursive call to itself. Those hashes change when an **unrelated**
definition is added to the file:

| definition | base file | same file + one unrelated fn |
|---|---|---|
| `fn sq(x) { x * x }` — no references | `d4cce3fdd1f9` | `d4cce3fdd1f9` stable |
| `fn g(a) { … g(a - 1) }` — recursive | `99393ee57cc6` | `856a099d39c2` **changed** |
| `fn h(a) { sq(a) + 1 }` — calls `sq` | `659c31a35550` | `cdaa6fda3a8b` **changed**, although `sq`'s hash did not |

References appear to be hashed by compiler-internal position rather than by the
referenced definition's content hash. Consequence: almost all real code calls other
functions, so its hashes are unstable, and any compiler change that shifts definition
indices — adding a builtin, for example — re-hashes every calling function. The unchanged
`corpus/identity/mathlib.blood` hashed `factorial` to `a13d7e0a…` in March and
`b01e23b5…` today, breaking its `use hash("a13d")` imports.

What does work: hashing is deterministic run to run, and alpha-equivalence holds
(renaming parameters yields an identical hash). Mechanism unconfirmed — the table is
the evidence, not a trace of the canonicalizer.

### GAP-12: Builtins accepted by the type checker with no runtime implementation

17 of the 160 builtins registered in `src/selfhost/hir_lower_builtin.blood` typecheck,
emit a call, and fail at `ld` with `undefined reference` and no source location —
including every float-printing function (`print_f64`, `print_f32`, the `_prec` family),
all file-handle I/O (`file_open`, `file_close`, `file_size`), `read_int`, `print_bool`,
`print_char`, and `print_u64`. `tools/builtin-parity.sh` gates against new ones; its
baseline lists the 17, each classified by compiling and linking it.

### GAP-13: `with <HandlerName> handle { }` emits invalid LLVM IR

`GRAMMAR.md` permits `WithHandleExpr ::= 'with' Expr 'handle' Block`, and a bare handler
path is a valid `Expr`. The compiler accepts `with Loud handle { body() }` through type
checking and then emits IR that `llc` rejects, with no source diagnostic.
`with Loud {} handle { body() }` works. Open question: whether a bare fieldless-handler
path denotes a value (then generate code for it) or not (then reject it at typeck).
README's quick example uses the bare form.

### ~~GAP-14: Every produced binary had an executable stack~~ RESOLVED (2026-09-16)

`GNU_STACK` was `RWE` — NX disabled — on the compiler, the committed seed, and every user
program. Upstream libmprompt's `longjmp_amd64.S` has no `.note.GNU-stack` section, `ld`
marks the whole program's stack executable when any input object lacks one, and that
object is embedded in the runtime archive. `build_selfhost.sh` now assembles it with
`-Wa,--noexecstack`, which adds only the note (symbols and `.text` byte-identical).
Verified `RW` on all three artifact kinds after a full gate. **Binaries built before
commit `211209f` still have executable stacks** — rebuild them.

### GAP-15: Values wider than 8 bytes cannot cross `perform`/`resume` or a `return` clause (issue #6)

`blood_perform`, `blood_continuation_resume_with_regions` and the `handler{N}_return`
wrappers each pass one `i64` (`docs/spec/EFFECTS_CODEGEN.md`, which does not say what
happens to wider values). Until 2026-12, an operation result such as a `String` or a
24-byte struct was truncated to its first 8 bytes, with its stack slot overrun: programs
printed wrong values or hit `stale reference detected`. A `with ... handle` block whose
result was wider than 8 bytes made the compiler emit invalid IR.

Such programs are now rejected at code generation with E0806 ("not yet implemented"), so
they cannot miscompile. The limit applies to operation **results** and handle-block
results; operation **arguments** are passed through memory and are not affected.
Workaround: pass the larger value through a `&mut` parameter of the operation and resume
with a scalar (golden test `t05_effect_resume_out_param`). Open: the real fix is a
calling-convention change (a result slot provided by the performer, or boxing), which
needs a design note and a two-stage bootstrap.

### GAP-16: Type errors in imported modules are warnings, not errors (issue #4)

Bodies in imported modules are type-checked in Phase 2b of `typeck_driver.blood`. Until
2026-12 every error found there except an arity mismatch was discarded, so a module could
contain a type error, compile, and run with wrong behavior. They are now printed as
warnings with the module's file and line, and the build continues.

They are not errors yet because the compiler's own source has 28 of them (30 when this
landed; a `usize`-to-`u32` assignment in `parser.blood` and a non-exhaustive `match` in
`typeck.blood`'s `type_is_freeze` have since been fixed). 23 pass `&mut T` where `&T` is
expected (rejected as E0201 in a single file; whether Blood should allow this coercion
needs a design note). Two shift a `u64` by a `u32` (`hashmap.blood:442`,
`type_intern.blood:274`): the type checker requires both shift operands to have the same
type, and the spec does not say whether they must. Three print garbled type names (`validate_mir.blood:457`, `mir_lower_expr.blood:3430`,
`codegen.blood:278`), which may be false positives from Phase 2b scope handling. Once
these are resolved, the warnings become errors.

### GAP-17: Built-in I/O is not tracked as an effect

The spec requires `/ {IO}` on code that prints (`SPECIFICATION.md` §C.1 "Hello World":
`fn main() / {IO} { println(...) }`), and the README's design goal is that I/O, state and
exceptions share one effect mechanism. The compiler does not enforce this for built-ins:

```blood
fn pure_looking(x: i32) -> i32 / pure {
    println_int(999);   // accepted; should require {IO}
    x + 1
}
```

User-defined effects *are* enforced: performing one without declaring it is E0308
("undeclared effect"). Open: give the I/O built-ins an `IO` effect. The compiler's own
source prints from many functions, so this needs either annotations throughout or a rule
for what `main` may do implicitly.

### GAP-18: Free functions cannot be overloaded

`DISPATCH.md` §2.2 ("Method Families") shows free-function overloading (`fn add(x: i32, y: i32)` next to
`fn add(x: f64, y: f64)`). The compiler rejects the second definition with E0214
("duplicate definition") during HIR lowering. Overloading by argument type works only for
methods inside an `impl` (golden test `t05_dispatch_chain`), and is resolved at compile
time. Runtime dispatch is not implemented (see "Runtime multiple dispatch" below).

### GAP-19: `&v[i]` refers to a copy of the element

```blood
let r: &i32 = &v[0];
v[0] = 50;
println_int(*r);   // prints the old value, not 50
```

The reference does not alias the element, so it never sees later writes and is never
invalidated when the Vec reallocates. It is not a use-after-free: the program reads a
copy, not freed memory. Not yet decided: whether this is intended under mutable value
semantics (in which case taking `&` of an element should probably be an error or
documented as a copy) or a bug.

### GAP-20: Returning a reference to a local is rejected late

`fn bad() -> &i32 { let x: i32 = 5; &x }` is rejected, but never with a source location.
`first_gen check` reports `error: cannot return reference to local variable` (phase:
typecheck, exit 1). `first_gen build` and `run` report E0503 during code generation and
then abort (exit 134, `panic: cannot return reference to local variable`).

## Design decisions (intentional behavior, not gaps)

### gen=0 for stack-tier references

Stack-allocated locals (`alloca` in LLVM entry block) receive generation 0. The deref validation in `codegen_place.blood:870-874` skips generation checking when gen=0. This is intentional: stack allocas live for the entire function duration, so intra-function references to them are never dangling. Region blocks don't affect stack locals, and Blood's copy-by-default semantics means closures capture values, not references. `GlobalEscape` → Persistent correctly heap-allocates locals whose references escape the function.

### Untracked addresses return "valid"

`blood_validate_generation` at `runtime/blood-runtime/alloc.blood:424` returns 1 (valid) for addresses not in any registry (neither the per-allocation hash table nor the per-region gen array). This is intentional and covers three distinct categories of untracked pointers, each with its own soundness rationale:

1. **Stack allocations**: locals live on the current stack frame and cannot dangle within their owning function. Blood's MVS model captures values, not references; BC-01 (`E0503`) rejects any path where a `&local` escapes the stack-frame lifetime at compile time. Stack pointers never appear in the heap registry because we never `malloc()` for them. Returning 1 is correct by construction.

2. **Field refs within an allocation**: `&struct.field` produces a pointer offset from the base allocation. The gen table keys on base addresses, not field addresses. The containing allocation's liveness is verified separately when the base pointer is derived; returning 1 for the field ref is correct.

3. **FFI-owned pointers** (C's `malloc`, `mmap`, `open` → fd, `dlopen` → handle, etc.): memory the runtime doesn't own has no tracked generation. Treating unregistered addresses as invalid would break every FFI bridge that returns a pointer. This is the intentional boundary between Blood's tracked heap safety and `@unsafe`/bridge code.

**Trade-off**: dangling pointers to unregistered memory silently pass validation. Blood's generational-reference safety guarantees apply only to Blood-allocated memory. The spec (`docs/spec`, Pillar 1) frames this as "gen tracking covers Blood-managed allocations, not arbitrary address arithmetic."

**Not documented in-code**: the `rt_blood_validate_generation` function currently has only a short single-line comment in `alloc.blood` because the runtime build is sensitive to minor source changes in ways we don't fully understand — an attempt in session 7 to add a longer documentation block to this function produced a non-equivalent runtime archive that broke first_gen relink. Root cause unclear; interacts with the same runtime-archive-sensitivity class that blocked SOUND-04 mutex landing in session 6. See `.tmp/BUGS_OPEN.md` SOUND-04.

## Features that are specified but not implemented

### Concurrency primitives — partially implemented

The spec at `docs/spec/CONCURRENCY.md` describes fibers, channels, mutexes, atomic operations, and an M:N scheduler. Basic thread primitives work; higher-level abstractions are missing:

- `__builtin_fiber_spawn/join/yield/sleep/cancel` work via raw `pthread_create`/`pthread_join`
- 4 golden tests verify basic fiber operations (`t10_fiber_builtins`, `t10_fiber_spawn_join`, `t10_fiber_effect`, `t10_fiber_handle_wrap`)
- No cooperative M:N scheduler (fibers are OS threads, not green threads)
- No mutex, no channels, no atomics
- No safepoint mechanism for stop-the-world coordination

Async/await syntax is not implemented at any level.

### Macros — single-file user macros work, cross-module macros don't

Built-in macros (`format!`, `vec!`, `println!`, `assert!`, `dbg!`, `matches!`) work. User-defined declarative macros work within a single file — multi-rule, recursive expansion, and capture patterns (`$val:expr`) are all functional via `macro_expand.blood`. Cross-module macros (defined in one file, invoked in another) are not supported. Procedural macros are not implemented.

### FFI bridge blocks — mostly working, link specs not implemented

Struct, enum, type-alias, union, callback, opaque-type, and C-function bridge items work. Link specifications (linker directives for choosing libraries) are not implemented (`hir_lower_builtin.blood:870`).

### Standard library — small but honest

The `stdlib/` directory contains 23 Blood-syntax files outside `_rust_prototype/`
(counted via `find stdlib -name '*.blood' -not -path '*/_rust_prototype/*'
-not -path '*/tests/*'` on 2026-04-11). 56 Rust-syntax prototype files remain
in `stdlib/_rust_prototype/` (they use `::` path separators, `Vec::new()`,
`if let`, and other Rust patterns that don't compile in Blood); the prototypes
are retained as design notes, not as compilation targets.

Working modules: `prelude`, `string`, `math`, `convert`, `args`, `io`,
`testing`, `result` (documentation stub — `Result<T,E>` is a compiler built-in),
`collections/hashmap`, `collections/hashset`, `effects/cancel`, `mem/arena`,
`crypto/blake3`, `algorithms/sort`, `core/drop`, `core/fmt`, `traits/marker`,
`traits/clone`, plus `mod.blood` aggregators. The non-prototype files do not
use `use` statements — each module is self-contained. The compiler does not
depend on the stdlib: it has its own built-in implementations of `HashMap`,
`Vec`, `String`, etc. distributed across `src/selfhost/common.blood`,
`type_intern.blood`, and the runtime.

Known structural gaps (not bugs, but feature omissions):

- **Generic `HashMap<K, V>` works for primitive and String keys** (sessions
  18-24, 2026-04-13/14): `HashMap<K, V>` is backed by a type-erased C runtime
  (`runtime/blood-runtime/rt_hashmap.c`) using open addressing with linear
  probing and FNV-1a hashing. Supported key types: all integer types, bool,
  and String. Methods: `new`, `insert`, `get`, `contains_key`, `len`,
  `is_empty`, `remove`, `clone`, `keys`, `values`. `get` returns `Option<V>`
  (by value, not by reference). `keys()` and `values()` return iterator types
  (`HashMapKeys<K,V>` / `HashMapValues<K,V>`) compatible with for-in loops.
  Golden tests: `t05_hashmap_generic` (i32 keys), `t05_hashmap_string_keys`
  (String keys), `t05_hashmap_clone` (clone for primitive-key maps),
  `t05_hashmap_keys` (key iteration), `t05_hashmap_values` (value iteration).
  `clone` works via shallow copy (correct for primitive types; String key
  cloning copies pointers). **Not yet supported**: arbitrary struct keys
  (needs Hash trait), `iter()` for `(K, V)` entries (needs tuple support or
  Entry struct), and deep clone for non-primitive key types. The selfhost
  compiler's own hashmaps remain the monomorphic `HashMapU64U32` /
  `HashMapU64U64` / `HashMapU32U32` variants — these are performance-critical
  and won't be converted.
- **Iterator for-in works for concrete types and generic type parameters**:
  `for x in iter { }` works for Array, Vec, Slice, Range, custom concrete
  iterator types, and generic iterator type parameters (`fn f<T: Iterator>(iter: &mut T)`).
  Golden tests: `t05_for_in_custom_iterator`, `t05_generic_for_in_iterator`.
  Generic for-in desugars to method dispatch calls (not direct field access),
  emitting a degenerate placeholder in the type-erased body and resolving through
  the monomorphization pass.
- **No file I/O abstraction**: the stdlib exposes only raw FFI (`LibcIO.open`,
  `LibcIO.read`, `LibcIO.write`, `LibcIO.close` in `runtime/blood-runtime/libc.blood`).
  There is no `File` struct, no `BufReader`/`BufWriter`, no `Path` type.
- **No concurrency primitives in Blood source**: mutexes, channels, atomics,
  condvars — none of these exist above the raw `pthread_create`/`pthread_join`
  bridge in `runtime/blood-runtime/libc.blood`. See the "Concurrency primitives"
  entry above for the fiber layer's status.

### Generic associated type projections (`T.Item` for type parameters)

`T.Item` resolution works for type parameters with single trait bounds (both inline
`fn f<T: Trait>` and where-clause `where T: Trait`). Supported since session 12.
Golden tests: `t05_assoc_type_projection`, `t05_assoc_type_projection_param`,
`t05_assoc_type_where_clause`.

**Projection bounds** (`where T.Item: Trait`) are enforced at call sites. If
`fn f<T: Summable>(x: &mut T) where T.Item: Addable` is called with a type whose
`Item` doesn't implement `Addable`, the compiler emits E0206. Enforcement resolves
the projection through the impl's associated type binding. Golden tests:
`t05_projection_bound`, `t05_projection_bound_where_only`,
`t06_err_projection_bound_unsatisfied`.

**Remaining gaps**: `<T as Trait>.Item` qualified projections (disambiguation when
multiple bounds declare the same associated type name). Scope cleanup (clearing
`current_type_param_bounds` on exit) implemented in session 13.

**Generic trait method return types**: Calling trait methods on `&T` or `&mut T` in
generic function bodies now type-checks correctly, including methods returning
`Option<T>` and other compound types (fixed session 16, commit a5f3e81). Golden test:
`t05_generic_trait_method_return`. Generic iterators work via both the manual while-loop
pattern and for-in syntax (`fn sum_all<T: Iterator>(iter: &mut T) -> i32` with
`for val in iter { ... }`).

### Associated type bounds (`type Item: Display`)

The parser does not parse bounds on associated types. The spec allows them; the implementation rejects them.

### Local declarations inside function bodies

The following declaration kinds are explicitly rejected inside function bodies (`hir_lower_expr.blood:1388-1417`): struct, enum, type alias, const, static, trait, effect, handler. The compiler doesn't need them for its own source, but user code that wants a helper struct inside a function has to move it to module scope.

### Runtime multiple dispatch

Compile-time dispatch works (specificity ranking, constraint-based, retroactive conformance). Runtime fingerprint-based dispatch (the "dynamic dispatch" story from `docs/spec/DISPATCH.md`) is not implemented. `.tmp/GAPS.md` describes this as "deferred indefinitely."

### Content-addressing — partial delivery, one end-to-end demo

BLAKE3 hashing, codebase storage, and `use hash("prefix")` imports work **end-to-end**: the proving-ground test at `tests/proving/p5_identity.blood` imports `factorial`, `fibonacci`, and `gcd` from `tests/proving/mathlib.blood` by content hash and runs them successfully. This flow is now available as a one-line verification via `./build_selfhost.sh test pillar2`, which:

1. Compiles `mathlib.blood` with `--store-codebase`, populating `~/.blood/codebases/default/` by content hash.
2. Runs `p5_identity.blood` (which has `use hash("a13d")`, `use hash("40f0")`, `use hash("2ceb")`), verifying that cross-module hash-based linking resolves the imports and that the imported functions execute correctly.
3. Compares stdout against the expected fixture.

Hot-swap via `blood_vft_swap` is also functional (golden test `t05_vft_hot_swap.blood` exercises register→lookup→swap→verify).

**What's NOT wired**:

- **VFT lookup during method dispatch**: `blood_vft_lookup` is registered as a builtin (`hir_lower_builtin.blood:454`) but codegen never emits it. All method dispatch resolves at compile time to direct `FnDef(def_id)` calls, vtable GEPs, or closure pointers. VFT registrations go into a table that nothing reads at runtime in normal operation. This is documented as "deferred indefinitely" in `DISPATCH.md §10.10` because content-hash keys aren't known at the dispatch site (the caller doesn't know the hash — that's what the dispatcher is for), so VFT-as-dispatch is architecturally the wrong shape. VFT-as-hot-swap is the right shape and is already working.
- **Distributed codebase registry**: the codebase is a local flat-file at `~/.blood/codebases/default/`. There is no network layer, no remote fetch, no mirror registry. Single-machine only.
- **Codebase garbage collection / deduplication across projects**: each `--store-codebase` adds to the default codebase; there's no eviction, no reference counting, no per-project isolation.

The `--store-codebase` flag currently has a rough edge: it runs as a side effect of content-hash emission during codegen pass 2, which happens before llc runs. For a library-only input (no `main` function), the compilation's downstream llc step fails with `use of undefined value '@blood_main'` — but by that point the codebase has already been populated, so the side effect has fired. The `test pillar2` target above works around this by not treating the non-zero exit as fatal and verifying population via the codebase names index. A cleaner fix would be to detect library mode (no main) and skip the main trampoline emission in codegen, or to refactor `--store-codebase` into a separate store-only subcommand that skips codegen entirely.

### WCET / real-time / certification path

Nothing is started. `docs/spec/WCET_REALTIME.md` is aspirational. Certification annotations (`requires`, `ensures`, `invariant`, `decreases`), SMT-backed verification, and proof-carrying code are all future work.

## Rust bootstrap compiler (legacy fallback)

The original Blood compiler lives at `src/bootstrap/bloodc/`, written in Rust
(~97K lines of actual compiler logic, excluding parser snapshot test data).
It is **not the primary development target.** The selfhost Blood compiler
at `src/selfhost/` is the canonical implementation and is what receives all
new features, bug fixes, and soundness work.

The Rust bootstrap is maintained as a **functional fallback only**: it
still builds, and `cargo test -p bloodc` runs `93/93` unify tests +
`27/27` codegen-regression tests. If the selfhost compiler ever breaks so
thoroughly that it can't rebuild itself from its own seed, the Rust
bootstrap can be used to get back to a known-good state.

**Known bugs in the bootstrap compiler that are fixed in the selfhost:**

| ID | Bug | Selfhost status | Bootstrap status |
|---|---|---|---|
| `BC-01` | Dangling references (no borrow checker) | FIXED — `E0503` + runtime gen validation | OPEN |
| `BC-02` | Uninitialized variables | FIXED — definite-init analysis enforced | OPEN |
| `BC-03` | Out-of-bounds indexing | FIXED — bounds checks for `Vec`/arrays/slices | OPEN |
| `BC-04` | Generational references | DONE — fat refs + gen capture/validation | Codegen disabled |
| `BC-05` | Region stale references | FIXED — `E0502` + runtime gen checks | OPEN |

Additional bootstrap-only issues are tracked in `.tmp/BUGS_OPEN.md` (they
are not enumerated here because fixing them would not be useful — the
bootstrap exists as an escape hatch, not as a product). The
selfhost-fixed items above are listed because they are illustrative of
what would be lost if a user tried to use the bootstrap for real work.

**Policy**: if the bootstrap breaks in a way that blocks using it as a
recovery path (e.g., it no longer compiles, or it can't compile a
minimal hello-world), that is the trigger to fix it. Anything less
serious is documented and left alone. The bootstrap's role is minimal
by design — every session adds confidence to the selfhost, and the
bootstrap's historical bug count is frozen at the point where selfhost
took over.

## Build-system limitations

- **`build_selfhost.sh` caches are wiped on every `build first_gen`** from seed. Use `build first_gen --relink` when only the runtime changed to skip the ~2-minute rebuild (drops cycle to ~5 seconds).
- **Self-hosting is in CI as of S50.** The `Selfhost Bootstrap + Golden Tests` job in `.github/workflows/ci.yml` runs the full first_gen → goldens → second_gen → goldens → `gate --quick` chain on every push to main and every PR. CI sets `BLOOD_EXTRA_COMPILER_FLAGS=--no-parallel` because the GitHub `ubuntu-latest` 16 GB runner OOMs under 4-worker parallel codegen (~13 GB peak); job ~20–25 min. Local `gate` is still required — CI mirrors rather than replaces it. The CI seed update is ephemeral (never pushed); only the local seed-update at `gate` time is durable.
- **Golden harness checks both stdout and exit code as of S52.** Previously `// EXPECT:` only diffed stdout, so a test that printed expected output and then segfaulted passed silently (this hid A2 in S45 inside 577/577). The harness now requires `exit_code == 0` by default when `EXPECT` is set; override with `// EXPECT_EXIT: <N>` (numeric) or `// EXPECT_EXIT: nonzero`. When both EXPECT and EXPECT_EXIT are present, both are checked. See `src/selfhost/build_selfhost.sh:_gt_worker`.
- **LLVM version defaults to 18 but is overridable.** Build scripts and the compiler resolve the `LLC`, `CLANG`, `OPT`, `FILECHECK`, `LLVM_AS`, `LLVM_EXTRACT`, and `LLVM_LINK` environment variables at invocation time, falling back to the `*-18` names when unset. Verified working on LLVM 17 and 18 as of 2026-04-11 (see `src/selfhost/_llvm_tools.sh` + `resolve_llc_tool`/`resolve_clang_tool` in `main.blood`). LLVM 19 support is implemented but not yet verified on a machine with LLVM 19 installed.
- **Error messages are basic.** E0201 now shows expected/found types. E0102 now suggests similar names. Other error codes still lack detailed context (e.g., trait bounds, exhaustiveness).

## What works that you can actually use

This is the honest complement: things that are genuinely working end-to-end and can be relied on.

- Parsing, type inference, type checking for the intersection of features exercised by the 103K-line selfhost compiler (see feature coverage below)
- Generics, monomorphization, method calls, generic impls (per-call-site fresh inference variables; see recent commit ca1f2aa)
- Deep and shallow effect handlers with perform/resume/abort semantics
- Pattern matching (exhaustive, or-patterns, nested destructuring)
- Closures (move semantics, capture by value, nested closures)
- For-in loops over Vec, `&Vec`, arrays, `&arrays`, slices, custom iterators, and generic iterator type parameters
- Module system with dot-separated paths, grouped imports, glob imports
- Regions with generational reference invalidation on destroy
- Linear and affine types with consumption checking
- Array / Vec / slice bounds checking (default on)
- Definite initialization analysis (default on)
- Compile-time dangling reference rejection via E0503
- Runtime stale reference detection on deref for heap and region references (`&str` from String buffers excluded per GAP-1)

## Self-hosting feature coverage

The compiler compiles itself using: structs (379), enums (129), functions (1,523), generics (`Vec<T>`, `Option<T>`, `HashMap`, 2,619 uses), closures (237), match expressions (2,304), impl blocks (258), and `@unsafe` blocks (159).

The compiler uses **traits** in its own source: 2 trait definitions (`Clone`, `Display` in `common.blood`), 6 trait impls (`Clone for String`, `Display for Span/Symbol/SpannedSymbol/SpannedString`, `Display for CompilePhase`). It does **not** use: effects (0 effect/handler/perform/resume), linear/affine types (0 uses as a consumer), explicit `region { }` blocks (0 — uses FFI calls instead), content-addressing (`use hash(...)`), dyn Trait, or fibers.

These features beyond the self-hosting subset are validated through golden tests (579 total), proving ground programs (13 integration tests across all 5 pillars), and the Coq formalization — but not through self-compilation at 103K-line scale.

## Effect handler control flow

Effect handlers use `setjmp`/`longjmp` for non-resumptive control flow, not real delimited continuations. The continuation table infrastructure exists but callbacks are identity functions (`rt_continuation.blood:4-6`). `resume(value)` in a handler op body sets a flag and returns the value through the call stack — there is no stack capture, no suspended computation, no ability to resume later or elsewhere.

Multi-shot continuations are not supported. The continuation table marks entries as consumed and panics on second resume ("single-shot violation").

What works: tail-resumptive handlers (State, Reader, Writer — zero overhead), non-resumptive handlers (Cancel, Error, StaleReference — `longjmp` abort), single resume in non-tail position (immediate return). What doesn't: multi-shot, deferred resume, storing continuations, suspend/resume scheduling, and operation or handle-block results wider than 8 bytes (rejected with E0806; see GAP-15).

## How to read this document

A gap here doesn't mean the spec is wrong. It means the compiler hasn't caught up yet. The project's design hierarchy is `Correctness > Safety > Predictability > Performance > Ergonomics`. When the spec and the implementation disagree, the spec is authoritative — but the runtime behavior is whatever the code does today.

If you hit something that looks like a bug and isn't listed here, it's probably a real bug — the document is maintained best-effort, and known-unknowns are more common than known-knowns for a research compiler at this stage.
